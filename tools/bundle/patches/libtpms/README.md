# Our patches to libtpms

`tools/bundle/build-swtpm.sh` applies every `*.patch` here, in name order,
with `patch -p1` from the top of the libtpms source tree. There are none yet:
the shipped libtpms is the release pinned in `../../swtpm.pin` as it is.
