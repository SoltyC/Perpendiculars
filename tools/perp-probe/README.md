# perp-probe

Prints what this Mac's chip and Hypervisor.framework support: CPU features,
guest address space (IPA) size, nested virtualization, in-kernel GIC, and the
CPU ID registers a guest sees. Perpendiculars uses these facts at runtime
instead of a list of chip names, so new chips work without code changes.

```bash
./tools/perp-probe/build.sh && ./tools/perp-probe/build/perp-probe
```

Needs an Apple silicon Mac and the Xcode command-line tools
(`xcode-select --install`). Paste the output into
`spikes/stage0/results/<chip>.md` so we can compare chips.
