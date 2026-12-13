# Perpendiculars roadmap

How we build Perpendiculars, stage by stage. The design behind each stage is in
[ARCHITECTURE.md](ARCHITECTURE.md).

**Principles**

- Every stage ends with something a person can install and use.
- Windows must work with inbox drivers first; our drivers make it faster and
  better, never "make it boot".
- The app and guest tools talk to the Engine API, never to QEMU directly, so
  the native engine can replace QEMU without touching them.
- Test on real hardware for every chip family from the start.

**Durations** assume a core team of 2–3 full-time engineers. A solo developer
should expect roughly 2–3× longer. Stage 5 (native engine) runs in parallel
with Stages 3–4 once Stage 1 is done.

```
Month:        1   2   3   4   5   6   7   8   9  10  11  12  13  14  15  16  17  18
Stage 0       ██
Stage 1           ██████
Stage 2                   ██████
Stage 3                           ██████              → 1.0
Stage 4                                   ████████
Stage 5               ░░░░░░░░████████████████████    → native engine default
Stage 6                                           ░░░░████████████████
Stage 7                                                               ongoing →
              ░ = research / part-time     █ = main focus
```

---

## Stage 0: Foundations and feasibility (2–4 weeks)

**Goal:** prove Windows 11 ARM64 boots on HVF on our hardware, and set up the
project.

Work:
- Repository, licence (Apache-2.0, done: ADR 0002), code of conduct, contribution
  guide, security policy, `THIRD_PARTY_NOTICES` (done: with the licence
  files and source archives of everything bundled).
- Apple Developer Program account; request the hypervisor entitlement setup
  and, early, the `com.apple.vm.networking` entitlement (approval takes time).
- **Spike:** boot Windows 11 ARM64 from the official ISO with upstream QEMU
  `-accel hvf`, EDK2 with Secure Boot and Microsoft 2023 keys enrolled, swtpm,
  NVMe disk, xHCI + USB keyboard/tablet, ramfb, user-mode network. Run it
  first on the M4 MacBook Air, then on an M1 (the most limited chip).
  The kit is in `spikes/stage0/` (start with `CHECKLIST.md`).
- Audit what Windows ARM64 supports in-box (NVMe, xHCI, HD Audio) and what the
  virtio-win ARM64 drivers cover (storage, net, serial, balloon, rng,
  viogpudo, virtio-fs). List every gap.
- Capability probe tool (`perp-probe`): prints CPU features, max IPA size,
  nested-virt and `hv_gic` support. Run it on every chip we can get.
- First ADRs: hypervisor backend (ADR 0001), licence (ADR 0002, done), guest agent transport,
  display pipeline.
- Test Macs: an M4 MacBook Air is available now. Still needed: an M1
  (smallest guest address space, no nested virtualization; a used M1 Mac
  mini is the cheapest option), then M2, M3 and M5, borrowed or from
  community testers running the probe and checklist.

Exit criteria:
- Windows 11 ARM64 installs and reaches the desktop on the M4, then on an M1, with
  Secure Boot on and the TPM visible in Windows.
- A written list of driver gaps with an owner for each.

## Stage 1: MVP, "Windows in a window" (6–10 weeks)

**Goal:** a Mac app a technical user can use to install and run Windows.

Work:
- Build pipeline for QEMU (pinned version, our patch set), EDK2 and swtpm as
  universal arm64 binaries, embedded in the app bundle.
- Engine API v1 and the QEMU engine: launch QEMU per VM in its own process,
  control it over QMP, map API calls to QEMU.
- QEMU display backend patch that writes the framebuffer into an IOSurface
  shared with the app, with dirty-rect notifications.
- Swift app: Control Center (create, start, stop, delete), VM window with
  Metal renderer, keyboard and absolute pointer input, basic settings (CPU,
  RAM, disk).
- Setup Assistant v1: pick an ISO (with a link to Microsoft's download page),
  check it is ARM64, generate `autounattend.xml` (local account, product key
  optional), unattended install.
- VM bundles on disk, raw sparse disk images.
- Audio out (and in) through HD Audio, if the Stage 0 audit confirmed it.

Progress (December 2026):
- [x] Rust core: VM bundles and config with defaults sized to the Mac
  (`core/vm`).
- [x] Unattended setup: `autounattend.xml` for ARM64, ISO checks (refuses
  x64 ISOs), ARM64 driver extraction from virtio-win, setup disc built with
  `hdiutil`/`xorriso` (`core/unattend`).
- [x] QEMU engine: command line for the §5 platform, firmware and swtpm
  discovery, QMP control (`engine/qemu`).
- [x] Engine API v1 and the per-VM engine process; it answers the
  installer's "Press any key to boot from CD" prompt by watching the serial
  console (`engine/api`, `engine/perp-engine`).
- [x] `perpctl`: create, start, stop, pause, resume, reset, status, list,
  set, finish-setup, logs, delete (`tools/perpctl`).
- [x] Guest agent protocol (`core/proto`).
- [x] Early Stage 2 work: `perp-service` for Windows (guest info, clean
  shutdown and restart, clock sync after the Mac sleeps), put on the setup
  disc and installed at first logon (`guest/windows/service`); the engine
  side of the channel, with `perpctl stop`/`restart` using it.
- [x] Clipboard sharing both ways (text, HTML, RTF, images): the Mac's
  pasteboard in the engine, `perp-agent` in each Windows session, relayed
  by `perp-service` (`core/clipboard`, `guest/windows/service`).
- [x] Setup discs removed automatically once the guest tools connect;
  `perpctl screenshot`.
- [x] CI: Linux tests boot real UEFI firmware with a TPM under QEMU; macOS
  build and probe; Windows build and tests of the guest tools, with a
  downloadable preview bundle.
- [ ] First full unattended install on real hardware (M4 MacBook Air).
- [x] Our own EDK2 build with Secure Boot and TPM 2.0, Microsoft's keys
  enrolled (`tools/firmware`), built and tested in CI (an unsigned
  bootloader is refused) and shipped in the app and preview download.
- [x] QEMU, swtpm and Samba inside the app: Homebrew's builds made
  self-contained by `tools/bundle/bundle-macos-tools.py`, checked in CI
  with Homebrew's copies uninstalled (boot with TPM and Secure Boot, SMB).
- [x] QEMU, Samba and swtpm are our own builds: the releases pinned in
  `tools/bundle/*.pin` (by SHA-256, or git commit for swtpm/libtpms) with
  our patch folders, only the features the engine uses, built and tested
  in CI. The libraries they use still come from Homebrew.
- [x] First Mac app (`apps/macos`): VM list, live screen preview, controls,
  New VM sheet, menu-bar menu; it drives `perpctl` (`--json`).
- [x] Snapshots (disk, UEFI variables and TPM together), clones with a new
  identity, and rename, using APFS `clonefile()`; in `perpctl` and the app.
  Snapshots of a running VM (with memory) come with suspend/resume.
- [x] Shared folders: Mac folders as Windows drives over SMB (Samba inside
  the VM's private network, a new logon each start), in `perpctl share` and
  the app ([ADR 0004](decisions/0004-shared-folders-over-smb.md)).
- [x] Settings in the app (processors, memory, window, port forwards) and
  growing the disk; the guest tools extend C: into the new space.
- [x] The VM's screen inside the app, without patching QEMU: the engine
  reads QEMU's VNC server on a private socket into a shared-memory
  framebuffer file; the app maps it and sends keyboard (by key position,
  as PC scan codes) and absolute pointer input over the Engine API.
- [x] Mac shortcuts in Windows (Command-C is Control-C, Command alone opens
  Start; a setting makes Command the Windows key), and the app's window as
  the default display (QEMU's own window on request).
- [x] Release pipeline: disk image on every build; a tag makes a draft
  release with the third-party sources; Developer ID signing and
  notarization switch on with the repository secrets (needs the Apple
  Developer Program account from Stage 0).
- [ ] Zero-copy display: an IOSurface-backed framebuffer and a Metal view
  (the app copies each changed frame into a CGImage today).

Exit criteria:
- From a fresh Mac and a downloaded ISO, a user reaches a Windows desktop with
  network and sound, without touching QEMU or a terminal.
- Works on M1, M2, M3, M4, M5, on macOS 14 and the latest macOS.
- Release: **0.1 alpha** (signed, notarized DMG on GitHub Releases).

## Stage 2: Guest Tools v1 and core integration (6–10 weeks)

**Goal:** Windows stops feeling like a remote screen.

Work:
- Guest tools ISO and signed MSI, installed silently by the unattended setup;
  pinned virtio-win drivers (NetKVM, vioser, balloon, viorng, viostor).
- Display driver: virtio-gpu + `viogpudo` (ARM64). Live resize (built,
  opt-in after install), any resolution, Retina (built: the app sends
  pixels and 200%, the agent sets Windows' scaling; drawn pixel for pixel),
  hardware cursor (built: Windows' pointer becomes the Mac pointer).
- Agent channel over virtio-serial; agent protocol v1 with feature
  negotiation.
- `perp-service`: time sync after sleep, graceful shutdown/restart on request.
- `perp-agent`: clipboard (text, RTF, HTML, images), resolution and DPI
  changes. (Cursor shape comes from virtio-gpu instead; see above.)
- Shared folders v1 (WinFsp over the agent channel): Mac home folders as
  Windows drive letters.
- Keyboard: Mac layouts (built: Windows gets the Mac's layout at install;
  ISO keyboards' § and ` keys go by place), Cmd ↔ Ctrl mapping options
  (built: Mac shortcuts), shortcut capture toggle.
- Memory balloon so idle Windows gives RAM back to macOS (built: free page
  reporting, and when macOS reports memory pressure the engine asks
  Windows' balloon driver for a quarter at a time, down to half (at least
  3 GiB), and gives it back once the Mac has been calm for a minute).

Exit criteria:
- Resize the window and Windows follows within a second, sharp on Retina.
- Copy and paste in both directions; open a Mac file from Windows Explorer.
- Clean shutdown when quitting the app (built: quitting asks whether to
  suspend, shut down or keep running, or does what Settings says);
  correct clock after the Mac sleeps.
- Release: **0.2 alpha**.

## Stage 3: Polish, reliability and 1.0 (6–8 weeks)

**Goal:** something we can recommend to non-technical users.

Work:
- Setup Assistant v2: one click from "I have nothing" to a Windows desktop
  (built: **Install Windows** finds the ISOs on the Mac or downloads them,
  Windows through Microsoft's own page in the app, then creates and starts
  the VM; `install.sh` installs the app itself in one command),
  progress and time estimates (built: four steps from Windows' restarts,
  minutes so far against the usual 25–30), clear licence-key step (built:
  the generic key without one), recovery from failed installs (noticing
  one is built: a still screen for 20 min or over 90 min flags it).
- Suspend / resume to disk (built for VMs with a virtio disk; installed
  NVMe VMs switch with `set --fast-disk`); snapshots and clones with APFS
  `clonefile()`;
  snapshot manager UI.
- Full settings UI, performance profiles (battery / balanced / max) (built:
  balanced, battery: efficiency cores on battery power, performance: no
  idle sleep),
  handling of Mac sleep and App Nap, energy impact tuning.
- Full-screen mode, multiple displays.
- Sparkle auto-updates for the app; auto-update for guest tools (built:
  the app sends its own tools to a VM with older ones, which installs and
  restarts them; `perpctl update-tools`, an Update button, and Settings >
  General to turn the automatic update off).
- Protecting the Mac ([ADR 0005](decisions/0005-protecting-the-mac.md)):
  Seatbelt sandboxes for QEMU, `smbd`, `swtpm` and the engine, with probe
  tests in CI; Windows kept off the Mac's localhost; narrower shared
  folder defaults; fuzzed parsers. Before 1.0.
- Error reporting: readable error messages, opt-in crash reports. (The
  "collect diagnostics" button is done: `perpctl diagnose`, **Save
  Diagnostics** in the Logs sheet.)
- Accessibility (VoiceOver for the host UI), localisation framework.
- Mac test farm running the nightly install-and-test suite on every chip.
- Website, user guide, troubleshooting docs, Homebrew cask.

Exit criteria:
- 1-week public beta with no data-loss bugs and no blocker bugs open.
- Unattended install success rate above 98% on the test farm.
- Release: **1.0**.

## Stage 4: Seamless macOS experience (8–12 weeks)

**Goal:** the features that make people pay for commercial products, for free.

Work:
- **Intersect mode**: Windows apps as individual Mac windows (window
  tracking in the agent, per-window NSWindows in the host, focus and z-order
  sync, Dock icons, Cmd-Tab).
- Windows Start menu in the Dock and Launchpad; launch Windows apps from
  Spotlight. (Started: the guest tools list the Start menu's apps, Store
  apps included, and start them; `perpctl apps`/`open --app` and the
  app's Apps… sheet. Next: Dock and Launchpad entries, icons.)
- "Open with" Windows apps from Finder, and Mac apps from Windows Explorer;
  file type associations. (Started: Mac files in a shared folder open in
  Windows with its default app: `perpctl open NAME FILE`, Open Mac File…
  in the Apps… sheet. Next: a Finder "Open with" entry.)
- Drag and drop files between Finder and Windows.
- AI agents control Windows through MCP (`perp-mcp`,
  [ADR 0006](decisions/0006-agent-control-over-mcp.md)): screenshots and
  input first, then layout-independent typing and UI Automation for
  precise control, commands and file exchange; off by default per VM,
  scoped, audited, with a visible Stop.
- USB device passthrough (built in the QEMU engine: `perpctl usb`, the app's
  USB… sheet; the native engine needs its own, with IOKit).
- Microphone and camera. Microphone done in the QEMU engine (our Core Audio
  recording patch, `tools/bundle/patches/qemu`); camera through USB video
  passthrough or a virtual camera device.
- Printing: share Mac printers with Windows.
- Windows notifications as macOS notifications.
- Trackpad gestures as Windows precision-touchpad input.
- `perpctl` command-line tool.

Exit criteria:
- Daily-driver test: a team member uses Office, a browser and a line-of-business
  x64 app in Intersect mode for a week without falling back to the full
  desktop.
- Release: **1.x**.

## Stage 5: Native engine (parallel track; research from month 3, main effort months 6–14)

**Goal:** replace QEMU with our own Rust VMM on Hypervisor.framework for
speed, size and control.

Work, in order:
1. VMM core: vCPU threads, memory mapping (16 KB host pages), PSCI, ARM
   generic timer, MMIO/exit handling.
2. Interrupts: in-kernel GICv3 via `hv_gic` on macOS 15+ (big win over
   emulated GIC).
3. Firmware hand-off: load our EDK2 build, ACPI tables, NVRAM.
4. Devices: NVMe, xHCI + HID, virtio (blk, net, serial, balloon, rng, gpu,
   sound), TPM CRB to swtpm, PL031 RTC, PL011 UART for debugging.
5. User-mode NAT network stack; vmnet bridged mode when the entitlement is
   granted.
6. virtio-fs with a macOS file server (Shared folders v2).
7. Suspend/resume, snapshots, live device state save.
8. **Nested virtualization** on M3 and later (macOS 15+): enables WSL 2,
   Hyper-V, Windows Sandbox, VBS / Memory integrity inside Windows.
9. Fuzzing harnesses for every device and a security review before it ships.

Rollout:
- Behind a per-VM "Use native engine (beta)" switch, same VM bundles as the
  QEMU engine.
- Default for new VMs once it matches QEMU on the full test suite and beats it
  on benchmarks; QEMU engine kept as a fallback, and for macOS 14.

Exit criteria:
- Passes the full nightly suite on all chips.
- Performance targets: CPU-bound benchmarks within 95% of native macOS on the
  same number of cores; disk sequential throughput above 2 GB/s; idle
  host CPU below 2%; boot to desktop under 15 s on M3+.
- Release: **2.0** (native engine default on macOS 15+).

## Stage 6: GPU acceleration (research from month 10, main effort months 12–18+)

**Goal:** hardware-accelerated 3D in Windows (games, CAD, creative apps).

Work:
- Prototype: Vulkan forwarded over virtio-gpu to the host, run on Metal via a
  Vulkan-on-Metal layer. Measure overhead with real apps.
- Guest WDDM driver: kernel-mode miniport + user-mode drivers, built on the
  Stage 2 display driver. Microsoft attestation signing pipeline (EV
  certificate).
- DirectX in the guest: DXVK (D3D9–11) and vkd3d-proton (D3D12) mapped to the
  forwarded Vulkan device; OpenGL through Mesa (Zink).
- Order of support: D3D11 (most apps) → D3D12 → OpenGL → video decode.

Exit criteria:
- A defined set of apps and games runs at playable frame rates on M1 and
  better on newer chips.
- No regression in stability for users with acceleration turned off (it stays
  a per-VM switch until mature).

This stage carries the most risk. Commercial products took years to get here;
if the prototype shows the approach cannot meet the bar, we revisit the design
before committing the team.

## Stage 7: Ongoing

- New chips (M6 and later): run the probe and full suite as soon as hardware
  ships; enable new CPU features as Hypervisor.framework exposes them.
- New macOS releases: test betas from WWDC onwards, fix before release day.
- Windows feature updates: test Insider builds on the farm.
- Security: fuzzing, dependency updates (QEMU, EDK2, swtpm, virtio-win,
  WinFsp), coordinated disclosure.
- Community: extension points (`perpctl`, Engine API), docs,
  translations.
- Possible extras: Linux ARM64 guests (cheap once the engine exists), VM
  templates, managed deployment for IT teams.

---

## Key risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| 3D acceleration is far harder than expected | Games and pro apps stay slow | It is the last stage and optional; WARP covers everyday apps; prototype before committing |
| Gaps in ARM64 virtio-win drivers | Missing devices or slow I/O | Stage 0 audit; prefer devices with inbox drivers; write our own where needed |
| Driver signing costs and process | Cannot ship our own kernel drivers | Budget an EV certificate and Partner Center account early (Stage 0) |
| Apple entitlements (vmnet) are slow or refused | No bridged networking | User-mode NAT is the default; privileged helper as fallback |
| Hypervisor.framework changes or bugs in new macOS | Breakage on release day | Test every beta from June; keep the QEMU engine as fallback |
| Microsoft's support position on virtualized Windows 11 ARM | Users unsure whether it is "supported" | Document clearly; users licence Windows directly from Microsoft; track Microsoft's guidance |
| Security bug in device emulation (VM escape) | Users' Macs at risk | Rust, sandboxed engine, fuzzing, external audit before 2.0, fast updates |
| Small team, large scope | Delays | Strict stage gates; QEMU first so the product is useful early; welcome contributors |
| Project running costs (Apple, Microsoft signing, test hardware) | Free app still costs money to build | GitHub Sponsors / Open Collective; costs are small compared with a commercial licence |

## Next steps

1. Agree on the licence and the backend decision (ADR 0001).
2. Get an Apple Developer account and a first set of test Macs.
3. Run the Stage 0 spike and the driver audit.
4. Turn Stage 1 into issues and start the Swift app and the QEMU engine.
