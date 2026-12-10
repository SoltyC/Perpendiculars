#!/usr/bin/env python3
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
"""Lists the Rust crates Perpendiculars' programs are built from.

    tools/licenses/rust-crates.py [--texts LICENSES.txt] > RUST-CRATES.txt

One line per crate: name, version, licence (SPDX) and source. Runs
`cargo metadata` from the workspace; fails if a crate has no licence or
one outside the list below, so a new dependency gets a look.

With --texts, also writes the licence texts the crates ship (LICENSE*,
COPYING*, NOTICE*, ...), each distinct text once with the crates it
covers, as MIT and Apache-2.0 ask. A crate that ships none gets the
standard MIT text with its authors (it must offer MIT); others fail.
Needs the crates' sources (`cargo fetch`).
"""

import hashlib
import json
import os
import re
import subprocess
import sys

LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE)", re.I)

MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""

# Licences we accept for code linked into our programs.
ALLOWED = {
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause",
    "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "Unicode-DFS-2016",
    "Unlicense", "0BSD", "CC0-1.0", "BSL-1.0", "MPL-2.0",
}


def acceptable(expr):
    """An SPDX expression we can follow: every licence in it allowed, or
    (without parentheses) one OR branch fully allowed."""
    expr = expr.replace("/", " OR ")
    tokens = expr.replace("(", " ").replace(")", " ").replace(" WITH ", "_WITH_").split()
    names = [t.replace("_WITH_", " WITH ") for t in tokens if t not in ("AND", "OR")]
    if all(n in ALLOWED for n in names):
        return True
    if "(" in expr:
        return False
    return any(all(p.strip() in ALLOWED for p in branch.split(" AND "))
               for branch in expr.split(" OR "))


def licence_texts(p):
    """[(file name, text)] for a crate: the files it ships, else MIT's."""
    d = os.path.dirname(p["manifest_path"])
    names = sorted(n for n in os.listdir(d)
                   if LICENSE_FILE.match(n) and os.path.isfile(os.path.join(d, n)))
    if p.get("license_file"):
        names = sorted(set(names) | {p["license_file"]})
    texts = []
    for n in names:
        with open(os.path.join(d, n), encoding="utf-8", errors="replace") as f:
            texts.append((n, f.read().strip() + "\n"))
    if texts:
        return texts
    if "MIT" not in (p.get("license") or "").replace("(", " ").replace(")", " ").split():
        return None
    authors = ", ".join(a.split(" <")[0] for a in p.get("authors") or []) \
        or f"the {p['name']} authors"
    return [("MIT (the crate ships no licence file)",
             f"MIT License\n\nCopyright (c) {authors}\n\n{MIT}")]


def write_texts(path, packages):
    """Each distinct text once, after the crates it covers."""
    groups = {}  # key -> (text, [crate names])
    missing = []
    for p in packages:
        texts = licence_texts(p)
        if texts is None:
            missing.append(f"{p['name']} {p['version']}: {p.get('license')}")
            continue
        for name, text in texts:
            key = hashlib.sha256(" ".join(text.split()).encode()).hexdigest()
            groups.setdefault(key, (text, []))[1].append(
                f"{p['name']} {p['version']} ({name})")
    out = ["Licence texts of the Rust crates in Perpendiculars' programs.",
           "Each text follows the list of crates it comes from.", ""]
    for text, crates in sorted(groups.values(), key=lambda g: g[1][0].lower()):
        out.append("=" * 78)
        out.extend(crates)
        out.append("-" * 78)
        out.append(text)
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(out))
    return missing


def main():
    args = sys.argv[1:]
    texts_path = None
    if args[:1] == ["--texts"] and len(args) == 2:
        texts_path = args[1]
    elif args:
        sys.exit(__doc__)
    meta = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked"],
        capture_output=True, text=True, check=True).stdout)
    ours = set(meta["workspace_members"])
    bad = []
    lines = ["Rust crates in Perpendiculars' programs (name, version, licence, source).", ""]
    for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        if p["id"] in ours:
            continue
        licence = p.get("license") or ""
        if not licence or not acceptable(licence):
            bad.append(f"{p['name']} {p['version']}: {licence or 'no licence'}")
        source = p.get("repository") or "https://crates.io/crates/" + p["name"]
        lines.append(f"{p['name']} {p['version']} ({licence}) {source}")
    print("\n".join(lines))
    if texts_path:
        theirs = [p for p in meta["packages"] if p["id"] not in ours]
        bad += [f"{m}: no licence file, and no MIT to fall back on"
                for m in write_texts(texts_path, theirs)]
    if bad:
        sys.exit("crates with a licence to look at:\n" + "\n".join(bad))


if __name__ == "__main__":
    main()
