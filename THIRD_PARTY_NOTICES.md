# Third-party software in Perpendiculars

Perpendiculars itself is Apache-2.0 (see `LICENSE`). The app, the
command-line preview and the guest tools also carry other people's
software, under their own licences. This file says what, and where the
licence texts and sources are.

Windows is not part of Perpendiculars: you download it from Microsoft and
use it under Microsoft's licence. Perpendiculars never ships Windows
images or licence keys. When you give no key, the answer file uses
Microsoft's public generic install key for the edition, which only picks
the edition for Setup and activates nothing.

## QEMU, swtpm, Samba and their libraries

In `Perpendiculars.app/Contents/Resources/qemu/` (and `qemu/` beside
`perpctl` in the command-line preview). These are separate programs the
engine starts; they are not linked into Perpendiculars.

| Program | Licence | Project |
|---|---|---|
| QEMU (`qemu-system-aarch64`) | GPL-2.0-only (parts under other GPL-compatible licences) | https://www.qemu.org |
| swtpm and libtpms | BSD-3-Clause | https://github.com/stefanberger/swtpm |
| Samba (`smbd`, `pdbedit`, `samba-dcerpcd` and its RPC services) | GPL-3.0-or-later | https://www.samba.org |
| The libraries they load (GLib, GnuTLS, ...) | each its own, mostly LGPL | see `SOURCES.txt` |

QEMU, swtpm/libtpms and Samba are built by this project from their
pinned releases (`tools/bundle/*.pin`, `build-*.sh`), with any changes we
make kept as patches in `tools/bundle/patches/<package>/`; the libraries
they load are built by Homebrew (https://brew.sh).
`tools/bundle/bundle-macos-tools.py` copies them into the app, changing
only where they look for their libraries (and signing them again). Beside
them:

- `SOURCES.txt`: every package, its version, licence and source URL.
- `licenses/<package>/`: the licence files each package ships.

**Sources.** Each build publishes the source archives of these packages,
and our patches, beside the binaries: the `perpendiculars-sources` download of the same CI
run (or the same release). If you cannot find them, ask on the project's
GitHub issues.

## UEFI firmware (EDK2)

In `Resources/firmware/` (and `firmware/` in the preview): built from
TianoCore EDK2 by `tools/firmware/build-edk2.sh`, unmodified.

- EDK2: BSD-2-Clause-Patent, in `EDK2-LICENSE.txt`.
- Code EDK2 brings in (OpenSSL, Mbed TLS, Brotli, Oniguruma, libfdt,
  libspdm, jansson, the TPM reference code): licences in
  `EDK2-THIRD-PARTY.txt`.
- The Secure Boot variable store contains Microsoft's public UEFI
  certificates (Windows, third-party UEFI CA, option ROMs, KEK), as every
  PC's firmware does, enrolled with virt-firmware
  (https://gitlab.com/kraxel/virt-firmware).

QEMU's own aarch64 EDK2 build (`edk2-aarch64-code.fd` and its variable
store, from the QEMU release in `share/qemu/`) is bundled too, unchanged:
on Apple silicon the engine uses it until ours starts under
Hypervisor.framework. Same EDK2 licences; QEMU's source archive, among
the release's source archives, includes the EDK2 sources it was built
from.

## Rust crates

`perpctl`, the engine and the guest tools are built with the crates listed
in `RUST-CRATES.txt` (made by `tools/licenses/rust-crates.py`, which fails
CI when a crate's licence is not one we accept). They are all under
permissive licences (MIT, Apache-2.0, BSD, Zlib and similar). Their
licence and notice texts are in `RUST-CRATE-LICENSES.txt`, beside it.

## virtio-win drivers

Not shipped: you download the virtio-win ISO from the Fedora project and
the unattended setup installs its drivers from there.
