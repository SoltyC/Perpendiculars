# ADR 0005: Protecting the Mac from the VM

- Status: Accepted (2026-12-11, by the owner)
- Date: 2026-12-11

## Context

People run Windows to use software they don't fully trust, or can't run on
the Mac. Whatever happens inside Windows, the Mac must come to no harm:
its files, accounts and other programs, its network, and its disk and
memory. No software can promise that outright. What we can promise is
that an attacker who takes over Windows, and then finds a bug in the
programs that emulate the VM's hardware (a "VM escape"), lands in a box
that holds nothing worth taking and can reach almost nothing. Linux
projects build that box with bubblewrap or seccomp. macOS has no
bubblewrap. Its equivalent is Seatbelt, the kernel sandbox behind the App
Sandbox and the per-process profiles that Chrome, Firefox and Bazel use.

ARCHITECTURE.md §4 and §9 already say "the engine process is sandboxed".
As of December 2026 nothing is sandboxed. Every process below runs with all
of the Mac user's rights: it can read `~/.ssh`, the browser's cookies and
the Keychain files, and can write anywhere in the home folder.

| Process | Talks to Windows through | If compromised today |
| --- | --- | --- |
| `qemu-system-aarch64` | All emulated devices (virtio, NVMe, xHCI, HDA, TPM, network) | The whole user account |
| `smbd` (one per connection) | SMB on 10.0.2.4 | The whole user account; it is meant to see only the shares |
| `swtpm` | TPM commands, relayed by QEMU | The whole user account |
| `perp-engine` | The agent channel (clipboard images, HTML/RTF, cursor shapes), VNC from QEMU | The whole user account, plus the Mac's pasteboard |
| `perpctl`, the app | The engine socket (no direct guest input) | Not reachable from Windows |

Found while writing this, and true today:

- **Windows can reach the Mac's own localhost.** QEMU's user-mode network
  maps 10.0.2.2 to the Mac's 127.0.0.1, so any service the user runs "only
  locally" can be reached from Windows: a development server, a database
  without a password, an admin page, a local AI model's API.
  libslirp can turn that off (`disable_host_loopback`, since 4.1), but QEMU
  11.1's `-netdev user` doesn't expose it.
- Windows can reach the Mac's network (LAN and internet) like any device
  behind NAT, and so the Mac's services on its LAN address too. That is
  expected; it should be a choice.
- Guest-controlled data the engine parses: agent frames (sizes capped),
  PNG/DIB images (clipboard, cursor), HTML and RTF going to the pasteboard,
  VNC rectangles (hardened in the fourth session) and the framebuffer
  file.
- Files Windows can change: the VM bundle (its disk, NVRAM and TPM) and
  the shared folders. A share of the whole home folder ("Share my Home
  folder", on by default in the New VM sheet) gives Windows write access
  to `~/Library`, `~/.ssh` and `~/.zshrc`. Ransomware in Windows would
  encrypt the Mac's home folder.
- Resources: the disk watchdog (pauses below 2 GiB free) and the memory
  balloon exist. CPU is capped by the vCPU count. Core dumps are not
  turned off: a crashing QEMU could write the VM's RAM to `/cores`.

## Decision

Defence in depth: each layer assumes the one inside it has failed.

### 1. Each helper in its own sandbox (Seatbelt profiles)

A small launcher, `perp-sandbox`, applies a Seatbelt profile with
`sandbox_init_with_parameters` (the per-VM paths are parameters), sets
resource limits, then `exec`s the real program. The engine starts QEMU,
`smbd` and `swtpm` only through it. Every profile starts from
`(deny default)` and adds only what the program needs:

- **QEMU:**
  - Read the app bundle (its program, libraries and firmware).
  - Read and write the VM bundle's disk, NVRAM and saved-state files, and
    its runtime folder (sockets, framebuffer).
  - Hypervisor.framework, and outbound network for user-mode NAT.
  - Audio and USB only when the VM uses them.
  - No home folder, no Keychain, no starting other programs (one
    exception below), no Apple Events.
- **`smbd`:** read the shared folders (and write them unless they are
  read-only), plus its private Samba folder. No network sockets beyond the
  Unix sockets in that folder (Samba's own messaging and the RPC server
  that lists shares): it serves the connection QEMU hands it on stdin and
  stdout.
- **`swtpm`:** the VM's `tpm/` folder and its socket. Nothing else.
- **`perp-engine`:** a looser profile, since it needs the pasteboard,
  QEMU's sockets, and starting the launcher. No home folder beyond the VM
  library and the shared folders' parents.

One exception: QEMU's `guestfwd=...-cmd:` starts `smbd` for each SMB
connection, so QEMU's profile may run exactly one program, the Samba
launcher, which goes through `perp-sandbox` itself. A later step replaces
`-cmd:` with a socket the engine serves, so that QEMU never starts
programs at all.

Seatbelt's profile language is undocumented and `sandbox_init` is
deprecated, but Chrome and Firefox ship on it and Apple keeps it working.
We pin each profile to tests (below), so a macOS update that changes the
behaviour fails CI rather than users. The App Sandbox (entitlements and
security-scoped bookmarks, as UTM does) is the route for a Mac App Store
build. It would replace the launcher, not the plan.

Resource limits set by the launcher: no core dumps (`RLIMIT_CORE` 0), a cap
on open files, and memory capped near the VM's RAM plus overhead, so a
runaway QEMU can't eat the Mac.

### 2. Network: private by default

- **Patch QEMU** (`0002-slirp-host-loopback.patch` in
  `tools/bundle/patches/qemu`) to expose libslirp's
  `disable_host_loopback` as `-netdev user,...,host-loopback=off`, and pass
  it by default. A per-VM setting, "Windows can reach services on this
  Mac" (off by default), turns it back on for people who want it, for
  example to reach a development server.
- **A per-VM network setting:** Internet and local network (the default);
  Internet only (the guest can't reach private address ranges such as the
  LAN and link-local); or no network (`restrict=on`, keeping only the
  shared-folders server). "Internet only" needs filtering in libslirp's
  connect path, which is the same patch's second half.
- Port forwards stay on `127.0.0.1` only, as today.

### 3. Shared folders: least privilege by default

- **The New VM sheet stops sharing the whole home folder.** It offers
  Documents, Downloads and Desktop, chosen one by one, and the default
  becomes one folder, Downloads (with Documents offered as an option).
  Sharing the home folder stays possible, with a warning.
- **Samba never serves certain paths,** even inside a shared folder:
  `~/Library`, dotfiles and dot-folders (`.ssh`, `.gnupg`, `.aws`,
  `.zshrc`), and the VM library itself. This uses `veto files` plus the
  Seatbelt profile, which denies them whatever Samba does.
- Read-only by default for anything outside the user's documents.
- Samba already has `wide links = no` (symlinks can't leave a share).
  Tests pin it.
- Optional, later: snapshot the shared folders. APFS local snapshots
  before each VM start would make Windows ransomware recoverable.

### 4. What Windows can make the Mac do: nothing, by design

A rule for all future features: **Windows can only send data. It never
sends commands to the Mac.** No guest message may open a URL or file on
the Mac, run a program, or reach a path the user did not share. Clipboard
and drag and drop are data. "Open in Mac app" (ROADMAP Stage 4) would be
a request that the Mac user confirms each time. The engine's handling of
guest messages lives behind one function (`agent.rs` `handle`), reviewed
against this list.

### 5. Parsers that read Windows' data, fuzzed

`cargo fuzz` targets for the protocol decoder, clipboard formats (PNG to
and from DIB, CF_HTML, RTF), the VNC client and the guest-path checks. In
CI they run for a short time on each push and longer nightly. Images are
decoded with size caps before any allocation.

### 6. The Mac app and updates

Hardened runtime on every binary, with library validation, so only our
signed libraries load (QEMU currently needs `disable-library-validation`
for Homebrew libraries; our own library builds remove that need). The
release is notarized. Updates are signed with EdDSA (Sparkle), as already
planned.

## How we check it (this is what "guarantee" can mean)

- **Sandbox tests on macOS CI:** for each profile, a probe program run
  under it tries to read `~/.ssh/id_ed25519` (a planted file), write
  `~/Library/LaunchAgents/x.plist`, open a socket to 127.0.0.1, run
  `/bin/sh` and read another VM's disk. Each must fail, and the same probe
  without the profile must succeed (so the test can't pass by accident).
- **Guest-side tests in the e2e suite:** a listener on the Mac's
  127.0.0.1 can't be reached from the VM; the Samba server refuses
  `..\..\`, symlinks out of a share and vetoed names; the guest can't
  start programs through `guestfwd`.
- **A threat model** (`docs/SECURITY-MODEL.md`) listing the attack
  surfaces above, who can reach each, and the test that covers it, kept
  current like HANDOFF.md.
- **An external audit** of the sandbox profiles and the guest-facing
  parsers before 1.0 (ROADMAP has one before 2.0, for the native engine).

## Order of work

1. QEMU patch for host loopback, on by default; the per-VM setting. Small,
   and closes a real hole today. **Done** (fifth session, after the owner accepted it):
   `tools/bundle/patches/qemu/0002-slirp-host-loopback.patch`,
   `NetworkConfig::reach_mac` (`perpctl set --reach-mac on|off`, the app's
   "Windows can reach services on this Mac"), and
   `engine/qemu/tests/host_loopback.rs`, which writes raw frames into
   QEMU's network and shows the hole with any QEMU and its closing with
   ours (macOS CI job). DNS through 10.0.2.3 and shared folders
   (`guestfwd`) are unaffected; UDP is blocked like TCP.
2. `perp-sandbox` and the `swtpm` profile (the simplest), with the CI probe
   harness. **Done** (fifth session): `tools/perp-sandbox` (launcher,
   `profiles/swtpm.sb`, and `perp-sandbox-probe` with
   `tests/profiles.rs`, run in the macOS CI job). The engine now opens
   swtpm's socket itself and passes it as fd 4 (`--ctrl type=unixio,fd=4`),
   so the profile grants no sockets. macOS can't cap memory with rlimits
   (`RLIMIT_AS` is `RLIMIT_RSS` there, and not enforced), so the launcher
   sets core dumps off and, on request, open files; memory stays with the
   balloon and the engine.
3. The QEMU profile (the largest risk), then `smbd`, then the engine.
   Each profile ships only with its probe tests. **QEMU done** (fifth
   session; HVF, sound and USB to be checked on the M4):
   `profiles/qemu.sb`. First QEMU stopped starting programs: patch
   `0003-slirp-guestfwd-unix.patch` adds `guestfwd=...-unix:PATH` (each
   guest connection a new connection to the socket, libslirp's
   `slirp_add_unix`), and the engine serves it with an `smbd` per
   connection (`SmbServer::listen`), relaying through a loopback TCP pair
   because `smbd` wants an IP peer. The profile then allows only QEMU
   itself; the VM's disk, firmware variables, serial log and saved state
   (`--read-write`, which perp-sandbox turns into rules naming
   parameters); the firmware and disc images (`--read`); its own sockets
   by name in the runtime folder (not the engine's); outbound IP, but not
   the Mac's localhost unless the VM allows it (`--feature reach-mac`, so
   this holds even with a QEMU without patch 0002); USB device user
   clients; and Core Audio only with `--feature audio`. Not config.json,
   which says what may be shared. The engine runs QEMU outside it, and
   says so in `qemu.log`, for `-display cocoa`, for a QEMU that has to
   start Samba itself, or with `PERP_SANDBOX_QEMU=0`. **`smbd` done**
   (fifth session): `profiles/smbd.sb`, its private folder (sockets
   included) and the shared folders, each `--read` or `--read-write` as
   the VM says; no network beyond the connection it is handed. Both ways
   of starting it (the engine's listener, QEMU's `cmd:` launcher) go
   through it. **`samba-dcerpcd` done** too (`profiles/dcerpcd.sb`):
   Samba's private folder, running only the `rpcd_*` programs of its own
   installation (which inherit the profile), none of the shared folders,
   and TCP listening on the Mac's localhost only (Samba's RPC endpoints,
   bound to 127.0.0.1 by the configuration). Turning those TCP endpoints
   off altogether is a follow-up.
4. Shared-folder defaults and vetoes in the New VM sheet and `smb.rs`.
5. Fuzz targets; then hardened runtime with library validation once the
   libraries are our own builds (HANDOFF "Bundling follow-up").
6. The network modes; `SECURITY-MODEL.md`; then the audit.

## Consequences

- Each new device or option QEMU uses may need a profile change. A
  missing rule shows up as a QEMU error, not a silent hole, and CI runs
  the real boot under the profile.
- Some users will want the old behaviour (reaching Mac services, sharing
  the whole home folder). Both stay possible, as explicit choices with
  plain warnings.
- On the M4, each profile must be checked under Hypervisor.framework, not
  just TCG: CHECKLIST gets a row per profile.
