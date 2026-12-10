#!/usr/bin/env python3
# Copyright 2026 The Perpendiculars Authors
# SPDX-License-Identifier: Apache-2.0
"""Lists the Rust crates Perpendiculars' programs are built from.

    tools/licenses/rust-crates.py > RUST-CRATES.txt

One line per crate: name, version, licence (SPDX) and source. Runs
`cargo metadata` from the workspace; fails if a crate has no licence or
one outside the list below, so a new dependency gets a look.
"""

import json
import subprocess
import sys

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


def main():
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
    if bad:
        sys.exit("crates with a licence to look at:\n" + "\n".join(bad))


if __name__ == "__main__":
    main()
