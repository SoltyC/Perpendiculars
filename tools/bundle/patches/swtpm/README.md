# Our patches to swtpm

`tools/bundle/build-swtpm.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the swtpm source tree. There are none yet:
the shipped swtpm is the release pinned in `../../swtpm.pin` as it is.
