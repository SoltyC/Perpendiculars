# Perpendiculars

**Run Windows 11 on Apple silicon Macs, for free.**

Perpendiculars is a free, open-source virtualization app for macOS that runs
Windows 11 on ARM on every Apple silicon Mac (M1 through M5, and later chips
through runtime capability detection). The only thing a user pays for is their
own Windows licence.

The goal is to make Windows feel like part of macOS, not a separate computer
in a window:

- **One-click setup**: download the official Windows 11 ARM64 ISO from
  Microsoft, create the VM, install unattended, and land on a ready desktop.
- **Intersect mode**: Windows apps run as normal Mac windows, with Dock icons,
  Cmd-Tab, and no Windows desktop in the way.
- **Shared clipboard, files, drag and drop**, Retina displays, dynamic
  resizing, audio, USB devices and printers.
- **Runs x86/x64 Windows apps** through Windows 11's built-in Prism emulator.
- **Fast and light**: built directly on Apple's Hypervisor.framework, with
  snapshots and clones on APFS.

> Status: **Stage 0 (feasibility)**. There is no app yet. The Stage 0 test
> kit (capability probe and Windows boot test) is in
> [spikes/stage0](spikes/stage0/CHECKLIST.md).

## Documents

| Document | What it covers |
| --- | --- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the system is built: host app, engine, firmware, devices, guest tools, chip support |
| [docs/ROADMAP.md](docs/ROADMAP.md) | The stages we build it in, with deliverables, exit criteria and risks |
| [docs/decisions/](docs/decisions/) | Architecture decision records (ADRs) |
| [spikes/stage0/](spikes/stage0/CHECKLIST.md) | Stage 0 test kit: boot Windows 11 ARM on your Mac and record what works |
| [tools/perp-probe/](tools/perp-probe/) | Reports what your Mac's chip and hypervisor support |

## What Perpendiculars is not

- It does not ship, sell or activate Windows. Users bring their own licence
  key and download Windows from Microsoft.
- It does not run x86 Windows. Apple silicon runs the ARM64 edition of
  Windows 11, which runs most x86/x64 apps through emulation.

## Licence

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
