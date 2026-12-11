# Our patches to QEMU

`tools/bundle/build-qemu.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the QEMU source tree, to the release
pinned in `../../qemu.pin`. The build names them in its version
(`QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input slirp-host-loopback slirp-guestfwd-unix)`), and
the engine reads that to know what this QEMU can do.

| Patch | Why | Upstream |
| --- | --- | --- |
| `0001-coreaudio-input.patch` | QEMU's Core Audio driver only plays sound; this lets it record from the Mac's default input, so Windows gets a microphone (`hda-duplex`) | not sent yet |
| `0002-slirp-host-loopback.patch` | `-netdev user` sends the guest's connections to 10.0.2.2 to the host's 127.0.0.1, so Windows reaches services meant for the Mac alone; this adds `host-loopback=off` (libslirp's `disable_host_loopback`), which the engine passes unless the VM allows it ([ADR 0005](../../../../docs/decisions/0005-protecting-the-mac.md)) | not sent yet |
| `0003-slirp-guestfwd-unix.patch` | `guestfwd` could only start a program for each guest connection (`cmd:`), so QEMU started Samba and Samba inherited QEMU's sandbox; this adds `guestfwd=...-unix:PATH`, a new connection to a Unix socket for each guest connection (libslirp's `slirp_add_unix`, 4.7+), which the engine serves by starting `smbd` itself, in a sandbox of its own ([ADR 0005](../../../../docs/decisions/0005-protecting-the-mac.md)) | not sent yet |

Name them `NNNN-short-description.patch` (`git format-patch` output works),
say in the patch's message why it exists and whether it went upstream, and
expect the release's source archive and this folder to be published
together (QEMU is GPL-2.0).
