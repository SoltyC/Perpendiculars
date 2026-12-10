# Handoff — 10 December 2026

Perpendiculars is a free, Apache-2.0 alternative to Parallels: Windows 11
ARM64 on Apple silicon (M1–M6), seamless from macOS, needing only the user's
own Windows licence. The owner tests on an **M4 MacBook Air**. Nothing has
run on real Apple hardware yet. Everything so far is verified on Linux
(QEMU/TCG), in CI (macOS VM runner and Windows runner), or by compiling only.

- Branch: `claude/great-mccarthy-jum13s`. Commit and push only there, and
  open no PR unless asked.
- Commit trailers:
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_013tqswE9Qh5D5wxSDSqMGnk`.
  Put no model names in commits or code.
- Never ship or redistribute Windows images or product keys.

## Where things are

| Area | Path | Notes |
| --- | --- | --- |
| VM bundles, config, snapshots, clones | `core/vm` | `bundle.rs`, `config.rs`, `snapshot.rs`, `clone.rs` (APFS `clonefile`, Linux `FICLONE`, sparse copy) |
| Unattended install, setup disc | `core/unattend` | `autounattend.xml`; C: is the **last** partition |
| Guest protocol | `core/proto` | JSON header + binary payload frames; feature negotiation |
| Clipboard sync logic | `core/clipboard` | `ClipSync`, shared by Mac and Windows sides |
| QEMU engine | `engine/qemu` | `args.rs` (command line), `vm.rs`, `qmp.rs`, `tools.rs`, `smb.rs` (Samba for shared folders) |
| Engine API + engine process | `engine/api`, `engine/perp-engine` | NDJSON over a per-VM Unix socket; `agent.rs` = host side of guest channel; `pasteboard.rs` = macOS clipboard |
| CLI | `tools/perpctl` | `main.rs`, `doctor.rs`; `tests/e2e.rs` boots real UEFI + TPM under QEMU |
| Windows guest tools | `guest/windows/service` | `perp-service.exe` (SYSTEM service) + `perp-agent.exe` (per-user: clipboard, drive mapping) |
| Mac app (SwiftUI) | `apps/macos` | Drives `perpctl --json`; `build-app.sh` makes `Perpendiculars.app` |
| Docs | `README.md`, `docs/ARCHITECTURE.md`, `docs/ROADMAP.md`, `docs/decisions/0001–0004` | ADR 0001 (HVF + QEMU first) is still "Proposed"; ADR 0004 is SMB shared folders |
| Hardware test list | `spikes/stage0/CHECKLIST.md` | What the owner runs on the M4 |

## What is built

- **CLI:** `perpctl` handles create (unattended install, with an ISO check),
  start, stop, pause, resume, restart, reset, status and list (`--json` for
  both), set, finish-setup, screenshot, logs and delete. It also has
  `snapshot take|list|restore|rename|delete`, `clone`, `rename`,
  `share list|add|remove`, `info [--json]` and `doctor [--json]`.
- **Guest tools:**
  - Guest info and clean shutdown.
  - Time sync after the Mac sleeps.
  - Two-way clipboard: text, HTML, RTF and images.
  - Setup discs detached automatically after install.
  - C: extended into a grown disk at service start.
  - Shared folders mapped as drives ("Mac Home"), with retries while the
    network comes up.
- **Shared folders (ADR 0004):**
  - QEMU's user network starts Samba's `smbd` for each connection to
    `10.0.2.4:445` inside the VM (`guestfwd=…-cmd:`).
  - There's a new random Samba password each start, and signing is
    mandatory.
  - The engine sends the logon to `perp-agent`, which calls
    `WNetAddConnection2W`.
- **Snapshots:** the disk, `nvram.fd` and `tpm/` are kept together, only
  while the VM is stopped. Restore also brings back the disk size the
  snapshot had.
- **Clones:** a clone gets a new id, and so a new MAC address and SMBIOS
  UUID. It doesn't copy snapshots or port forwards.
- **Mac app:**
  - VM list and live screen preview.
  - Controls and the menu-bar menu.
  - New VM sheet, with a "Share my Home folder" toggle that is on by
    default.
  - Settings sheet: CPUs, memory, disk growth, window, port forwards and
    shared folders.
  - Snapshots section, Clone and Rename.
- **CI** (`.github/workflows/ci.yml`):
  - The Linux job runs fmt, clippy and the full tests, including the e2e
    QEMU boot and a real Samba test.
  - The macOS job builds, tests and runs the Swift tests, then builds the
    app.
  - The Windows job runs clippy and tests, and builds the ARM64 `.exe`
    files.
  - The preview job publishes `perpendiculars-preview` (CLI and guest
    tools) and `Perpendiculars.zip`.

Last pushed commit: `5ba4410` (shared folders). CI is green on all four jobs.

## Uncommitted when this was written

These were in the working tree and should be committed with this file:

- `tools/perpctl/src/doctor.rs` plus wiring in `main.rs`: `perpctl doctor
  [--json]` checks:
  - Apple silicon, the macOS version, HVF (`kern.hv_support`);
  - QEMU (8.2 or later), firmware and Secure Boot keys, swtpm;
  - the ISO tool, Samba, the guest tools and free space.

  It gives fixes and exits 1 if anything required is missing. Tested here
  and clean under clippy for Linux and macOS.
- `core/unattend/src/drivers.rs`: `which` made `pub` for doctor.
- `guest/windows/service/src/{agent.rs,shares.rs}`: drive mapping retries on
  transient network errors (`is_transient_error`, 24 tries, 5 s apart).
  Tested, and clean under Windows clippy.
- `apps/macos/…/LogsSheet.swift`, `Perpctl.logs()`, and a "Logs…" link in
  `VMDetail`. Not compiled yet: CI is the only Swift compiler.

## Next steps, in order

1. **Fix Samba discovery on macOS (a real bug, found in CI).** Homebrew
   installs the server as `/opt/homebrew/sbin/samba-dot-org-smbd`, not
   `smbd`. `SmbTools::discover()` in `engine/qemu/src/smb.rs` only looks for
   `smbd`, so shared folders never start on a Mac.
   - Add `samba-dot-org-smbd` to the candidates in `/opt/homebrew/sbin` and
     `/usr/local/sbin`.
   - Check that `pdbedit` is at `/opt/homebrew/bin/pdbedit`.
   - The CI step "Shared folders with Homebrew's Samba" reported success
     although the test printed `skipping`: `! grep -q …` doesn't trip
     `bash -e`. Replace it with `if grep -q skipping smb-test.log; then
     exit 1; fi`. Once it passes for real, consider removing
     `continue-on-error`.
2. Finish the app side of doctor:
   - Load `perpctl doctor --json` in `Library`.
   - Show a banner when any check is `missing`, plus a "Check Setup" sheet.
   - Ignore the `guest-tools` warning when the app bundles
     `Resources/GuestTools`.
   - `HostSummary.samba` already exists for the Settings note.
3. Commit, push and watch CI. The Swift code is only ever compiled there.
   Use the watcher loop on `gh api repos/SoltyC/Perpendiculars/actions/runs?head_sha=…`.
4. Update `README.md`/`CHECKLIST.md` for `perpctl doctor` (a good first step
   on the M4) and the app's Logs window.
5. Then, from the roadmap:
   - an IOSurface display in the app (QEMU's Cocoa window is used today);
   - bundling QEMU, EDK2 (our own Secure Boot keys), swtpm and Samba in the
     app;
   - display resizing (needs a Windows display driver);
   - USB passthrough;
   - suspend/resume. QEMU's NVMe device can't migrate, so this needs
     virtio-blk or another approach.
6. After the M4 tests, offer to mark ADR 0001 accepted.

## Not verified anywhere yet (needs the M4)

These are all in `spikes/stage0/CHECKLIST.md`:

- **Install:** HVF boot, the full unattended Windows 11 install, NetKVM
  drivers.
- **Guest tools on real Windows:**
  - service install and the agent at logon;
  - clipboard with real apps;
  - clean shutdown;
  - time sync after sleep;
  - C: extension;
  - SMB drive mapping (Windows 11 signing/NTLM against Samba, labels in
    Explorer).
- **macOS pasteboard:** works in CI only as an opt-in round-trip test.
- **App UI behaviour:** it has been compiled and unit-tested, but nobody has
  clicked through it.
- **macOS privacy prompts:** TCC prompts when `smbd` reads Desktop,
  Documents or Downloads.

## Environment notes for the next session

- Rust 1.100.1 locally, matching CI. Clippy 1.100 wants `as_chunks` rather
  than `chunks_exact` with a constant.
- Lint all three targets before pushing:
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `--target aarch64-pc-windows-msvc` for `perp-service perp-proto perp-clipboard`
  - `--target aarch64-apple-darwin` for `perp-engine perpctl`
- Windows binaries can't be linked here (cargo-xwin needs aka.ms, which the
  proxy blocks); CI builds them.
- There's no Swift toolchain here.
- The container had `samba` and `smbclient` installed with apt for the SMB
  test. A fresh container skips that test unless they're installed.
- `smbd` signals its whole process group when it exits. Anything that
  starts it directly must `setsid` first (libslirp does).
- Never run destructive git commands (`git checkout -- .`, `reset --hard`)
  on this tree.
