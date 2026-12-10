# Our patches to Samba

`tools/bundle/build-samba.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the Samba source tree. There are none yet:
the shipped Samba is the release pinned in `../../samba.pin` as it is.

Name them `NNNN-short-description.patch`, say in the patch's message why it
exists and whether it went upstream, and expect the release's source archive
and this folder to be published together (Samba is GPL-3.0).
