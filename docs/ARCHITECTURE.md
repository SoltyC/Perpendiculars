# Perpendiculars architecture

This document describes how Perpendiculars is built. The order in which we
build it is in [ROADMAP.md](ROADMAP.md).

## 1. Goals and constraints

**Goals**

1. Run Windows 11 ARM64 on every Apple silicon Mac, free of charge.
2. Make Windows feel native on macOS: windows, clipboard, files, displays,
   input, audio and devices should just work.
3. Be fast: near-native CPU performance, fast disk, low idle overhead, long
   battery life.
4. Be safe: the VM must not be able to compromise the Mac.

**Hard constraints**

- Apple silicon runs **Windows 11 on ARM** (ARM64), not x86 Windows. Windows
  11 ARM runs most x86/x64 apps itself through its built-in Prism emulator,
  so we do not have to.
- Windows 11 requires **UEFI, Secure Boot, TPM 2.0**, 4 GB RAM and 64 GB
  disk.
- We **never distribute Windows**. Users download the official ARM64 ISO from
  Microsoft and enter their own product key.
- Shipping a Mac app outside the App Store requires an Apple Developer ID
  (signing + notarization) and the `com.apple.security.hypervisor`
  entitlement. Shipping our own Windows kernel drivers requires Microsoft
  attestation signing (an EV code-signing certificate). The app is free to
  users; these are the project's running costs.

**Prior art to learn from (not copy)**: UTM (QEMU on macOS, open source),
VMware Fusion, Parallels Desktop, Apple's Virtualization.framework samples,
the rust-vmm project, Cloud Hypervisor, libkrun.

## 2. System overview

```
┌──────────────────────────── macOS host ─────────────────────────────┐
│                                                                     │
│  Perpendiculars.app  (Swift, SwiftUI + AppKit + Metal)              │
│  ├─ Control Center    VM library, create / start / stop, settings   │
│  ├─ Setup Assistant   ISO download, unattended install, licence key │
│  ├─ VM Window         Metal renderer, keyboard / mouse capture      │
│  ├─ Intersect mode    one NSWindow per Windows app window           │
│  ├─ Integration svc   clipboard, drag & drop, file shares, Dock     │
│  └─ Menu bar extra    quick actions                                 │
│           │  Engine API (JSON/socket)▲ IOSurface frames (shared mem) │
│           ▼                          │                              │
│  perp-engine  (one process per VM, sandboxed, hypervisor entitled)  │
│  ├─ Engine A: QEMU + hvf accelerator     (Stages 1–4)               │
│  └─ Engine B: native Rust VMM on HVF     (Stage 5+)                 │
│     vCPUs · memory · GICv3 · timers · UEFI · TPM · virtio · USB …   │
│           │                                                         │
│  Hypervisor.framework  (Apple, kernel)                              │
└───────────┼─────────────────────────────────────────────────────────┘
            ▼
┌──────────────────────────── Windows 11 ARM64 guest ─────────────────┐
│  Perpendiculars Guest Tools (MSI)                                   │
│  ├─ Drivers        virtio storage/net/serial/balloon, display, FS   │
│  ├─ perp-service   SYSTEM service: time, shutdown, updates, shares  │
│  └─ perp-agent     per-user agent: clipboard, resolution, windows,  │
│                    app list, file associations, notifications       │
│        ▲ agent channel (virtio-serial, later virtio-vsock)          │
└─────────────────────────────────────────────────────────────────────┘
```

### Components and languages

| Component | Language / tech | Why |
| --- | --- | --- |
| Host app | Swift, SwiftUI, AppKit, Metal | Native look, windowing, Metal rendering, Keychain, Dock integration |
| Engine API | Newline-delimited JSON over a per-VM Unix socket ([ADR 0003](decisions/0003-rust-core-and-engine-transport.md)) | Process isolation, crash containment, testable anywhere |
| Shared core | Rust crates (`perp-vm`, `perp-unattend`, `perp-proto`), C ABI for Swift | One implementation for app, CLI, engines and guest tools |
| Native engine | Rust | Device emulation is the VM's security boundary; memory safety matters most here |
| QEMU engine | Upstream QEMU + small patch set, C | Proven Windows ARM64 support |
| Firmware | EDK2 `ArmVirtPkg`, built by us | Open-source UEFI with Secure Boot |
| TPM | swtpm / libtpms | Software TPM 2.0 |
| Guest agent and service | Rust (`windows-rs`), cross-compiled to `aarch64-pc-windows-msvc` | One language with the engine; no runtime to install |
| Guest installer | WiX (MSI), signed | Silent install during setup, clean upgrades |
| CLI | Rust (`perpctl`) talking to the same Engine API | First UI, then scripting and automation |
| AI agents | Rust (`perp-mcp`, an MCP server on stdio) on an agent session of the Engine API | Off until the owner allows scopes; the app shows it and can stop it ([ADR 0006](decisions/0006-agent-control-over-mcp.md)) |

### Proposed repository layout

```
perpendiculars/
├─ apps/macos/            Perpendiculars.app (Xcode project, Swift packages)
├─ core/
│  ├─ vm/                 perp-vm: VM bundles, config.json, defaults per Mac
│  ├─ unattend/           perp-unattend: autounattend.xml, drivers, setup disc
│  └─ proto/              perp-proto: guest agent protocol (host and guest)
├─ engine/
│  ├─ api/                perp-engine-api: Engine API messages and transport
│  ├─ qemu/               perp-qemu: QEMU command line, firmware, TPM, QMP
│  ├─ perp-engine/        the per-VM engine process
│  └─ native/             Rust VMM (Stage 5: vcpu, memory, devices, virtio …)
├─ tools/firmware/        EDK2 build, Secure Boot key enrolment, NVRAM template
├─ guest/windows/
│  ├─ agent/              perp-agent (Rust)
│  ├─ service/            perp-service (Rust)
│  ├─ drivers/            driver sources (ours) and pinned third-party drivers
│  └─ installer/          WiX MSI + guest tools ISO builder
├─ tools/perpctl/         command-line tool (and the perp-engine binary)
├─ tools/perp-client/     what perpctl and perp-mcp share (finding, starting, stopping VMs)
├─ tools/perp-mcp/        MCP server for AI agents
├─ tools/perp-sandbox/    runs helpers in their Seatbelt profiles
├─ tools/perp-probe/      chip and Hypervisor.framework capability probe
├─ spikes/                throwaway experiments (Stage 0)
├─ ci/                    build, signing, notarization, test-farm scripts
└─ docs/                  architecture, roadmap, ADRs
```

## 3. Host application

### Control Center
- Library of VMs, each a bundle: `~/Library/Application Support/Perpendiculars/VMs/<name>.perpvm/`
  containing `config.json`, `disk.img`, `nvram.fd`, `tpm/`, `snapshots/`, `icon.png`.
- Start, stop, pause, suspend, restart, delete, clone, snapshot.
- Per-VM settings: CPU count, memory, disk size, shared folders, network
  mode, display mode, devices, performance profile (battery / balanced / max).
- Defaults chosen from the Mac: half the performance cores, a third of RAM
  (minimum 4 GB), 64 GB sparse disk.

### Setup Assistant (the "first five minutes")
1. Detect the chip and its capabilities (see §8) and explain what will work.
2. Get Windows: Microsoft's official Windows 11 ARM64 download page, shown
   in the app (the user picks the language and presses Download; the app
   takes the ISO link the page gives and downloads it), or an ISO already
   on the Mac (`perpctl isos` finds it). Verify it is an ARM64 image. The
   virtio-win drivers ISO comes from the Fedora project the same way.
3. Ask for edition, account name, password, optional product key (stored in
   the Keychain, never sent anywhere but the VM) and language.
4. Generate an `autounattend.xml` and a small secondary ISO containing it and
   the guest tools: partitions the disk, skips the online-account and network
   requirements of OOBE where Windows allows it, creates a local account, and
   installs drivers and guest tools.
5. Boot, install unattended with a progress view, reboot into a ready
   desktop. Target: under 20 minutes on an M1, no user input after step 3.

Activation is between the user and Microsoft. Perpendiculars only passes the
key the user typed into the unattended setup, or lets them activate later in
Windows Settings.

### VM Window
- Today: the engine reads the screen from QEMU's VNC server on a private
  Unix socket and writes it into a **shared-memory framebuffer file** in the
  VM's runtime folder (BGRX pixels, a seqlock sequence and the dirty
  rectangle in a 64-byte header; after the pixels, the guest's pointer
  when its display has one). The app maps the file, draws changed
  frames into a layer-backed `NSView`, and sends keyboard (by key position)
  and absolute pointer input through the Engine API's `input` request. Any
  engine can fill the same file, so the app does not change with the engine.
- Later: the same file layout on an **IOSurface**, sampled by a
  `CAMetalLayer` as a texture, with only dirty regions uploaded.
- Retina: the guest renders at the window's backing pixel size; the agent sets
  Windows DPI scaling to match (100% / 150% / 200%).
- Live resize (built, opt-in: `set --resizable-display`): the app sends its
  view's size in points (debounced) as `set_display_size`; the engine asks
  QEMU for it with VNC `SetDesktopSize` (QEMU passes it to virtio-gpu, so
  `viogpudo` offers that size as a mode) and sends `SetDisplay` to the guest
  tools, whose per-user agent switches the virtio GPU's display (found by
  its PCI id, not the first display) to it with `ChangeDisplaySettingsEx`,
  waiting up to 5 s for the mode, and reports `DisplayChanged`. Sizes are
  clamped to 800×600–7680×4320, width a multiple of 8, height even. Windows
  runs at 100% scale (one Windows pixel per Mac point) for now.
- Pointer: with ramfb Windows draws its pointer into the screen and the Mac
  pointer hides over it. With virtio-gpu, `viogpudo` gives Windows' pointer
  to QEMU separately, and QEMU's VNC server never draws it into the screen:
  it sends it only to clients that ask for the alpha-cursor encoding. The
  engine asks, writes the pointer (BGRA, hot spot, a serial) into the
  framebuffer file, and the app makes it the Mac pointer, scaled like the
  screen, so it moves with no lag. QEMU does not tell VNC clients when the
  guest hides its pointer, so the last shape stays.
- Full screen per display, and multi-display (one guest monitor per Mac
  display) later.
- Input: keyboard events translated from macOS key codes to USB HID usages;
  absolute pointer through a USB tablet (no mouse capture needed); configurable
  shortcut mapping (Cmd ↔ Ctrl for copy/paste, Cmd-Tab stays on macOS unless
  captured); trackpad gestures mapped to Windows precision touchpad events in a
  later stage.

### Intersect mode (Windows apps as Mac windows)
- The guest agent reports every visible top-level window: handle, title,
  icon, rectangle, z-order, state, owner process. It sends deltas whenever
  something changes.
- The host creates one borderless, shadowed `NSWindow` per Windows window and
  draws the matching region of the guest framebuffer into it. The guest
  desktop is sized to cover the union of the Mac's displays; the Windows
  taskbar and wallpaper are hidden.
- Focus, moves, resizes, minimise and close are sent back to the agent, which
  applies them with Win32 calls.
- Each running Windows app gets a Dock icon and appears in Cmd-Tab (through a
  lightweight per-app helper process or `NSApplication` proxy).
- The Windows Start menu becomes a Dock folder / Launchpad folder; Mac files
  can be opened with Windows apps ("Open with ▸ Windows ▸ Word"), and Windows
  apps can be registered for file types.

### Integration services (host side of the agent channel)
- Clipboard: text, RTF, HTML, images, file lists (files transferred through
  the shared-folder service).
- Drag and drop: Finder → Windows window (copy in), Windows → Finder (copy out).
- Shared folders: Home, Desktop, Documents, Downloads or any folder, mapped as
  drive letters in Windows.
- Time sync after sleep, graceful shutdown on quit, Windows notifications
  shown as macOS notifications, battery status passed to the guest (ACPI).

## 4. Engine API

A small, versioned API every engine implements, defined in `engine/api`.
It is newline-delimited JSON over a Unix socket at
`<runtime dir>/<vm id>/engine.sock`, for example:

```
→ {"id": 1, "method": "status"}
← {"id": 1, "result": {"state": "running", "accelerator": "hvf", ...}}
```

Implemented today: `hello`, `status` (including what the guest tools
report), `pause`, `resume`, `shutdown` (clean, through the guest tools, else
the power button), `power_button`, `reset`, `force_stop`, `send_key`,
`screenshot`. The full planned surface:

```
create(config) / destroy
start / stop(force) / pause / resume
suspend(to: file) / restore(from: file)
snapshot.create / snapshot.restore / snapshot.delete
display.attach → IOSurface handles + dirty-rect notifications
input.key(usage, down) / input.pointer(x, y, buttons) / input.scroll / input.touch
agent.open() → bidirectional byte stream to the guest agent
devices.usb.attach(id) / devices.usb.detach(id)
stats → CPU, memory, disk and network counters
events → state changes, guest crash, agent connected, errors
```

The engine runs in its own process per VM so a crashing or compromised VM
cannot take the app (or other VMs) down. The engine and the programs it
starts (QEMU, `smbd`, `swtpm`) are to be sandboxed, each holding only what
it needs: hypervisor, file access to its VM bundle and user-chosen shares,
and network, through `perp-sandbox` (`tools/perp-sandbox`), which applies a
Seatbelt profile and then runs the program. QEMU and `swtpm` have
profiles, and so does `smbd`, which the engine starts for each shared
folder connection, so QEMU starts no programs. The rest of the plan is
[ADR 0005](decisions/0005-protecting-the-mac.md).

## 5. Virtual machine platform

What the guest sees. Chosen so that **Windows installs with its inbox drivers
alone**, and our drivers add speed and integration afterwards.

| Area | Device | Windows driver | Notes |
| --- | --- | --- | --- |
| CPU | ARMv8 vCPUs via HVF | inbox | Count and features from the host; see §8 |
| Interrupts | GICv3 | inbox | QEMU: emulated. Native: in-kernel `hv_gic` (macOS 15+) |
| Timers | ARM generic timer | inbox | Virtual timer handled by HVF |
| Firmware | EDK2 UEFI with Secure Boot, ACPI tables | — | Our own build (`tools/firmware/build-edk2.sh`: ArmVirtQemu with Secure Boot and TPM 2.0, no built-in shell). Microsoft's OEM platform key, both Microsoft KEKs and all Microsoft db certificates, 2011 and 2023, are enrolled in the variable template. QEMU's own aarch64 firmware has no Secure Boot |
| TPM | TPM 2.0 via swtpm (TIS interface in the QEMU engine) | inbox | State stored per VM, encrypted with a key in the Keychain |
| Boot disk | NVMe | inbox (`stornvme`) | Lets Windows install without extra drivers |
| Fast disk | virtio-blk | virtio-win `viostor` | At create (`--fast-disk`) or switched after install (`set --fast-disk`); needed for suspend |
| Network | virtio-net | virtio-win `NetKVM` (ARM64) | Installed from the guest tools ISO during setup |
| USB | xHCI controller + HID keyboard + HID tablet; Mac devices passed through on request (QEMU `usb-host`, libusb) | inbox | Absolute pointer, no capture. macOS keeps devices it has a driver for |
| Display | ramfb (default), or virtio-gpu once Windows is installed (`set --resizable-display`) | inbox Basic Display, or `viogpudo` / later our driver | See §6 |
| Audio | Intel HDA (initial), virtio-sound (later) | inbox HD Audio, later ours | Validate HDA on ARM64 in Stage 0 |
| Agent channel | virtio-serial port `org.perpendiculars.agent.0` | virtio-win `vioser` | Later virtio-vsock |
| Memory | virtio-balloon + free page reporting | virtio-win `Balloon` | Return unused RAM to macOS |
| Entropy | virtio-rng | virtio-win `viorng` | |
| Shared folders | SMB inside the user-mode network (v1), virtio-fs (v2) | inbox SMB client | See §7, ADR 0004 |
| Power, battery | ACPI GED, battery device | inbox | Shutdown button, battery level |

The exact ARM64 coverage of the virtio-win driver set is audited in Stage 0;
any gap becomes our own driver work.

### Storage
- Disk images are **raw sparse files on APFS**. Snapshots and VM clones use
  `clonefile()`: instant, and they only use space for blocks that change.
- The QEMU engine can use qcow2 where it helps, but raw + APFS clones is the
  default for both engines so VM bundles stay portable between them.
- TRIM / discard is passed through so deleted Windows files free Mac space.

### Networking
- Default: **user-mode NAT** inside the engine (QEMU's `user` network first,
  our own NAT stack in the native engine). Needs no privileges or special
  entitlements and works on Wi-Fi and VPNs.
- Optional: **bridged / shared** through `vmnet.framework`. This needs the
  `com.apple.vm.networking` entitlement, which Apple grants on request; until
  we have it, bridged mode needs a small privileged helper.
- Port forwarding UI for running servers inside Windows.

### Suspend, resume and snapshots
- Suspend writes guest RAM plus device state to the VM bundle and resumes in
  seconds. Memory images are compressed and written sparsely.
- Built in the QEMU engine (`perpctl suspend`, Suspend in the app): QEMU's
  migration to `file:` writes `saved-state.bin` in the bundle (zero pages
  take no space; the TPM's state goes with it), and the next start launches
  QEMU with `-incoming defer` and loads it. Only VMs with a virtio disk
  (`create --fast-disk`) can be suspended: QEMU's NVMe device cannot be
  saved. An installed NVMe VM moves with `set --fast-disk`: its next
  starts add an empty virtio disk (QEMU's `null-co` driver, last on the
  command line so no other device changes PCI slot), Windows installs
  viostor for it as a boot driver, the guest tools report that
  (`GuestInfo.boot_drivers`: the service's `Start` is 0), and when Windows
  then shuts itself down the engine switches the boot disk to virtio.
  Snapshots record the disk's interface, so restoring one from before the
  switch boots from NVMe again (and the move starts over). While a state is saved the VM's hardware, disk and snapshots are
  locked; `stop --force` discards it. The guest tools answer a Hello they
  did not ask for, so a resumed engine (which says Hello first) learns
  their features, and the engine then sets Windows' clock.
- Snapshots: disk via APFS clone, plus an optional memory image for
  "running" snapshots.
- Built so far (`core/vm/src/snapshot.rs`, `clone.rs`): snapshots of a
  stopped VM in `snapshots/<id>/`, holding clones of the disk, `nvram.fd` and
  `tpm/`. The TPM is always saved with the disk because BitLocker and Windows
  Hello keys live in it. Restore stages the copies beside the originals and
  then renames them into place, so a failure leaves the VM untouched. Clones
  of a whole VM get a new id (so a new SMBIOS UUID and MAC address), no
  snapshots and no port forwards. Off APFS, files are copied with holes kept
  (`FICLONE` is tried first on Linux).

## 6. Graphics

Graphics is the hardest part to make feel native, so it is layered:

1. **Boot and install**: UEFI GOP framebuffer (ramfb) → Microsoft Basic
   Display Adapter. Works with zero drivers. Fixed resolution.
2. **Display driver (Stage 2)**: virtio-gpu with a WDDM **display-only
   driver** (start from virtio-win's `viogpudo`, ARM64 build). Gives arbitrary
   resolutions, live resize, Retina sizes, multiple monitors, hardware cursor.
   Built so far: live resize and the hardware cursor (as the Mac pointer),
   as a per-VM choice made after install. The VM
   has either ramfb or virtio-gpu, not both: with both, Windows would see two
   monitors. With virtio-gpu the firmware still shows (its virtio-gpu
   driver), but Windows shows nothing between leaving the firmware and
   loading `viogpudo` (no boot, crash or recovery screens), and Windows Setup
   has no driver for it; so new VMs use ramfb. virtio-gpu goes last on the
   command line so no other device changes PCI slot. Upstream QEMU has no
   device that is ramfb until the driver takes over (UTM's fork has one).
   3D in Windows still renders on the CPU through Microsoft's WARP, which is
   good enough for desktop apps, Office and browsers.
3. **3D acceleration (Stage 6)**: a paravirtual GPU. The guest needs a full
   WDDM driver (kernel-mode miniport + user-mode drivers) that sends rendering
   commands to the host; the host executes them on Metal. Candidate approach:
   Vulkan forwarded over virtio-gpu (as Mesa's Venus does on Linux), executed
   on the host through a Vulkan-on-Metal layer (MoltenVK or KosmicKrisp), with
   DirectX in the guest mapped to Vulkan by DXVK (D3D9–11) and vkd3d-proton
   (D3D12). This is multi-quarter research with real risk; it is scheduled
   last and does not block anything else.

## 7. Windows Guest Tools

Shipped as `PerpendicularsTools.iso` attached at setup and installed silently;
updated later from the host. Today `perp-service.exe` alone rides on the
setup disc and is installed by the first-logon script
([guest/windows/service](../guest/windows/service/README.md)).

- **Drivers**: virtio storage, network, serial, balloon, rng, display, file
  sharing. Third-party drivers are pinned to known versions and kept signed by
  their publishers; our own drivers go through Microsoft attestation signing.
- **perp-service** (runs as SYSTEM): time sync, graceful shutdown and restart,
  guest tools self-update, shared-folder drive mounting, memory balloon
  coordination. It owns the agent port (only one process can open it) and
  relays for perp-agent. *Built: guest info, time sync, clean shutdown and
  restart, the relay.*
- **perp-agent** (runs in each user session): clipboard, resolution and DPI
  changes, window tracking for Intersect mode, Start-menu app list and icons,
  launching apps on request, file associations, drag and drop, notification
  forwarding, cursor shape. *Built: clipboard (text, HTML, RTF, images).*
- **Protocol**: length-prefixed frames over the agent channel, each a JSON
  header plus an optional binary payload (clipboard data, cursor pixels),
  with a handshake that negotiates features so host and guest tools versions
  can differ; unknown messages are skipped (`core/proto`).
- **Shared folders** ([ADR 0004](decisions/0004-shared-folders-over-smb.md)):
  - v1 (built): Samba's `smbd`, started by QEMU's user-mode network for each
    connection to `10.0.2.4:445` inside the VM, serves the folders. It runs as
    the Mac user with a per-start account and mandatory signing. `perp-agent`
    maps the folders as drives ("Mac Home") with the logon the engine sends.
    The engine also runs Samba's RPC server (`samba-dcerpcd` with the
    `rpcd_*` services, loopback only) for the run, so Explorer can list the
    shares at `\\10.0.2.4`. Both run in Seatbelt profiles of their own
    (ADR 0005): `smbd` with the shared folders, the RPC server without.
  - v2: virtio-fs in the native engine (a macOS FUSE-protocol server in Rust),
    using the upstream virtio-fs Windows driver with WinFsp. Much faster.
  - WinFsp is GPLv3 with an exception for open-source software, which a
    licence approved by the OSI covers.

## 8. Chip and macOS compatibility

Perpendiculars never keys features off a chip name. At start-up it probes the
hardware and Hypervisor.framework, then enables what is available:

- `sysctl` `hw.optional.arm.FEAT_*` flags for CPU features to expose to the guest.
- `hv_vm_config_get_max_ipa_size()` for the largest guest memory map.
- `hv_vm_config_get_el2_supported()` for nested virtualization.
- `hv_gic_*` availability for the in-kernel interrupt controller.
- Performance vs efficiency core counts for vCPU placement and defaults.

New chips work on day one as long as Apple keeps Hypervisor.framework
compatible, and get new features as soon as the probe sees them.

| Chip | Windows 11 ARM | Nested virtualization in Windows (WSL 2, Hyper-V, VBS / Memory integrity, Windows Sandbox) | Notes |
| --- | --- | --- | --- |
| M1 family | Yes | No (hardware lacks it) | Smallest guest address space; memory limit set by the probe |
| M2 family | Yes | No (hardware lacks it) | |
| M3 family | Yes | Yes, on macOS 15 or later | |
| M4 family | Yes | Yes, on macOS 15 or later | |
| M5 family | Yes | Yes, on macOS 15 or later | |
| M6 and later | Expected | Expected | Enabled automatically by the capability probe |

**Minimum macOS**: macOS 14 Sonoma for the QEMU engine. The native engine
targets macOS 15 Sequoia or later (in-kernel GIC, nested virtualization); on
macOS 14 the app keeps using the QEMU engine.

Two host details every engine must handle:
- Apple silicon uses **16 KB pages**; guest memory and MMIO mappings must be
  16 KB aligned on the host side, while Windows uses 4 KB pages internally.
- vCPU threads must run with the right QoS so macOS schedules them on
  performance cores when busy and efficiency cores when idle.

## 9. Security

- The engine process is the security boundary: sandboxed, least entitlements,
  no access to the user's files beyond the VM bundle and folders they shared.
  Planned in [ADR 0005](decisions/0005-protecting-the-mac.md) (Seatbelt
  profiles per process, no reach to the Mac's localhost, narrower shared
  folders by default); today everything runs with the user's full rights.
- AI agents control a VM through `perp-mcp`, off by default per VM, with
  scopes, an audit log and a visible Stop
  ([ADR 0006](decisions/0006-agent-control-over-mcp.md)).
- Native engine devices are written in Rust, fuzzed (virtio queues, MMIO,
  agent protocol) and reviewed.
- Shared folders are opt-in, scoped, and can be read-only. Clipboard and
  drag-and-drop sharing can be turned off per VM.
- TPM state and stored product keys are encrypted with keys in the macOS
  Keychain.
- Signed and notarized builds, signed updates (Sparkle with EdDSA keys), a
  published security policy and a private disclosure channel.

## 10. Distribution and updates

- Direct download (DMG) from the project website and GitHub Releases, plus a
  Homebrew cask. Not the Mac App Store at first: its sandbox rules make
  networking, USB and helper processes harder.
- Sparkle for app updates; guest tools update through the agent.
- Telemetry off by default; opt-in crash reports only.

## 11. Testing

- **Unit tests** for the app, engine API, agent protocol and devices run on
  GitHub-hosted macOS runners. Those runners are themselves VMs on Apple
  silicon without nested virtualization, so they cannot boot a guest.
- **Integration tests** run on a self-hosted **Mac test farm** (Mac minis /
  MacBooks covering M1, M2, M3, M4, M5, later M6), on the oldest and newest
  supported macOS. Each night: create a VM from the ISO unattended, boot,
  install guest tools, run guest-side checks (resolution change, clipboard,
  shares, network, audio, suspend/resume), shut down.
- **Performance benchmarks** tracked over time: boot time, Geekbench /
  CPU-bound suite, disk throughput (fio / DiskSpd), network (iperf3), idle CPU
  and energy impact.
- **Fuzzing** of device emulation and the agent protocol (cargo-fuzz),
  running continuously.

## 12. Licensing

- Perpendiculars' own code is licensed under **Apache-2.0**
  ([ADR 0002](decisions/0002-licence.md)). QEMU, WinFsp and the virtio-win
  drivers ship alongside it under their own licences.
- Third-party components and their licences are tracked in a
  `THIRD_PARTY_NOTICES` file; GPL source we ship (QEMU and patches) is
  published with each release.
- Name and branding are our own; we do not reuse other products' names,
  logos, icons or UI.
