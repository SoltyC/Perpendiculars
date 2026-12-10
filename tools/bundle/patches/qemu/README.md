# Our patches to QEMU

`tools/bundle/build-qemu.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the QEMU source tree. There are none yet:
the shipped QEMU is the release pinned in `../../qemu.pin` as it is.

Name them `NNNN-short-description.patch` (`git format-patch` output works),
say in the patch's message why it exists and whether it went upstream, and
expect the release's source archive and this folder to be published
together (QEMU is GPL-2.0).
