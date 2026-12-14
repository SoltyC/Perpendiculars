#!/usr/bin/env python3
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
"""Makes QEMU, swtpm and Samba self-contained, for the app.

    tools/bundle/bundle-macos-tools.py [--qemu PREFIX] [--samba PREFIX]
                                       [--swtpm PREFIX] [--with-smbclient] OUT_DIR

Copies the programs the engine runs and every library they load (except
macOS's own) into OUT_DIR:

    bin/qemu-system-aarch64  bin/swtpm  bin/smbd  bin/pdbedit
    bin/samba-dcerpcd  bin/rpcd_*   (Samba's RPC server, for share lists)
    lib/*.dylib              share/qemu/ (QEMU's data, with its aarch64 UEFI firmware)
    SOURCES.txt              each Homebrew package, version and licence
    licenses/<package>/      the licence files each package ships
    licenses/packages.txt    the package names (to fetch their sources)

and rewrites the library paths to point inside OUT_DIR (@rpath), then signs
everything again (ad hoc), keeping QEMU's Hypervisor.framework entitlement
(and giving it the microphone's, for our Core Audio recording).
OUT_DIR goes to Perpendiculars.app/Contents/Resources/qemu, where the engine
looks first. Needs macOS with Homebrew and `brew install swtpm samba`.

--qemu, --samba and --swtpm PREFIX take QEMU, Samba and swtpm from our own
builds (tools/bundle/build-qemu.sh, build-samba.sh, build-swtpm.sh: the
releases pinned in the .pin files, with our patches); without them, from
Homebrew (`brew install qemu samba swtpm`). The libraries they use (glib,
gnutls, ...) come from Homebrew either way.

QEMU and Samba are GPL: SOURCES.txt says where their sources are, and CI
publishes the source archives beside the binaries (brew fetch, and QEMU's
pinned archive with our patches).
--with-smbclient adds Samba's client too, for testing the bundled server.
"""

import json
import os
import re
import plistlib
import shutil
import subprocess
import sys
import tempfile

PROGRAMS = {
    # name in bin/ : (Homebrew package, path under the prefix candidates)
    "qemu-system-aarch64": ("qemu", ["bin/qemu-system-aarch64"]),
    "swtpm": ("swtpm", ["bin/swtpm"]),
    "smbd": ("samba", ["sbin/samba-dot-org-smbd", "sbin/smbd"]),
    "pdbedit": ("samba", ["bin/pdbedit", "bin/samba-dot-org-pdbedit"]),
}
# Samba's RPC server and the services the engine starts in it, so Windows
# can list the shares. The engine finds them beside smbd.
for _name in ("samba-dcerpcd", "rpcd_classic", "rpcd_epmapper", "rpcd_lsad", "rpcd_winreg"):
    PROGRAMS[_name] = ("samba", [f"opt/samba/{d}/{_name}" for d in
                                 ("libexec/samba", "libexec", "sbin", "bin")])
SYSTEM = ("/usr/lib/", "/System/")
HYPERVISOR = {"com.apple.security.hypervisor": True}
# Recording (our Core Audio patch) under the hardened runtime; macOS still
# asks the user first, on behalf of the app.
AUDIO_INPUT = {"com.apple.security.device.audio-input": True}


def run(*args, capture=True):
    r = subprocess.run(args, capture_output=capture, text=True)
    if r.returncode != 0:
        sys.exit(f"failed: {' '.join(args)}\n{r.stderr}")
    return r.stdout


def is_macho(path):
    with open(path, "rb") as f:
        magic = f.read(4)
    return magic in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xce\xfa\xed\xfe")


def load_commands(path):
    """(install name, dependencies, rpaths) of a Mach-O file."""
    out = run("otool", "-l", path).splitlines()
    ident, deps, rpaths = None, [], []
    cmd = None
    for line in out:
        s = line.strip()
        if s.startswith("cmd "):
            cmd = s.split()[1]
        elif s.startswith("name ") and cmd in (
            "LC_LOAD_DYLIB", "LC_LOAD_WEAK_DYLIB", "LC_REEXPORT_DYLIB",
            "LC_LAZY_LOAD_DYLIB", "LC_LOAD_UPWARD_DYLIB",
        ):
            deps.append(s.split()[1])
        elif s.startswith("name ") and cmd == "LC_ID_DYLIB":
            ident = s.split()[1]
        elif s.startswith("path ") and cmd == "LC_RPATH":
            rpaths.append(s.split()[1])
    return ident, deps, rpaths


def subst(path, loader, executable):
    return (path.replace("@loader_path", os.path.dirname(loader))
                .replace("@executable_path", os.path.dirname(executable)))


def resolve(dep, loader, executable, rpaths):
    """The file `dep` means when `loader` (from `executable`) loads it;
    `rpaths` are already resolved, the loader's own first, then those of
    the images that loaded it (dyld searches the whole chain)."""
    if dep.startswith("@rpath/"):
        rest = dep[len("@rpath/"):]
        for r in rpaths:
            cand = os.path.join(r, rest)
            if os.path.exists(cand):
                return os.path.realpath(cand)
        return None
    cand = subst(dep, loader, executable)
    return os.path.realpath(cand) if os.path.exists(cand) else None


def entitlements(path):
    r = subprocess.run(["codesign", "-d", "--entitlements", "-", "--xml", path],
                       capture_output=True)
    data = r.stdout.strip()
    if r.returncode != 0 or not data:
        return {}
    try:
        return plistlib.loads(data)
    except Exception:
        return {}


def main():
    args = sys.argv[1:]
    programs = dict(PROGRAMS)
    own = {}   # package -> prefix of our own build
    for package in ("qemu", "samba", "swtpm"):
        flag = "--" + package
        if flag in args:
            i = args.index(flag)
            if i + 1 >= len(args):
                sys.exit(__doc__)
            own[package] = os.path.abspath(args[i + 1])
            del args[i:i + 2]
            if not os.path.isfile(os.path.join(own[package], "PERP-BUILD.txt")):
                sys.exit(f"{own[package]} is not a build from tools/bundle/build-{package}.sh")
    own_qemu = own.get("qemu")
    if "--with-smbclient" in args:
        args.remove("--with-smbclient")
        programs["smbclient"] = ("samba", ["bin/smbclient", "bin/samba-dot-org-smbclient"])
    if len(args) != 1:
        sys.exit(__doc__)
    out = os.path.abspath(args[0])
    prefix = run("brew", "--prefix").strip()
    shutil.rmtree(out, ignore_errors=True)
    for d in ("bin", "lib", "share"):
        os.makedirs(os.path.join(out, d))

    # Programs.
    # (source real path, destination, executable, rpaths inherited from loaders)
    todo = []
    ents = {}
    packages = set()
    for name, (package, rels) in programs.items():
        base = own.get(package, prefix)
        if base != prefix:
            # Homebrew's paths without its opt/<package>/ part.
            rels = [r.removeprefix(f"opt/{package}/") for r in rels]
        src = next((os.path.join(base, r) for r in rels
                    if os.path.exists(os.path.join(base, r))), None)
        if src is None:
            if base != prefix:
                sys.exit(f"{name} not found under {base}")
            sys.exit(f"{name} not found under {prefix}: brew install {package}")
        real = os.path.realpath(src)
        dest = os.path.join(out, "bin", name)
        ents[dest] = entitlements(real)
        todo.append((real, dest, real, []))
        if base == prefix:
            packages.add(package)
    ents[os.path.join(out, "bin", "qemu-system-aarch64")].update(HYPERVISOR | AUDIO_INPUT)

    # QEMU's data (keymaps, option ROMs), without the big firmware images
    # but its aarch64 UEFI firmware: Perpendiculars brings its own, which
    # hangs under Hypervisor.framework for now (docs/HANDOFF.md), so the
    # engine starts VMs with QEMU's there (engine/qemu/src/tools.rs).
    qemu_share = os.path.join(own_qemu or prefix, "share", "qemu")
    keep = {"edk2-aarch64-code.fd", "edk2-aarch64-vars.fd", "edk2-arm-vars.fd"}
    drop = shutil.ignore_patterns("edk2-*", "*.fd", "firmware")

    def ignore(folder, names):
        return {n for n in drop(folder, names) if n not in keep}

    shutil.copytree(os.path.realpath(qemu_share), os.path.join(out, "share", "qemu"), ignore=ignore)
    if not os.path.isfile(os.path.join(out, "share", "qemu", "edk2-aarch64-code.fd")):
        sys.exit(f"QEMU's edk2-aarch64-code.fd is not in {qemu_share}")

    # QEMU's loadable modules, if this build has them (found at ../lib/qemu).
    qemu_exe = todo[0][0]
    modules = os.path.join(prefix, "opt", "qemu", "lib", "qemu")
    if not own_qemu and os.path.isdir(modules):
        os.makedirs(os.path.join(out, "lib", "qemu"))
        for f in sorted(os.listdir(modules)):
            src = os.path.realpath(os.path.join(modules, f))
            if os.path.isfile(src) and is_macho(src):
                todo.append((src, os.path.join(out, "lib", "qemu", f), qemu_exe,
                             [os.path.join(prefix, "lib")]))

    # Walk the libraries.
    copied = {}   # library file name -> destination
    # Where libraries may come from: Homebrew and our own builds' prefixes.
    allowed = [os.path.realpath(p) for p in [prefix, *own.values()]]
    fixups = []   # (destination, source, [(old dep, new dep)], is_program)
    seen_src = {}
    while todo:
        src, dest, exe, inherited = todo.pop()
        if not os.path.exists(dest):
            shutil.copy2(src, dest)
            os.chmod(dest, 0o755)
        ident, deps, own_rpaths = load_commands(src)
        rpaths = [subst(r, src, exe) for r in own_rpaths] + inherited
        changes = []
        for dep in deps:
            if dep.startswith(SYSTEM):
                continue
            real = resolve(dep, src, exe, rpaths)
            if real is None:
                sys.exit(f"{src}: cannot find {dep} (rpaths {rpaths})")
            if not any(real == a or real.startswith(a + "/") for a in allowed):
                # E.g. a build folder: present on the machine that built it,
                # gone once the build comes from CI's cache.
                sys.exit(f"{src}: {dep} is {real}, outside Homebrew and our own builds")
            name = os.path.basename(dep)
            if name in copied and seen_src[name] != real:
                sys.exit(f"two different libraries named {name}: {seen_src[name]} and {real}")
            if name not in copied:
                lib_dest = os.path.join(out, "lib", name)
                copied[name] = lib_dest
                seen_src[name] = real
                todo.append((real, lib_dest, exe, rpaths))
                cellar = real.split("/Cellar/")
                if len(cellar) == 2:
                    packages.add(cellar[1].split("/")[0])
            changes.append((dep, "@rpath/" + name))
        fixups.append((dest, src, changes, dest.startswith(os.path.join(out, "bin"))))

    # Rewrite and sign.
    for dest, src, changes, is_program in fixups:
        os.chmod(dest, 0o755)
        ident, _, rpaths = load_commands(dest)
        args = ["install_name_tool"]
        if not is_program and ident:
            args += ["-id", "@rpath/" + os.path.basename(dest)]
        for old, new in changes:
            args += ["-change", old, new]
        for r in dict.fromkeys(rpaths):
            args += ["-delete_rpath", r]
        lib_dir = os.path.relpath(os.path.join(out, "lib"), os.path.dirname(dest))
        if is_program:
            args += ["-add_rpath", "@executable_path/" + lib_dir]
        else:
            args += ["-add_rpath", "@loader_path" + ("" if lib_dir == "." else "/" + lib_dir)]
        run(*args, dest)
        sign = ["codesign", "--force", "--sign", "-"]
        e = ents.get(dest) or {}
        if e:
            with tempfile.NamedTemporaryFile("wb", suffix=".plist", delete=False) as f:
                plistlib.dump(e, f)
            sign += ["--entitlements", f.name]
        run(*sign, dest)

    # Nothing may still point into Homebrew.
    leaks = []
    for root, _, files in os.walk(os.path.join(out)):
        for f in files:
            p = os.path.join(root, f)
            if os.path.islink(p) or not is_macho(p):
                continue
            ident, deps, rpaths = load_commands(p)
            for d in deps + rpaths:
                if (prefix in d or "/Cellar/" in d or d.startswith("/usr/local/")
                        or any(b in d for b in own.values())):
                    leaks.append(f"{p}: {d}")
    if leaks:
        sys.exit("still pointing outside the bundle:\n" + "\n".join(leaks))

    # Where it all came from, for the licences.
    info = json.loads(run("brew", "info", "--json=v2", "--installed"))
    lines = ["Built from Homebrew packages; sources at the URLs below.", ""]
    licences = {"qemu": "GPL-2.0-only", "samba": "GPL-3.0-or-later",
                "swtpm": "BSD-3-Clause; libtpms BSD-3-Clause"}
    if own:
        names = " and ".join(sorted(own))
        lines = [f"Our own builds of {names}; the rest comes from Homebrew packages.",
                 "Sources at the URLs below.", ""]
    for package, base in sorted(own.items()):
        with open(os.path.join(base, "PERP-BUILD.txt")) as fh:
            build = dict(line.rstrip("\n").split(": ", 1) if ": " in line else ("name", line.strip())
                         for line in fh if line.strip())
        pin = build.get("pin") or f"sha256 {build['sha256']}"
        lines.append(f"{package} {build['name'].split()[-1]} ({licences[package]}) {build['source']}"
                     f" ({pin}; our patches: {build['patches']})")
    for f in sorted(info.get("formulae", []), key=lambda f: f["name"]):
        if f["name"] not in packages:
            continue
        version = f["installed"][0]["version"] if f.get("installed") else "?"
        url = f.get("urls", {}).get("stable", {}).get("url", "")
        lines.append(f"{f['name']} {version} ({f.get('license')}) {url}")
    with open(os.path.join(out, "SOURCES.txt"), "w") as fh:
        fh.write("\n".join(lines) + "\n")

    # Each package's own licence files, from its keg.
    licence_file = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|LGPL|GPL|MIT|BSD)", re.I)
    lic_dir = os.path.join(out, "licenses")
    os.makedirs(lic_dir)
    missing = []
    for package, base in sorted(own.items()):
        src = os.path.join(base, "licenses")
        subdirs = [d for d in sorted(os.listdir(src)) if os.path.isdir(os.path.join(src, d))]
        if subdirs:  # one folder per package (swtpm and libtpms)
            for d in subdirs:
                shutil.copytree(os.path.join(src, d), os.path.join(lic_dir, d))
        else:
            shutil.copytree(src, os.path.join(lic_dir, package))
    for name in sorted(packages):
        keg = os.path.realpath(os.path.join(prefix, "opt", name))
        found = [f for f in sorted(os.listdir(keg)) if licence_file.match(f)
                 and os.path.isfile(os.path.join(keg, f))] if os.path.isdir(keg) else []
        if not found:
            missing.append(name)
            continue
        os.makedirs(os.path.join(lic_dir, name))
        for f in found:
            shutil.copy2(os.path.join(keg, f), os.path.join(lic_dir, name, f))
    with open(os.path.join(lic_dir, "packages.txt"), "w") as fh:
        fh.write("\n".join(sorted(packages)) + "\n")
    if missing:
        print("no licence file in the keg of: " + ", ".join(missing)
              + " (SOURCES.txt names their licences)")

    size = sum(os.path.getsize(os.path.join(r, f)) for r, _, fs in os.walk(out) for f in fs)
    print(f"{len(programs)} programs, {len(copied)} libraries, {size // (1024 * 1024)} MiB in {out}")
    print(open(os.path.join(out, "SOURCES.txt")).read())


if __name__ == "__main__":
    main()
