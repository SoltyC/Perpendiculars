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

> Status: **Stage 1, with early Stage 2 pieces**. A first Mac app, the core,
> the QEMU engine, the `perpctl` command line and the Windows guest tools
> (shared clipboard, clean shutdown) are built; hardware testing is in
> progress: [spikes/stage0](spikes/stage0/CHECKLIST.md).

## Try it (developer preview)

You need an Apple silicon Mac with macOS 14 or later.

**In one step.** Once a release is published, this installs the app into
Applications (checking the download against the release's `SHA256SUMS`)
and opens it on **Install Windows**:

```bash
curl -fsSL https://github.com/SoltyC/Perpendiculars/releases/latest/download/install.sh | bash
```

**Install Windows** then does the rest with one button. It uses a Windows 11
ARM64 ISO and the virtio-win drivers ISO already in Downloads or on the
Desktop, or gets them: the drivers from the Fedora virtio-win project, and
Windows from Microsoft's own download page, shown inside the app, where you
choose the language and press Download. Perpendiculars never ships or
hosts Windows. Then it makes the VM, starts it and Windows installs by
itself in its window. **Other Options…** (or **File → New Windows VM…**)
lets you choose the ISOs, the edition, a product key and the VM's size
yourself. `perpctl isos` lists the ISOs it would use.

**The app.** Each green CI run (the repository's **Actions** tab) offers a
`perpendiculars-preview` download with `Perpendiculars.zip`: the app with
`perpctl`, the engine, the Windows guest tools, UEFI firmware, and QEMU,
swtpm and Samba inside, so nothing else needs installing. (Secure Boot is
off in Windows for now: our own firmware, which has it, does not yet
start under Hypervisor.framework, so on a Mac the VM uses QEMU's.) (The same download has the
command-line tools with all of these beside them.) It is not
notarized yet, so after unzipping, clear the download flag once:

```bash
xattr -dr com.apple.quarantine Perpendiculars.app
```

Then open it and press **Install Windows**, or choose **New Windows VM**,
pick the Windows 11 ARM64 ISO (and the virtio-win ISO for drivers) and
press **Start**. Windows opens in
its own window: click into it to type and use the mouse. Keys go by their
place on the keyboard, so Windows' own keyboard layout applies. Mac
shortcuts work as on a Mac: Command-C, V, X, Z, A, S, F, T, W and the like
reach Windows as Control-C and so on, Command on its own opens the Start
menu, and Option is Alt (Settings… can make Command the Windows key
instead; Command-Q always quits the app). To build the app yourself:
`apps/macos/build-app.sh` (needs Xcode and Rust).

Using `perpctl` without the app? `perpctl create … --qemu-window` (or
`perpctl set NAME --qemu-window`) shows the VM in QEMU's own window
instead.

**The command line.** `perpctl` does everything the app does. To build it
yourself you need [Rust](https://rustup.rs), and
[Homebrew](https://brew.sh) for QEMU, swtpm and Samba:
`brew install qemu swtpm samba`.

```bash
cargo build --release
```

```bash
./target/release/perpctl doctor
```

`doctor` checks that this Mac has everything a VM needs (QEMU, firmware,
swtpm, Samba, the guest tools, free space) and prints the command that fixes
anything missing. The app shows the same checks in **Perpendiculars →
Check Setup…**, with a banner while something is missing.

Download the Windows 11 ARM64 ISO from Microsoft ("Download Windows 11 for
Arm-based PCs") and, for network and other drivers, `virtio-win.iso` from the
Fedora virtio-win project (stable release). Then:

```bash
./target/release/perpctl create "Windows 11" --iso ~/Downloads/Win11_ARM64.iso --drivers ~/Downloads/virtio-win.iso --guest-tools ~/Downloads/perpendiculars-preview
```

```bash
./target/release/perpctl start "Windows 11"
```

`--guest-tools` is optional: it takes the folder holding `perp-service.exe`
and `perp-agent.exe`, the Windows half of Perpendiculars. They give a shared
clipboard (text, formatted text and images), clean shutdown and restart,
and keep the clock right after the Mac sleeps. CI builds them; see
[guest/windows/service](guest/windows/service/README.md) to get them. If
`perpctl` sits in the same folder (the CI preview download), they are found
without the option.

Windows installs without questions and logs in once by itself. Without the
guest tools, detach the installer discs afterwards (this also deletes the
setup disc, which holds your password in reversible form):

```bash
./target/release/perpctl stop "Windows 11" && ./target/release/perpctl finish-setup "Windows 11"
```

With the guest tools installed, the setup discs are removed by themselves
the first time you stop the VM after Windows is installed.

`perpctl --help` lists the other commands (`status`, `list`, `pause`,
`resume`, `restart`, `suspend`, `resize`, `screenshot`, `set`, `share`, `usb`, `snapshot`, `clone`,
`rename`, `logs`, `diagnose`, `delete`, ...). When something goes wrong, `perpctl logs "Windows 11"`
(or **Logs…** on the VM in the app) shows the engine, QEMU, TPM and firmware
logs, and `perpctl diagnose "Windows 11"` (**Save Diagnostics** in the app)
saves them with versions, settings and setup checks in one text file to
send with a problem report. It holds no disk contents or passwords; read it
before sending it.

Shared folders put Mac folders in Windows as drives ("Mac Home"). They need
Samba (in the app, or `brew install samba`) and the guest tools:

```bash
./target/release/perpctl share add "Windows 11" ~
```

With someone signed in to Windows, the Mac can start Windows apps and open
Mac files from a shared folder in Windows, with the app Windows uses for
them (**Apps…** in the app):

```bash
./target/release/perpctl apps "Windows 11"
./target/release/perpctl open "Windows 11" --app Notepad
./target/release/perpctl open "Windows 11" ~/Documents/report.docx
./target/release/perpctl windows "Windows 11"
./target/release/perpctl type "Windows 11" "Hello from the Mac"
```

A running VM can borrow the Mac's USB devices (**USB…** in the app). macOS
keeps those it has a driver for, such as disks, keyboards and mice:

```bash
./target/release/perpctl usb list "Windows 11"
./target/release/perpctl usb attach "Windows 11" 2e8a:000c
```

A VM created with `--fast-disk` (Allow Suspend in the app) can be suspended:
its memory goes to disk and the next start carries on where it left off:

```bash
./target/release/perpctl suspend "Windows 11"
```

Windows can follow the window's size once it is installed:
`perpctl set "Windows 11" --resizable-display` (Resize Windows with the
window, in its settings in the app). It uses virtio-gpu and the viogpudo
driver from the drivers ISO; Windows' startup screens are not shown with
it. `--fixed-display` goes back.

An installed VM on the default NVMe disk can move to the virtio disk:
`perpctl set "Windows 11" --fast-disk` (Allow Suspend in its settings).
Windows installs the virtio disk driver on its next start, and the disk
switches when Windows next shuts down. `--nvme` switches back.

Snapshots save a stopped VM's disk, UEFI settings and TPM; on APFS they are
instant and use space only for what changes afterwards:

```bash
./target/release/perpctl snapshot take "Windows 11" "Clean install"
```

```bash
./target/release/perpctl snapshot restore "Windows 11" "Clean install"
```

An AI agent can use a VM through `perp-mcp`, an MCP server, once you allow
it (nothing until then; **AI agents** in the VM's settings in the app):
`observe` (status and screenshots), `operate` (keyboard, pointer, apps) and
`lifecycle` (start, shut down, suspend). While an agent is connected the
app shows it, with **Stop**; your own typing or mouse pauses the agent's,
and every call goes in an audit log:

```bash
./target/release/perpctl agent "Windows 11" --allow observe,operate
claude mcp add windows -- "$PWD/target/release/perp-mcp" --vm "Windows 11"
./target/release/perpctl agent "Windows 11" --log
```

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

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). The app
and the preview also carry QEMU, swtpm, Samba and EDK2 under their own
licences: see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
