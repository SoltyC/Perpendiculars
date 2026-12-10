# Our patches to QEMU

`tools/bundle/build-qemu.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the QEMU source tree, to the release
pinned in `../../qemu.pin`. The build names them in its version
(`QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input)`), and
the engine reads that to know what this QEMU can do.

| Patch | Why | Upstream |
| --- | --- | --- |
| `0001-coreaudio-input.patch` | QEMU's Core Audio driver only plays sound; this lets it record from the Mac's default input, so Windows gets a microphone (`hda-duplex`) | not sent yet |

Name them `NNNN-short-description.patch` (`git format-patch` output works),
say in the patch's message why it exists and whether it went upstream, and
expect the release's source archive and this folder to be published
together (QEMU is GPL-2.0).
