# Handoff — 12 December 2026 (sixth session, on the M4)

Perpendiculars is a free, Apache-2.0 alternative to Parallels: Windows 11
ARM64 on Apple silicon (M1–M6), seamless from macOS, needing only the user's
own Windows licence. The owner tests on an **M4 MacBook Air**. Nothing has
run on real Apple hardware yet. Everything so far is verified on Linux
(QEMU/TCG), in CI (macOS VM runner and Windows runner), or by compiling only.

- Branch: `claude/amazing-carson-umbij2`, fast-forwarded onto the fourth
  session's `claude/stoic-hypatia-wz3jk2` and continued (the chain:
  `claude/great-mccarthy-jum13s` ← `claude/focused-archimedes-scg4h8` ←
  `claude/amazing-carson-umbij2` ← `claude/stoic-hypatia-wz3jk2` ← the
  fifth session on `claude/amazing-carson-umbij2`). Use the branch your session names, but
  **first run `git fetch origin` and compare every `claude/*` branch**
  (`git rev-list --count A..B` both ways): the third and fourth sessions
  both started on a stale branch with an old handoff. Start from the
  newest. Open no PR unless asked.
- Commit trailers: the `Co-Authored-By` and `Claude-Session` lines your
  session gives, plus the owner as co-author on every commit (their
  request, from 10 December 2026), with their GitHub no-reply address:
  `Co-Authored-By: SoltyC <142778469+SoltyC@users.noreply.github.com>`.
  Put no model names in commits or code.
- Never ship or redistribute Windows images or licence keys. (Microsoft's
  public generic install keys, which activate nothing, are in the answer
  file when the user gives no key: the owner's decision, 10 December.)

## Start here

- **State:** Windows 11 ARM64 installs unattended and runs on the owner's
  M4 MacBook Air under Hypervisor.framework (10 and 11 December 2026): about
  27 minutes to install, under a minute to boot, near-native CPU, 3.1 GB/s
  disk, network and sound working. Full results:
  `spikes/stage0/results/m4-air-macos27.md` and the owner's "Perpendiculars
  M4 test report" doc. Six bugs found there are fixed (commits bbcff72,
  2445f77, 6940473, 090ce1e, a075b6a, b6d293e).
- **Until the blocker below is fixed, Macs use QEMU's firmware** (seventh
  session, for the 0.1.0 release): under Hypervisor.framework the engine
  picks QEMU's own EDK2 (bundled in the app's
  `Resources/qemu/share/qemu` since then) before ours, and every answer file sets Setup's `LabConfig
  BypassSecureBootCheck`, the setup that reached the desktop on the M4.
  Secure Boot is off in Windows. Once ours boots under HVF, delete
  `own_firmware_first`'s HVF case (`engine/qemu/src/tools.rs`);
  `PERP_OWN_FIRMWARE=1` tries ours meanwhile.
- **The blocker:** our own EDK2 202608 firmware hangs at "Start boot
  option" under HVF (it never gets a timer interrupt; QEMU's stock 202408
  build does), so Windows ran without Secure Boot, with Setup's check
  bypassed. To find the release that broke it: Actions > Firmware bisect
  builds every EDK2 release from 202408 to 202608 with our options; on the
  M4, `tools/firmware/bisect-hvf.sh <its firmware-bisect download>` boots
  each one and prints which hang (step by step:
  `spikes/stage0/FIRMWARE-BISECT.md`). **Result on the M4 (11 December):
  edk2-stable202411 boots, edk2-stable202502 and every later release
  hang.** The window (17 November 2024 to 21 February 2025) holds the GIC
  driver changes ("Use EOImode 0x0 on GICv3", "Map GIC MMIO regions
  before use", DEPEX/event-order changes in ArmGicDxe and CpuDxe, all
  January 2025); the list, and why the VHE timer-register change is
  unlikely, is in `spikes/stage0/results/m4-air-macos27.md` section 7.
  **Round 2 is ready** (third session): the Firmware bisect workflow now
  builds 19 commits between those releases, and on the M4
  `tools/firmware/bisect-hvf.sh --search <download>` binary-searches them
  (about five boots, 15 minutes); steps in
  `spikes/stage0/FIRMWARE-BISECT.md`. What reading the window ruled out:
  the VHE timer-register change (at EL1 it takes the old path), TimerDxe's
  64-bit ticks (arithmetic only) and the dynamic stack cookies (they check
  `ID_AA64ISAR0_EL1.RNDR`, which is 0 on the M4, and keep the static
  cookie).
- **The owner, on the M4:** firmware bisect round 2 (above), then a fresh install from the
  latest green CI preview to test the guest tools (they never started:
  fixed by a075b6a), then the rest of `spikes/stage0/CHECKLIST.md` (the
  app, snapshots, suspend, USB). When anything goes wrong, `perpctl
  diagnose "Windows 11"` (or **Save Diagnostics** in the app's Logs sheet)
  writes one file to send.
- **The next development session:** read this file, then
  `docs/ARCHITECTURE.md`; work from "Next steps" below. Run the checks in
  "Environment notes" before each push.

## Where things are

| Area | Path | Notes |
| --- | --- | --- |
| VM bundles, config, snapshots, clones | `core/vm` | `bundle.rs`, `config.rs`, `snapshot.rs`, `clone.rs` (APFS `clonefile`, Linux `FICLONE`, sparse copy) |
| Unattended install, setup disc | `core/unattend` | `autounattend.xml`; C: is the **last** partition |
| Guest protocol | `core/proto` | JSON header + binary payload frames; feature negotiation |
| Clipboard sync logic | `core/clipboard` | `ClipSync`, shared by Mac and Windows sides |
| QEMU engine | `engine/qemu` | `args.rs` (command line), `vm.rs`, `qmp.rs`, `tools.rs`, `smb.rs` (Samba for shared folders) |
| Engine API + engine process | `engine/api`, `engine/perp-engine` | NDJSON over a per-VM Unix socket; `agent.rs` = host side of guest channel; `pasteboard.rs` = macOS clipboard |
| CLI | `tools/perpctl` | `main.rs`, `doctor.rs`, `diagnose.rs`; `tests/e2e.rs` boots real UEFI + TPM under QEMU |
| Windows guest tools | `guest/windows/service` | `perp-service.exe` (SYSTEM service) + `perp-agent.exe` (per-user: clipboard, drive mapping) |
| Mac app (SwiftUI) | `apps/macos` | Drives `perpctl --json`; `build-app.sh` makes `Perpendiculars.app` (`--guest-tools`, `--firmware`) |
| Bundled QEMU, swtpm, Samba | `tools/bundle/bundle-macos-tools.py`, `build-qemu.sh`, `build-samba.sh`, `build-swtpm.sh`, `*.pin`, `patches/` | Our own builds of QEMU, Samba and swtpm/libtpms (pinned releases + our patches) and Homebrew's libraries made self-contained (`@rpath`, ad-hoc signed, QEMU keeps the hypervisor entitlement) |
| UEFI firmware | `tools/firmware/build-edk2.sh`, `bisect-hvf.sh`, `.github/workflows/firmware-bisect.yml` | EDK2 `edk2-stable202608` ArmVirtQemu with Secure Boot + TPM 2.0; Microsoft keys enrolled with `virt-fw-vars` |
| Docs | `README.md`, `docs/ARCHITECTURE.md`, `docs/ROADMAP.md`, `docs/decisions/0001–0004` | ADR 0001 (HVF + QEMU first) is still "Proposed"; ADR 0004 is SMB shared folders |
| Hardware test list | `spikes/stage0/CHECKLIST.md` | What the owner runs on the M4 |

## What is built

- **CLI:** `perpctl` handles create (unattended install, with an ISO check),
  start, stop, suspend, pause, resume, restart, reset, status and list
  (`--json` for both), set, finish-setup, resize, screenshot, logs,
  diagnose and delete. It also has `snapshot take|list|restore|rename|delete`,
  `clone`, `rename`, `share list|add|remove`, `usb list|attach|detach`,
  `apps`, `open`, `update-tools`, `info [--json]` and `doctor [--json]`.
- **Firmware with Secure Boot:** QEMU's own aarch64 firmware (Homebrew's)
  has no Secure Boot. We build EDK2 ourselves (CI job "UEFI firmware",
  cached on the script's hash) and enroll Microsoft's OEM PK, both KEKs and
  all Microsoft db certs. `QemuTools::discover` prefers it in
  `Contents/Resources/firmware` or `<perpctl dir>/firmware`.
  `engine/qemu/tests/secure_boot.rs` boots the engine's real command line
  with an unsigned bootloader: it runs with empty vars and is refused
  ("Access Denied") with the Microsoft vars. EDK2 is pinned to 202608
  because 202611 doesn't map the TPM in PEI (faults in `Tcg2ConfigPei`);
  worth reporting upstream.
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
  - Logs window, and Check Setup (runs `perpctl doctor --json`): a banner
    under the VM list while something required is missing, a sheet with
    every check and one `brew install …` to copy, and a fresh check when
    the app comes back to the front.
- **CI** (`.github/workflows/ci.yml`):
  - The Linux job runs fmt, clippy and the full tests, including the e2e
    QEMU boot and a real Samba test.
  - The macOS job builds, tests and runs the Swift tests, then builds the
    app. It also runs the real SMB test against Homebrew's Samba (now
    required to pass).
  - The firmware job builds EDK2 and runs the Secure Boot test.
  - The Windows job runs clippy and tests, and builds the ARM64 `.exe`
    files.
  - The preview job publishes `perpendiculars-preview` (CLI, guest tools,
    `firmware/`) and `Perpendiculars.zip` (with all of them inside).

## Done in the second session

1. Samba on macOS: `SmbTools::discover` finds Homebrew's
   `samba-dot-org-smbd` (and `pdbedit` in `<prefix>/bin`). CI proved it: the
   real SMB3-with-signing test passes on the macOS runner.
2. App side of doctor (see above); `perpctl` inside the app finds the
   bundled guest tools in `Contents/Resources/GuestTools`.
3. README/CHECKLIST: `perpctl doctor` first, Check Setup, Logs, Secure Boot.
4. Our own Secure Boot firmware (see above).
5. QEMU, swtpm and Samba bundled in the app and the CLI preview (in
   `Contents/Resources/qemu` / `qemu/` beside perpctl): 4 programs and
   about 120 libraries, 130 MiB. CI job "macOS (bundled QEMU, swtpm,
   Samba)" bundles them, uninstalls Homebrew's, checks with
   `DYLD_PRINT_LIBRARIES` that nothing loads from Homebrew, then boots
   (TCG) with the TPM and our firmware and serves SMB with the bundled
   smbd. The preview's codesign uses `--preserve-metadata=entitlements`
   and CI checks QEMU still has `com.apple.security.hypervisor`.
   `SOURCES.txt` lists every package, version, licence and source URL
   (QEMU and Samba are GPL). QEMU is now our own build (item 17).
6. Fixed a race in `perp-service`: it now joins the relay before its first
   Hello, so an agent that connects at that moment still announces the
   clipboard (found as a flaky Linux test).

7. The VM's screen in the app (no QEMU patch):
   - QEMU always gets `-vnc unix:<runtime>/display.sock`. The engine's
     display thread (`engine/perp-engine/src/display.rs`) connects with
     its own RFB client (`engine/qemu/src/vnc.rs`: raw, copy-rect,
     desktop-size, QEMU extended key events) and writes
     `<runtime>/screen.fb` (`engine/api/src/framebuffer.rs`: 64-byte
     header with a seqlock sequence, BGRX pixels, room for 8K).
   - Engine API `input` request: keys by Mac key code
     (`engine/api/src/keys.rs` maps them to XT scan codes by position, Cmd
     to the Windows key, Option to Alt), absolute pointer, wheel.
     `perpctl status/list --json` show `screen` and `engine_socket`.
   - App: `ScreenView.swift` (a layer drawn from the file at 60 Hz, mouse,
     keys, Command shortcuts except Cmd-Q go to Windows, keys released on
     losing focus), a Screen window per VM (opens on Start, or "Show
     Screen"), and the live preview in the detail view. PerpKit has
     `Framebuffer` (with a small C target for acquire loads) and
     `EngineConnection`.
   - Tests: `engine/qemu/tests/display.rs` boots the firmware, checks
     frames arrive and types `echo perpscreen` into our firmware's UEFI
     shell through VNC (it shows up on the serial console); the perpctl
     e2e checks `screen` in the JSON, the file, input, and that the file
     goes when the VM stops. Swift tests read a framebuffer and check the
     input JSON.
   - CI pictures: the firmware job uploads `screen-through-vnc` (frames
     from the framebuffer file, PERP_TEST_SCREENSHOTS), and the preview job
     starts an emulated VM, opens the app and uploads `app-screenshots`.
     The first run showed the app's VM window drawing the firmware's screen.
     To download artifacts from a cloud session, its environment must allow
     GitHub's artifact storage host (the personal "perpendiculars"
     environment allows `productionresultssa11.blob.core.windows.net`).

8. Keyboard: `KeyTranslator` (PerpKit, unit-tested) holds Command back.
   With Mac shortcuts on (the default; app Settings, Command-comma),
   Command with C, V, X, Z, A, S, F, T, W, N, O, P, R, L, B, I, U, K
   reaches Windows as Control with that key; Command-arrows are Home, End,
   Control-Home and Control-End; Command alone is a Windows key press
   (Start); Command with anything else is the Windows key.
9. Window modes (`display.mode` in the bundle): `window` (default: the
   app's window, QEMU gets `-display none`), `qemu-window` (QEMU's Cocoa
   window, for perpctl without the app) and `headless` (no window opens by
   itself). `perpctl create --qemu-window|--headless`, `perpctl set
   --window|--qemu-window|--headless`; the app's Settings sheet has a
   picker. The app opens the screen window on Start, from the menu-bar
   menu (Show Screen) and for running VMs when it opens.
10. Licences: `THIRD_PARTY_NOTICES.md`; the bundle script copies each
    Homebrew package's licence files into `qemu/licenses/`; the firmware
    build writes `EDK2-THIRD-PARTY.txt` (OpenSSL, Mbed TLS, Brotli, ...);
    `tools/licenses/rust-crates.py` lists the Rust crates and fails CI on
    an unexpected licence, and with `--texts` gathers their licence texts
    (`RUST-CRATE-LICENSES.txt` in the app and the preview); the macos-tools job publishes the source
    archives of every bundled package as `perpendiculars-sources` (GPL).

11. Releases (docs/RELEASING.md): `tools/release/sign-macos.sh` (ad hoc,
    or Developer ID with the hardened runtime when the secrets exist) and
    `tools/release/make-dmg.sh` (disk image; signed, notarized and stapled
    with the secrets). Every CI run makes `Perpendiculars-<version>.dmg`;
    a `v*` tag makes a draft GitHub release with it, the preview, the
    third-party sources and SHA256SUMS.
12. Share lists: the engine starts Samba's RPC server itself
    (`samba-dcerpcd` with `rpcd_classic`, `rpcd_epmapper`, `rpcd_lsad`,
    `rpcd_winreg`; `rpc start on demand helpers = no`) for each run with
    shared folders, so Explorer can list `\\10.0.2.4`. Its TCP listeners
    are on 127.0.0.1 only (`interfaces`/`bind interfaces only`); binding
    every interface also hung where IPv6 is unavailable. The bundle carries
    the programs in `qemu/bin/`; the smb test lists the shares with
    `smbclient -L` (CI fails if it can't). If it fails to start, the log
    says so and named shares still work. Once on CI the first `smbclient -L`
    succeeded with an empty list (the same Samba passed in the other job),
    so the test retries the listing for 5 s and prints both logs if the
    shares never show.
13. USB passthrough: `perpctl usb list|attach|detach` and the app's USB…
    sheet (running VMs). The engine lists devices with QEMU's `info
    usbhost` (libusb) and attaches them with `device_add usb-host` on
    `xhci.0` (by IDs, so a replugged device comes back; by bus and address
    when two are alike), `device_del` to detach. Nothing is saved: devices
    go back to the Mac when the VM stops. macOS keeps devices it has a
    driver for (QEMU cannot detach them without Apple's restricted
    entitlement). The e2e test attaches a device that isn't plugged in
    (QEMU waits for it) and detaches it.
14. Suspend/resume: `perpctl suspend`, Suspend/Resume in the app,
    `perpctl create --fast-disk` (Allow Suspend in New VM; virtio disk,
    viostor from the drivers ISO, which `create` checks). QEMU migration to
    `file:` writes `saved-state.bin` in the bundle (through a link in the
    runtime folder: `file:` paths can't hold commas); start loads it with
    `-incoming defer` and deletes it. NVMe can't be saved, so NVMe VMs
    refuse clearly. While suspended: `set`, snapshots, clone and
    finish-setup are refused (core `BundleError::Suspended`); `stop
    --force` discards the state. Guest tools: an unsolicited Hello from
    the engine is answered with a Hello (a resumed engine says Hello
    first); the engine greets for 2 minutes and then syncs the clock.
    Tests: `perp-qemu --test suspend` (types into the UEFI shell before and
    after, checks the shell carried on), e2e `suspends_and_resumes`.
    Found on the way: swtpm's options broke on paths with commas; its state
    and log now go through a link and fd 3.
15. NVMe → virtio for installed VMs: `perpctl set --fast-disk` (Allow
    Suspend in the app's settings) sets `disk.switch_to_virtio`. Each start
    then adds an empty 64 MiB virtio disk (`null-co`, no file, last on the
    command line so nothing else moves PCI slot) so Windows installs
    viostor for it. The guest tools report boot-start drivers
    (`GuestInfo.boot_drivers`, `SYSTEM\CurrentControlSet\Services\viostor`
    `Start` = 0; older engines and tools ignore the field). Once viostor is
    reported and Windows shuts itself down (a `SHUTDOWN` event with
    `guest: true`), the engine sets the interface to virtio
    (`VmBundle::finish_virtio_switch`). Hibernation is off from setup, so
    the shutdown is a full one. `set --nvme` goes back. Snapshots store
    `disk_interface`; restoring a pre-switch one boots NVMe and restarts
    the move. `perpctl status` and the app show where it is up to. Tests:
    args (extra disk last, gone after the switch), snapshot, proto (old
    GuestInfo), guest tools ↔ engine, e2e (`set` refusals, the start's QEMU
    command line, no switch without the driver, `--nvme`). Not tested with
    Windows: that it boots from virtio afterwards (M4 checklist).
16. Display resizing (opt-in): `perpctl set --resizable-display` (Resize
    Windows with the window, in the app's settings; refused before Windows
    is installed) swaps ramfb for `virtio-gpu-pci` (last on the command
    line). The app sends its view's size (points, debounced 0.4 s) as Engine
    API `set_display_size`; `perpctl resize NAME WxH` does the same. The
    engine (`display.rs`) clamps and rounds it, sends VNC `SetDesktopSize`
    (our client now speaks ExtendedDesktopSize; QEMU answers 4 "forwarded"
    for virtio-gpu, 3 for ramfb, and the engine logs which) and sends
    `SetDisplay` to the guest tools when they offer the display feature
    (again after they reconnect). The per-user agent applies it on the
    virtio GPU's display (`display.rs` in the guest tools: latest request
    wins, waits up to 5 s for viogpudo's mode, otherwise the biggest mode
    inside) and reports `DisplayChanged`, shown in `perpctl status`. Found
    while checking: virtio-win's own resize helper only looks at the first
    display (Basic Display on Windows 11), which is why the agent finds
    the GPU by PCI id. Tests: args, VNC (fake server), the engine's size
    rules, the guest's mode choice and worker, service ↔ agent relay, e2e
    against real QEMU (forwarded), suspend test now on virtio-gpu. Not
    tested with Windows (M4 checklist).
17. Our own QEMU: `tools/bundle/build-qemu.sh` builds the release pinned
    in `tools/bundle/qemu.pin` (11.1.3, checked by SHA-256; the archive's
    size matched the one Homebrew fetched and verified) with the patches
    in `tools/bundle/patches/qemu/` (none yet; that's where the IOSurface
    display patch will go), configured `--without-default-features` plus
    only what the engine uses (aarch64, HVF, TCG, VNC, Cocoa, Core Audio,
    slirp, libusb, TPM; no qemu-img). CI's bundled-tools job builds it
    (cached on the pin, script, patches and the Homebrew library
    versions), bundles it with `bundle-macos-tools.py --qemu PREFIX`,
    publishes the archive and the patches with the other sources, and
    runs the TPM/Secure Boot, display, suspend and SMB tests on it. The
    build was not run in the development container (its safety check
    refuses running downloaded source). On CI it builds in under 3 minutes
    (then cached), the bundle shrank from 128 to 118 libraries (129 MiB),
    and every test on the bundled tools passed with it (58607e9).
18. Windows' pointer as the Mac pointer (resizable display). Reading
    QEMU's source showed that with virtio-gpu the guest's pointer never
    reaches the screen picture: QEMU's VNC server sends it only to clients
    that ask for the alpha-cursor encoding (-314), and the app hides the
    Mac pointer over the screen, so with item 16 on there would have been
    no pointer at all once viogpudo loads. Now the engine's VNC client asks
    for it, `FramebufferWriter::set_cursor` keeps it after the pixels in
    the framebuffer file (serial at offset 60, which was reserved: 0 means
    Windows draws its own; older readers see nothing new), and the app
    (`Framebuffer.cursor()`, premultiplied; `ScreenView`) makes it the Mac
    pointer at the screen's scale. With ramfb nothing changes. Tests: file
    layout (Rust and Swift), VNC (fake server), the display/suspend/e2e
    tests against real QEMU. Not tested with Windows: whether viogpudo's
    pointer alpha is straight (assumed) or premultiplied, and what shows
    while Windows hides its pointer (QEMU doesn't tell VNC clients).
19. Our own Samba, the same way: `tools/bundle/build-samba.sh` builds the
    release in `samba.pin` (4.25.2; signature checked with Samba's key
    before pinning) as a plain file server (no AD DC, LDAP, winbind,
    printing or Python; MIT Kerberos from Homebrew as in Homebrew's own
    formula; every module built in, so nothing is looked up under the
    build's paths after bundling), with `patches/samba/`. CI builds it
    (cached), bundles it with `--samba PREFIX` and runs the SMB test with
    share listing on it. Its configure needs the Perl module Parse::Yapp,
    pinned in `samba.pin` too (CPAN, by the SHA-256 in CPAN's CHECKSUMS).
    On CI it builds in under 5 minutes (then cached). waf's install left
    one program (`rpcd_winreg`) linked to a library in the build folder,
    which the first CI run hid (the folder was still there) and the first
    run from the cache exposed; the script now relinks such references to
    the installed library and fails if any remain, and the bundle script
    refuses libraries from outside Homebrew and our own builds (fed5b07).
    In fact waf left about 40 programs pointing into the build folder,
    the four `rpcd_*` services among them; all are relinked, and CI (green
    on a525983) checks that each bundled `rpcd_*` service starts and
    loads nothing from Homebrew. The share-listing test failed once (on
    b90dd7c, same Samba): `smbclient -L` hung for about 40 s and got no
    shares, then passed on the next run in 1.6 s. It is intermittent; if
    it recurs, the "Crash reports" step prints macOS crash reports and
    what each service says. Collecting Homebrew source archives falls back
    to GNU's mirrors when gmplib.org times out (it did once, for 13 min).
20. Our own swtpm and libtpms: `tools/bundle/build-swtpm.sh` fetches both
    with git at the release tags in `swtpm.pin` (0.10.2 each) and refuses
    to build unless each tag is the pinned commit; only the `swtpm`
    program (no gnutls/swtpm_cert, CUSE or tests); source archives made
    with `git archive` into the prefix for publishing. GitHub archive
    downloads aren't served in the development container (only git reads
    of public repositories), hence git. On CI it builds in about 75
    seconds. With all three of our own builds (ab404ad) the bundle is 9
    programs and 123 libraries, 107 MiB (was 129), nothing loads from
    Homebrew, and the TPM/Secure Boot boot and the SMB test with share
    listing pass on it. Only the libraries now come from Homebrew.
21. `perpctl diagnose NAME` (and **Save Diagnostics** in the app's Logs
    sheet) writes one text file, by default on the Desktop: versions
    (perpctl, macOS, each tool's `--version`, the bundle's SOURCES.txt),
    `info`, the setup checks, the VM summary, config.json, every file in
    the bundle with its size (names only: never the disk, the TPM state
    or the setup disc, which holds the Windows password), and the last
    400 lines of each log, Samba's included while the VM runs. The Mac
    user's home folder is written as `~`. When a test on the M4 goes
    wrong, this one file is what to send.

## Done in the third session (a review of everything)

The owner asked for everything to be checked. Every lint and test was run
on Linux with the macOS and Windows targets linted too, with our own EDK2
build so the Secure Boot, display and suspend tests ran in full rather than
skipping (they skip without `PERP_TEST_FIRMWARE_DIR`). All passed. Then a
review, which found and fixed these (each with a test that fails without
the fix, where one can run here):

1. **Resizing never reached Windows** (c27ae3b). The engine's Hello never
   offered `display`, and only features both sides offer are used, so the
   engine never sent `SetDisplay` and the service would not have passed it
   on. Each side's tests used a peer offering every feature. New test
   `display_requests_reach_the_agent` runs the real engine link, guest
   service and relay with a fake per-user agent. This may also explain
   the M4's "Windows didn't follow the window" beyond the missing tools.
2. **perp-agent crashed on a drive mapped to a non-ASCII server name**
   (e5d9ea7): `share_of` sliced bytes inside a character.
3. **perp-agent could wedge its pipe** (e5d9ea7): a failed Hello left the
   service's single pipe instance held, so it never reconnected.
4. **Growing C: could delete Recovery for nothing** (e5d9ea7) when
   another partition followed it; now only when Recovery is last. The
   script goes to PowerShell with `-EncodedCommand`.
5. **Shared folders with `%` in the name failed** (c4c936b): Samba expands
   `%D` and friends in `path`, so "Q3 100%D plan" gave
   NT_STATUS_BAD_NETWORK_NAME (reproduced with the real smbd test). The
   per-run Samba folder now holds a symlink per share; the test checks the
   engine's cleanup of that folder leaves the Mac's folders alone.
6. **Framebuffer** (627bde3): a release fence in the writer; the app's
   reader retries a header read mid-resize instead of returning "no
   picture" (and no pointer) for that frame.
7. **Low disk** (7a16ed0, M4 finding 7): the engine checks free space every
   10 s and pauses a running VM below 2 GiB, once per shortage (again
   after more than 3 GiB are free), with a notice in `perpctl status`,
   `list --json` and the app.

Reviewed in full: the Windows guest tools (all of `guest/windows/service`),
the engine process and its guest link, the Samba setup, the framebuffer
file (both sides), the app's screen view and refresh, every recursive
delete in the code. Read more lightly: `engine/qemu` (args, vm, qmp, vnc,
usb), `core/vm` snapshots and clones, `core/unattend`, `perpctl`'s other
commands and the rest of the Swift views. Worth a closer look next time:
snapshot restore's file swaps under failure, and the VNC client's parsing.

Also noticed, not changed:
- `suspend_now` holds the engine's state lock while QEMU saves (seconds
  for a few GiB), so `perpctl status` and the app's refresh wait that long.
- The app copies each changed frame into a new `CGImage` (16 MB at
  2560×1600); fine on an M4, measure before the zero-copy work.
- The agent pipe lets any interactive user connect, and the shared-folder
  logon goes to whichever agent is connected. Fine for one-user VMs.

## Done in the fourth session

Items 1 and 2 of the third session's "worth a closer look" list, plus
what turned up on the way. Each has a test that fails without the fix.

1. **Suspend no longer freezes the engine** (dbeda34). `QemuVm` has
   `begin_save`/`poll_save`; the engine's main loop starts the save and
   checks it once per pass, so `status` (and the app) answer throughout.
   While saving, requests that would change the VM (resume, reset, keys,
   input, USB) get a `busy` error; QEMU's STOP event no longer flips the
   state to Paused mid-save; SIGTERM lets a save finish; a save QEMU never
   finished leaves no partial file.
2. **Suspend was throttled to 128 MiB/s** (dbeda34). A save to a file is a
   QEMU migration, and migrations default to `max-bandwidth` 128 MiB/s.
   Measured with 1 GiB of random guest RAM: 7.9 s capped, 0.4 s uncapped.
   An 8 GB Windows VM would have taken over a minute to suspend on the M4.
   `begin_save` lifts the cap (libvirt does the same for its saves).
3. **Snapshot restore is all-or-nothing** (99db1b7). A failure part-way
   (e.g. config.json on a full disk) used to leave the snapshot's disk with
   the current TPM and the old config: a BitLocker prompt, or NVMe booted
   as virtio. Now: stage copies + new config + `.restore-journal`; keep the
   current disk/NVRAM as hard links; swap; rename the new config over
   config.json (the commit point). Errors roll back, never deleting an
   original that couldn't be put back. A restore cut short by a crash is
   undone (or tidied, if committed) by `VmBundle::try_lock`, so before any
   VM start or change.
4. **VNC client allocated sizes from the wire** (2dc5a36): a 65535 × 65535
   raw rectangle or pointer tried a 16 GiB allocation and aborted the
   engine. Raw rectangles are read in bands of at most 4 MiB; pointers
   above `MAX_CURSOR` are skipped. A deterministic damaged-stream test
   (1500 cases) runs in CI. The rest of the parser checked out: skips
   stream, strings are capped, the framebuffer writer clips everything.

Then the polish items (the owner: "finish with the polish"):

5. **Retina** (c10c929). With virtio-gpu and the guest tools, the app asks
   Windows for the window's size in pixels and a matching scale (a 1512 ×
   944 point window on a 2× display: 3024 × 1888 at 200%), so text is
   sharp instead of blown up. `SetDisplaySize` and the agent's
   `SetDisplay` carry `scale_percent`; the guest service sets the DPI
   scale with the undocumented `DisplayConfigSetDeviceInfo` (types -3/-4,
   relative to Windows' recommended step), and reports what it got.
   `perpctl resize NAME 3024x1888 --scale 200`; `perpctl status` shows
   "Windows at W×H, S%". The app's Settings > Display has **Full Retina
   resolution** (on by default; off sends point sizes at 100%, as
   before). Unit-tested on both sides; not run on real Windows.
6. **Mac keyboard layouts** (6dc2b5f). A new VM's Windows gets the Mac's
   current layout (`com.apple.HIToolbox` input source, 34 layouts mapped
   in `core/unattend/src/keyboard.rs`, e.g. British → `0809:00000809`,
   Swiss German → `0807:00000807`) unless `--keyboard` is given or the
   language uses an input method (ja, zh, ko). On ISO keyboards the app
   swaps the `§` and `` ` `` key codes so each key types what its place
   says in Windows (`KeyTranslator.isoKeyboard`).
7. **Microphone** (3a36554). QEMU's Core Audio driver only played
   sound. `tools/bundle/patches/qemu/0001-coreaudio-input.patch` adds
   recording from the Mac's default input: the device stays in its own
   format (32-bit float at its rate; up to two channels), an IOProc fills
   the voice's ring, the default input can change while running, and it
   records only while Windows does (so the orange dot shows only then).
   It never changes the device's buffer frame size, which the playback
   voice relies on when a headset is both. Our build names its patches in
   `qemu --version` ("(perpendiculars: coreaudio-input)"); the engine
   reads that and gives Windows `hda-duplex` only with it (Homebrew's QEMU
   keeps `hda-output`; `PERP_AUDIO_INPUT=0|1` overrides). `perpctl
   doctor` has a Microphone line on the Mac. Info.plist has
   `NSMicrophoneUsageDescription`; QEMU and (for Developer ID signing)
   the app get `com.apple.security.device.audio-input`. CI checks the
   built QEMU's version names the patch. Verified here: the patch applies
   to 11.1.3, and its new code, built against stub Core Audio/QEMU
   headers, passed a test of mono, 4-channel, non-interleaved, overflow,
   device switch, refused format and no-device cases under ASan/UBSan.
   CI run 48663344328 built it with the real SDK; not yet heard on a Mac. Also checked: a saved state from `hda-output` restores
   into `hda-duplex` (same vmstate), so VMs suspended by older builds
   resume; Windows sees the microphone after its next restart.

Then, with the owner unable to test for a while ("build as much as you
can without the M4"):

8. **Generic install key** (98c2445). The owner chose Microsoft's generic
   install key for the edition when the user gives none
   (`Edition::generic_install_key`, all eight editions; checked against
   published lists), so build 26300's Setup no longer stops at the key
   page. Windows stays unactivated; perpctl and the app say so.
9. **Memory balloon** (`engine/perp-engine/src/memory.rs`). The engine
   reads the Mac's memory pressure (`kern.memorystatus_vm_pressure_level`)
   every 5 s; under a warning it asks Windows' balloon driver to keep a
   quarter less (every 30 s at most), under critical pressure it goes
   straight to the floor (half the VM's memory, at least 3 GiB), and after
   a calm minute it gives memory back a step at a time. QEMU's
   BALLOON_CHANGE events give what Windows has; status has
   `memory_returned`, shown by `perpctl status` and the app's VM page.
   `PERP_BALLOON=0` turns it off; `PERP_MEMORY_PRESSURE` simulates the
   Mac's reading (the e2e test runs with `critical` and checks the target
   reaches QEMU). Without Windows' balloon driver (virtio-win Balloon,
   installed at setup) nothing is given back. Not run against real
   Windows: CHECKLIST row "Memory given back under pressure".
10. **Quitting the app puts VMs away** (`QuitHandler.swift`). With
    Windows running, Command-Q asks: Suspend (VMs that cannot shut down),
    Shut Down, Keep Running or Cancel, with "Do this every time"; Settings
    > General has the same choice. It runs `perpctl suspend`/`stop` for
    all VMs at once behind a small progress panel, and offers "Quit
    Anyway" if one fails. Before this, quitting left VMs running with no
    word. Compiled by CI only.
11. **Install progress.** The engine counts Windows' own restarts (QEMU
    RESET events with `guest: true`) once the installer has started (the
    prompt or disc seen, or the prompt window over: firmware resets before
    don't count), and the status has `install {phase, restarts,
    elapsed_secs}`: starting, copying, setting_up (restarts 1–2),
    first_sign_in (3+, the M4 install restarted three times in about 25
    min). `perpctl status` and the app's VM page ("Step N of 4", minutes so
    far) show it; the log says each restart and the total at the end. The
    phase names are a guess from one M4 install: check the counts on the
    next one (CHECKLIST row "Install progress").
12. **Guest tools update themselves from the Mac.** `perpctl update-tools
    NAME [--from DIR]` (and an **Update** button on the app's VM page when
    `list --json` says `guest_tools_update`) sends `perp-service.exe` and
    `perp-agent.exe` over the agent channel (new feature `tools-update`:
    `ToolsFile` frames with the file as payload and its SHA-256, then
    `ToolsInstall`; the guest answers `ToolsInstalled`). The service checks
    the names and hashes, writes `<name>.new`, renames the running file to
    `<name>.old` (Windows allows renaming a running program) and moves the
    new one in, rolling back on any error (`guest/windows/service/src/
    update.rs`, tested on Linux and in the Windows CI job). It then starts
    `perp-service.exe restart-service`, which waits 2 s and has the service
    manager restart PerpService; the agent notices its own file changed
    (checked every 5 s) and starts the new copy with `--relaunched`, which
    waits for the logon's mutex. `.old` files go at the next service start.
    Guest info carries `tools_digest` (SHA-256 over both files' hashes,
    `perp_proto::tools_digest`), so perpctl compares it with its own copy.
    Tools installed before this have no `tools-update`: reinstall them once
    from the setup disc (perpctl says so). The app runs the update by
    itself, once per VM per app run, when it sees `guest_tools_update`
    (Settings > General, on by default). An engine test sends 6 MB
    through the real guest session into a folder. Not run on Windows:
    CHECKLIST row "Guest tools update".
13. **Stuck installs are noticed** (`engine/perp-engine/src/install.rs`).
    Once the installer has started, the engine takes the screen's pixels
    every minute (QMP screendump to PPM, `QemuVm::screen_pixels`) and
    hashes them. Setup always has something moving, so a screen unchanged
    for 20 minutes of running time sets `install.stuck = screen_still`
    (likely an error dialog); over 90 minutes sets `too_long`. A Windows
    restart or a changed screen clears `screen_still`. `perpctl status`
    prints a "stuck?" line with what to do, the app's Setup row an orange
    warning, the log "setup: …". The firmware's screens don't count, nor
    time paused. The setup script turns the display timeout off before
    installing the tools, so a blank screen should not trip it; check on
    the M4 (CHECKLIST row "Stuck install").
14. **Power profiles** (`engine/perp-engine/src/power.rs`; `power` in
    config.json, written only when not `balanced`). `perpctl set NAME
    --power balanced|battery|performance`, and Settings > Battery and sleep
    in the app. `battery`: every 30 s the engine reads `pmset -g ps`; on
    battery power it puts QEMU in macOS's background band
    (`setpriority(PRIO_DARWIN_PROCESS, pid, PRIO_DARWIN_BG)`: efficiency
    cores, throttled disk), and takes it out again on the adapter; status
    has `power_saving`. `performance`: the engine starts `caffeinate -i -w
    <engine pid>` so the Mac does not idle-sleep while the VM runs.
    `PERP_POWER_SOURCE=battery|ac` stands in for pmset (the e2e test runs
    on "battery"). Whether HVF's vCPU threads really move to the E-cores in
    the background band is the thing to check on the M4 (CHECKLIST row
    "Power profiles").

Not done: the firmware bisect round 2 result. The owner ran it on the M4
(11 December) but the output wasn't in the repository or any doc this
session could reach; ask for it.

## Done in the fifth session (a check of the fourth's work, then apps)

The fourth session's 17 commits, checked from a fresh container: fmt and
clippy clean on all three targets, every workspace test passing (with
`PERP_TEST_FIRMWARE_DIR` set to an **absolute** path: the tests run from
their crate's folder, so a relative one fails the display test), CI green
on 218b131 (all six jobs, the macOS app build included). Read closely:
the guest tools' self-update (`update.rs`, the service restart, the
agent's relaunch), snapshot restore's journal (every crash point ends
with the old VM or the restored one), power profiles, the install
tracker, the engine side of the update (the lock is dropped while files
go). The round 2 bisect output is still not recorded anywhere (not in the
owner's M4 test report doc either): ask the owner.

1. **"Too long" counted paused time** (install.rs). The stuck-install
   check said `too_long` after 90 minutes since the install started, paused
   or suspended time included (a low-disk pause during setup would trip
   it); only the still-screen check left paused time out. Now it counts
   the time the VM ran, between the minute checks. `elapsed_secs` (the
   minutes shown) is still the wall clock. Test
   `time_paused_is_not_too_long` fails without the fix.
2. **Does macOS get the balloon's memory back? Unknown, and likely not.**
   QEMU 11.1.3 frees ballooned and reported pages in
   `ram_block_discard_range` (`system/physmem.c`) with
   `madvise(MADV_DONTNEED)` on every platform. On macOS that only
   deactivates the pages: they stay in QEMU's footprint until macOS swaps
   them, which is what the balloon was meant to prevent. (Go's runtime
   uses `MADV_FREE_REUSABLE` on macOS for exactly this, and
   `MADV_FREE_REUSE` before using the memory again.) Not patched: with
   `MADV_FREE_REUSABLE` macOS may drop a page later, and whether a write
   from the guest through Hypervisor.framework's stage-2 mapping stops
   that is not known; if it doesn't, Windows' memory is silently
   corrupted. So, first measure on the M4 (the CHECKLIST row "Memory given
   back under pressure" now asks for QEMU's `footprint` before and after).
   If the footprint doesn't fall, a QEMU patch
   (`0002-darwin-discard-reusable.patch`: `MADV_FREE_REUSABLE` in
   `ram_block_discard_range` under `__APPLE__`, `MADV_FREE_REUSE` in
   `balloon_deflate_page`) needs a guest memory test (e.g. Windows' Memory
   Diagnostic or a large hashed buffer re-checked after inflate/deflate
   cycles) before it ships. Until then `memory_returned` says what Windows
   gave up, not what the Mac got.
3. Noted, not changed: snapshot restore keeps the current disk as a hard
   link, so a VM library on an exFAT drive (no hard links) can't restore
   (it fails cleanly, changing nothing). The stuck-install check's 20
   still minutes may be short for Setup's percentage screen on a slower
   Mac; it only warns.
4. **Windows apps from the Mac** (the owner: "continue building without
   M4 tests"; Stage 4's first piece). New protocol feature `apps`, added by
   the agent (so only with someone signed in): `ListApps` → `Apps` and
   `Open` → `Opened`, matched by a request number.
   - Guest (`guest/windows/service/src/apps.rs`): the agent runs
     `Get-StartApps` (desktop programs and Store apps, each with its
     application ID) through PowerShell's `-EncodedCommand`, in UTF-8, and
     opens `shell:AppsFolder\<id>` or a Windows path with `ShellExecuteW`
     (COM initialized on that thread). Paths must be `X:\...` or
     `\\server\share\...` with no characters Windows forbids. With no agent,
     the service answers at once (`perp_proto::NO_USER`).
   - Engine: `AgentLink::list_apps`/`open` wait on a per-request slot
     (a late answer is dropped); `windows_path` turns a Mac file in a
     shared folder into its Windows path (`engine/perp-engine/src/apps.rs`:
     the deepest share wins, the mapped drive or else `\\10.0.2.4\share`,
     case ignored, names Windows can't have refused). Engine API
     `list_apps` and `open {app | paths}`; the engine lock is dropped while
     Windows answers.
   - `perpctl apps NAME [--json]`, `perpctl open NAME FILE...` and
     `perpctl open NAME --app NAME` (by ID, exact name, or the one name it
     starts). App: **Apps…** on a running VM's page (`WindowsAppsSheet`:
     search, double-click to start, Open Mac File…).
   - Tests: parsing Get-StartApps output, path checks, the relay and the
     no-user answer (guest); the request slots, path mapping and an
     end-to-end run through the real service session and relay with a
     stand-in agent (`tests/guest_tools.rs`); app picking and arguments
     (perpctl); JSON and arguments (Swift). Not run on Windows: CHECKLIST
     row "Windows apps from the Mac". Tools installed before this need
     `perpctl update-tools` once.
   - Next: Dock and Launchpad entries (small `.app` shims per Windows app
     that run `perpctl open --app`), app icons (the agent could send each
     app's icon as PNG), and Finder's "Open with".
5. Also fixed: the guest test `installs_new_tools_and_restarts` raced
   (the restart is counted just after the answer goes out); it now waits
   for it.
6. **ADRs 0005 and 0006 accepted by the owner** ("Those sound good, i
   approve"). ADR 0005 step 1, Windows kept off the Mac's localhost:
   - Patch `tools/bundle/patches/qemu/0002-slirp-host-loopback.patch`
     adds `host-loopback=on|off` to `-netdev user` (libslirp's
     `disable_host_loopback`; refused with libslirp older than 4.1).
     Written against a sparse 11.1.3 checkout and checked to apply; it is
     only compiled in CI (macOS bundled-tools job), which also checks
     `qemu --version` names `slirp-host-loopback`.
   - Engine: `Platform::block_host_loopback` from `qemu --version`;
     `-netdev user,...,host-loopback=off` unless `network.reach_mac`.
     With a QEMU that can't (Homebrew's), `qemu.log` says so and
     `perpctl doctor` warns ("Mac's own services").
   - `perpctl set NAME --reach-mac on|off`; `reach_mac` in `list --json`;
     the app's Settings toggle "Windows can reach services on this Mac"
     (off).
   - Test `engine/qemu/tests/host_loopback.rs`: QEMU with no machine, its
     user network on a hub with a `dgram` netdev; the test writes ARP and
     TCP SYN frames by hand. Any QEMU: a SYN to 10.0.2.2 reaches a
     listener on 127.0.0.1 (the hole, shown on Ubuntu's 8.2 here and in
     the Linux job). Ours with `host-loopback=off`: 10.0.2.2 and 10.0.2.77
     get no connection, a `guestfwd` address (shared folders) still
     answers. Runs in the macOS job; skipped there would fail the job.
   - DNS (10.0.2.3) is not affected, even when the Mac's resolver is on
     127.0.0.1: libslirp translates the DNS address before the loopback
     check. CHECKLIST row "Windows can't reach the Mac's own services".
7. **ADR 0005 step 2: `perp-sandbox`** (`tools/perp-sandbox`). A launcher
   that turns core dumps off, applies a Seatbelt profile with
   `sandbox_init_with_parameters` (paths as parameters, canonicalized, a
   final symlink kept as one) and `exec`s the program, passing open fds
   through. Each profile is `(deny default)` plus `(import "system.sb")`
   and what the program needs; perp-sandbox adds `PROGRAM` (the only
   program it may run) and `PROGRAM_ROOT` (the folder above its `bin`).
   - First profile: swtpm (`profiles/swtpm.sb`): its TPM folder, the link
     to it, its libraries. The engine binds swtpm's socket and hands it
     over as fd 4, beside the log on fd 3 (`vm.rs` `pass_fds`).
   - The engine uses it when `QemuTools::sandbox` is found: `PERP_SANDBOX`
     (empty turns it off), else `perp-sandbox` beside the running program
     (macOS only). The app bundle and the preview download carry it;
     `perpctl doctor` says whether swtpm is sandboxed.
   - Tests: `tests/profiles.rs` runs `perp-sandbox-probe` without and with
     the profile: reading a planted `~/.ssh` key, writing a launch agent,
     listing the home folder, connecting to 127.0.0.1, running `/bin/sh`
     and reading another VM's disk must work without and fail with it;
     reading and writing the TPM state must work with it. The macOS job
     runs it; the bundled-tools job boots with `PERP_SANDBOX` set, so
     the real swtpm runs in its profile. On failure both jobs print the
     unified log's Sandbox denials.
   - On macOS CI (run 48697435638, macOS job): all six forbidden actions
     were denied inside the profile and worked without it, the TPM state
     stayed reachable, core dumps were off. `(import "system.sb")` works
     from a profile string.
8. **ADR 0006 step 1: agents over MCP.** The pieces:
   - Config: `VmConfig::agent_control` (`AgentControl { scopes }`:
     `observe`, `operate`, `lifecycle`; none by default).
   - Engine (`control.rs`): `AgentBegin { client }` makes a connection an
     agent's; the engine re-reads the scopes from config.json then, and
     checks every later request on it (`scope_for`: Reset, ForceStop, USB,
     tool updates and the person's controls are never the agent's). One
     agent at a time. `AgentStop` (the person) ends it and refuses agents
     until `AgentAllow` or the next start. Input from any other connection
     makes the agent's input wait 3 s. `Status.agent` and
     `agents_stopped`; begin, end and stop go in engine.log.
   - `tools/perp-client`: find, connect, start, stop, suspend and
     `pick_app`, moved out of perpctl (which keeps its messages).
   - `perpctl agent NAME [--allow SCOPES | --off | --stop | --allow-again
     | --log [N]]`; `list --json` has `agent_scopes`, `agent`,
     `agents_stopped`. Scopes can change while the VM runs.
   - `tools/perp-mcp`: `tools.rs` (the tools over a `Vm` trait, scopes
     checked again, coordinates in the last screenshot's pixels and mapped
     to the screen's, results that come from Windows labelled as data),
     `live.rs` (the agent session; begun again after a restart),
     `image.rs` (PNG/PPM decode, area-average shrink, PNG encode),
     `keys.rs` (key names to Mac key codes, checked against `mac_to_xt`),
     `audit.rs` (`logs/agent.log`, JSON lines, secret-looking arguments
     redacted) and `mcp.rs` (rmcp's `ServerHandler`; tools run on
     blocking threads).
   - App: `AgentBanner` (VM page and screen window) with Stop / Allow
     Again, a menu-bar item, and "AI agents" toggles in Settings (saved
     with `perpctl agent`, also while running). Not built here: the macOS
     CI job compiles and tests it.
   - Tests: engine `control` unit tests; perp-mcp against a fake VM
     (scopes listed and enforced, audit lines, coordinate mapping and
     off-screen refusals, keys, drags, wheel, apps, files, Stop, a stopped
     VM) and an MCP round trip over an in-memory pipe (initialize,
     tools/list, an image result, a refused tool). Not run against a real
     Windows: CHECKLIST row "An AI agent through perp-mcp".
9. **ADR 0005 step 3, QEMU's sandbox.** See the ADR's order of work for
   what the profile allows. The pieces:
   - Patch `0003-slirp-guestfwd-unix.patch` (`guestfwd=...-unix:PATH`);
     `Platform::guestfwd_unix`; `SmbServer::listen` starts `smbd` for each
     connection (through a loopback TCP pair: `smbd` refuses a Unix peer,
     "get_remote_hostname failed"), and the engine uses it with our QEMU.
     QEMU's `cmd:` way stays for other QEMUs.
   - perp-sandbox: `--read PATH`, `--read-write PATH` (rules added per
     run, naming `READ_n` / `READ_WRITE_n` parameters) and
     `--feature NAME` (`FEATURE_NAME` is "yes" or "no" in the profile).
   - `profiles/qemu.sb`; `vm.rs` `qemu_command` starts QEMU through it.
     The runtime folder is canonical now (`paths::runtime_dir`, and in
     `QemuVm::launch`), as the profile names it.
   - Tests: the sandbox test `qemu_reaches_its_vm_and_nothing_else`
     (also: config.json and the TPM state not writable or readable, the
     engine's socket and a socket in the home folder not reachable,
     binding elsewhere refused, localhost reachable only with
     `reach-mac`); `host_loopback.rs` joins QEMU's network through an
     inherited socket pair now, and gains
     `guestfwd_unix_connects_anew_for_each_guest_connection` and
     `qemus_sandbox_keeps_it_off_the_macs_localhost` (the sandbox alone
     stops 10.0.2.2 → 127.0.0.1). The boot tests in the bundled-tools
     job run QEMU in the profile (`boot_firmware` checks `qemu.log`).
   - `smbd` in its own profile (`profiles/smbd.sb`): its private Samba
     folder and the shared folders, read only or not; `SmbTools::sandbox`
     (the engine sets it), `SmbServer::smbd_argv`, used by the listener
     and the `cmd:` launcher alike. Probe test
     `smbd_reaches_its_folders_and_nothing_else`; the SMB test runs
     `smbd` sandboxed in the bundled-tools job. `program_root` also takes
     `sbin`.
   - `samba-dcerpcd` in `profiles/dcerpcd.sb` (`SmbServer::dcerpcd_argv`):
     the private Samba folder, its own installation's `rpcd_*` programs
     (they inherit the profile), localhost-only TCP listening; no shared
     folders. Probe test `dcerpcd_reaches_samba_and_nothing_else` (the
     probe now exits quietly when run as `PROBE -c ...`, so `exec:` can
     run it); the SMB test lists shares through it in the bundled-tools
     job.
   - Checked here: the patch built into QEMU 11.1.3 on Linux, and the
     guestfwd test passes with it; boot, display and suspend tests pass
     with a stand-in launcher that records the options. The profile
     itself only runs in the macOS jobs; HVF, sound, the microphone and
     USB only on a real Mac: CHECKLIST row "QEMU in its sandbox".
   - The first macOS run (48701779204) showed the profile compiles and
     `qemus_sandbox_keeps_it_off_the_macs_localhost` passes, but QEMU
     could not start: on macOS it keeps the screen's shared memory
     (ramfb, virtio-gpu) in an unlinked file in `TMPDIR`. It now gets
     `RUN_DIR/qemu-tmp` as `TMPDIR`, and the profile lets it write
     there and not in the system's temporary folder (probe test). The
     next run (48706355712) booted it sandboxed (firmware, suspend, SMB
     all green) and caught one more: the engine asked QEMU to write
     screen dumps (`screendump`) wherever it liked, which the sandbox
     refuses. QEMU now always writes them in `qemu-tmp`; the engine reads
     them there and writes screenshots where it is asked
     (`QemuVm::dump`), and the display test checks both.
10. **ADR 0006 step 2: typing, keys, windows, a settled screen.** See the
    ADR's order of work. The pieces:
    - perp-proto: the `input` feature (`TypeText`, `PressKeys` with
      `KEY_NAMES`/`is_key_name`, `ListWindows`/`Windows`,
      `FocusWindow`, `InputDone`, `WindowsWindow`).
    - The service relays them to the agent while it offers `input`, else
      answers `NO_USER` (`session.rs`, `relay.rs`). The agent
      (`agent.rs`, `input.rs`) carries them out on a worker thread:
      `SendInput` in batches of 64 (Unicode units for text, virtual keys
      for names, chords down in order and up in reverse), `EnumWindows`
      (visible, titled, not cloaked or tool windows; DWM bounds; process
      name), focus by restoring, tapping Alt and `SetForegroundWindow`.
      The agent is per-monitor DPI aware (v2) so places are the screen's
      pixels.
    - Engine: `AgentLink::ask(feature, …)` (with `AppsError::Unsupported`
      naming the feature), `type_text`, `press_keys`, `list_windows`,
      `focus_window`; the engine now offers `input` in its hello (a test
      caught it missing). API requests `TypeText`, `PressKeys`,
      `ListWindows`, `FocusWindow`, `WaitScreenSettled`
      (`Display::wait_settled` over the screen's change counter). Text is
      at most 20000 characters; key chords 1–6 known names.
    - perp-mcp: `type_text` (falls back to US-keyboard keys by position
      when no one is signed in), `list_windows` (places in the last
      screenshot's pixels), `focus_window` (number, or part of a title or
      program name), `wait_for_screen`; `press_keys` through the guest by
      Windows' layout when it can; `screenshot: true` on every action.
    - Tests: perp-proto round trips and key names, the service's relay,
      `input.rs`'s key and text sequences, the engine link answering each
      request by number, the API wire format, the settle logic, and
      perp-mcp against the fake VM. Not run in a real Windows: CHECKLIST
      row "An agent types and finds windows".
    - perpctl: `type NAME TEXT` (`-` reads stdin), `keys NAME ctrl+s`,
      `windows NAME [--json]`, `focus NAME WINDOW`, for trying the guest
      side without an MCP client. `perp_client::pick_window` is shared
      with perp-mcp.

## Done in the sixth session (12 December, on the owner's M4)

A Claude Code session on the M4 itself, with the 7313d27 preview (stock
EDK2 202408 swapped in for the code firmware, as Secure Boot still
hangs) and the owner's existing "Windows 11" VM (26H2 26300.10251),
driven through `perp-mcp` and `perpctl`. Results are in
`spikes/stage0/CHECKLIST.md`. Commits 42a7ce1 and 56b9866.

- **What worked first time:** QEMU in its sandbox (`qemu.log` "QEMU runs
  in its sandbox"; no Sandbox denials logged), boot under hvf, network,
  shared folders (copies both ways, read-only refuses, `\\10.0.2.4`
  lists them, drives Z:/Y: once the agent ran), the clipboard both ways,
  `apps`/`open`, the `--fast-disk` switch on an NVMe VM, suspend (9 s)
  and resume (4 s, Notepad's unsaved text intact, clock synced),
  snapshots, clone, `agent --stop`/`--log`, guest tools updates.
- **The VM's guest tools had never run:** the 10 December tools died on
  `VCRUNTIME140.dll` at first logon (a075b6a's fix came later), so the
  service was never installed. Installed by hand from a share.
- **Fixed, clean shutdown (42a7ce1):** the service's `InitiateShutdown`
  failed with error 1191 whenever anyone was signed in (from session 0
  the signed-in user is "other users"), and nothing fell back, so
  `perpctl stop` gave up after 120 s. The service now hands the request
  to `perp-agent`, which starts it from the user's session (unforced);
  the engine presses the power button if Windows hasn't said
  `ShutdownStarted` 15 s after being asked. Verified: stop in 4-5 s,
  restart 27 s, and with old tools the button at 15 s.
- **Fixed, typing through the guest tools (42a7ce1, 56b9866):** apps read
  `KEYEVENTF_UNICODE` characters (`VK_PACKET`) late, so a burst came out
  as copies of later characters and a following Ctrl+S lost its Ctrl.
  Waiting for the window to answer `WM_NULL` between characters was not
  enough. Characters on the foreground window's layout (`VkKeyScanEx`)
  are now typed as their keys (Shift/AltGr, Caps Lock flips letters);
  only the rest go as `VK_PACKET` with 80 ms after each. Verified: 115
  characters with 世界, emoji and symbols byte-exact, then Ctrl+S.
- **Fixed, typing by position (42a7ce1):** perp-mcp sent all key events
  at once; QEMU's USB keyboard queue holds a few, so long text lost its
  end. Now a character at a time, 12 ms per event. Verified: 103
  characters exact.
- **Fixed, elevated windows (42a7ce1):** `SendInput` doesn't report UIPI
  blocking, so `type_text` "typed" into Task Manager. The agent compares
  the foreground process's integrity level with its own and answers
  `perp_proto::INPUT_ELEVATED`; perp-mcp then types and presses keys by
  position, which reach it. Verified in Task Manager's search box.
- **Fixed, `focus_window` (42a7ce1):** its Alt tap reached the newly
  focused app as a menu key (Notepad showed key tips; the next letters
  would run menu items). Alt now wraps the unassigned VK 0xE8.
- **Fixed, `list_windows` (42a7ce1):** skips `WS_EX_NOACTIVATE` windows
  (WinUI's "Pop-upHost" popups, a dozen per Notepad).
- **Memory (fifth session item 2), measured as far as possible:** QEMU's
  `footprint` says 3.2 GB dirty for the 4 GiB VM, but its
  `phys_footprint` is 7.3 GB (the "1.8×" of the M4 report: looks like
  Hypervisor.framework's mapping counted on top, not a leak; it did not
  grow over the session). Windows filling and then freeing 2.5 GB moved
  the footprint 3442 → 3449 MB over 90 s: freed (reported) pages did not
  come back, which fits `MADV_DONTNEED` being only a hint. Inflating the
  balloon on demand needs `sudo memory_pressure -S -l warn` (the owner);
  the real warning came and went by itself during the session.
- **Noticed, not changed:** `perpctl status` says "newer guest tools" for
  any digest difference, including older; the snapshot keeps old disk
  blocks, so free space fell 11 → 8.4 GiB as Windows ran; `saved-state.bin`
  is the whole memory (3.8 GB) even with the balloon holding 1 GiB.
- **Left for the owner:** hearing sound, recording, a USB device, the
  app (Screen window, agent banner and Stop, Retina), privacy prompts,
  clock after the Mac sleeps, `set --disk` growing C:, battery profile,
  low-disk pause, and the firmware bisect round 2.

## Done in the seventh session (one-click install)

1. **One-click install** (the owner: "I want you to create a one click
   install"; asked, they chose both the app and Windows, with Windows
   from Microsoft's page in the app). The pieces:
   - `perpctl isos [PATHS] [--json]` (`tools/perpctl/src/isos.rs`) lists
     the ISOs in ~/Downloads, ~/Desktop and `~/Library/Application
     Support/Perpendiculars/Downloads` (or the paths given), newest
     first, each classed by `perp_unattend::iso::inspect` as
     `windows-arm64`, `windows-x64`, `virtio-win` (with the ARM64
     drivers it holds and lacks) or `other`, with Windows' languages.
   - The app's **Install Windows** sheet (`InstallWindowsSheet.swift`):
     account, password, share-home; then it uses the newest ISOs found
     or downloads them (`FileDownload.swift`: URLSession with resume on
     Retry, the Mac kept awake). Drivers come from Fedora's stable
     `virtio-win.iso`; Windows from Microsoft's page in a WKWebView
     (`MicrosoftDownloadView.swift`, no stored cookies), which stays on
     microsoft.com hosts and hands over only an HTTPS `.iso` link on a
     Microsoft host (`WindowsSources.isWindowsDownload`). Downloads are
     checked with `perpctl isos FILE` before use, then it creates
     "Windows 11" (or "Windows 11 2", ...), starts it and opens its
     window. Expired Microsoft links (HTTP 403/410) offer "Get a New
     Link". Empty state, toolbar (+ menu) and File → Install Windows…
     (⇧⌘N) open it; `--install-windows` on the command line too.
     **Other Options…** opens the old New VM sheet.
   - `tools/release/install.sh`: checks the Mac (Apple silicon, macOS
     14+), takes the latest (or `--version`) release's `SHA256SUMS`,
     downloads and checks the disk image named there (or `--dmg FILE`),
     refuses while the installed app or its VMs run, swaps the app into
     /Applications (~/Applications if not writable), verifies its
     signature, links perpctl into /usr/local/bin when writable, and
     opens the app on Install Windows when there are no VMs. It is a
     release asset; CI installs from the fresh disk image twice
     (`--dir installed --no-open`). With no release published yet it
     says so and points at the README.
   - Not run on a Mac yet: the Swift side builds and is tested only in
     macOS CI. CHECKLIST 3c has rows for both. Microsoft's page may
     change; if the Download button stops being caught, look at what
     URL it leads to (`isWindowsDownload`).

2. **0.1.0 boots on a Mac** (the owner chose this over holding the
   release). The app used only our firmware, which hangs under HVF, so
   Install Windows could not have worked on any Mac. Now: `QemuTools::
   discover` puts QEMU's firmware first under HVF (`own_firmware_first`,
   `PERP_OWN_FIRMWARE=1|0` to override); `bundle-macos-tools.py` keeps
   QEMU's `edk2-aarch64-code.fd` and vars (it dropped all firmware
   before) and fails without them; the answer file's windowsPE pass adds
   `BypassSecureBootCheck`; `doctor` explains the firmware warning;
   CI's preview job checks the installed app's `perpctl info` names
   `Resources/qemu/share/qemu/edk2-aarch64-code.fd`. Release from a phone:
   the release job adds its files to a release made on GitHub's website
   (RELEASING.md). Not run on a Mac: a fresh install from the release
   (CHECKLIST 3c).

## Where CI stands at handoff

- v0.1.0 (374bd53, published from GitHub's website): run 49193105225
  hung for 50 min in the macOS job's "Shared folders with Homebrew's
  Samba" test: Homebrew's `samba-dcerpcd` could not bind port 135
  (the same intermittent failure as run 48869562714) and the share-list
  test then waited with no limit. Cancelled and re-run. 558893c adds
  time limits (that step 10 min, the macOS jobs 45/120 min); the test
  itself should get a deadline on its share-list wait.
- d3d4078 (QEMU's firmware on Macs, release from the website): run
  49187307072 all green; the preview job's installed app reports
  `Resources/qemu/share/qemu/edk2-aarch64-code.fd`, Secure Boot off.
  This is the commit for v0.1.0.
- fb65080 (seventh session, one-click install, merged with the sixth's
  M4 fixes): run 49175436848 all green. The Swift for Install Windows
  compiles without warnings and the 26 PerpKit tests pass; the preview
  job installed the app twice from its fresh disk image with
  `install.sh --dmg` (checksum checked, signature verified, perpctl
  runs). The sheet itself is untested on a Mac: CHECKLIST 3c.
- 42a7ce1 (sixth session, shutdown and agent fixes): run 48889422476
  all green. 56b9866 (typing by layout keys): run 48891195095 all green,
  including both macOS jobs and the preview bundle.

- 7313d27 (the fifth session's sandbox work, ADR 0006 step 2, perpctl
  type/keys/windows/focus): run 48874842699 all green. The bundled-tools
  job (re-run: its first attempt never got a macOS runner) booted the
  firmware, Secure Boot, display, suspend and SMB tests with QEMU,
  swtpm, `smbd` and `samba-dcerpcd` each in their Seatbelt profiles, and
  the macOS build job ran all four probe tests. One earlier run
  (48869562714, same Samba code) got an empty share list once: the
  `rpcd_*` workers exited at start and port 135 could not be bound, and
  the job was cancelled before the sandbox's refusals were printed. If it
  comes back, read "What the sandbox refused" for `rpcd_`/`samba-dcerpcd`
  lines before blaming the old dcerpcd flake. (The workers' "Unable to
  open new log file …/samba-prefix/var/log.rpcd_*" lines are harmless:
  that default is opened before the configuration is read.)

- 218b131 (the fourth session's last): run 48674031663 all green,
  including the macOS app build, so the quit handler's, install progress'
  and update button's Swift compiles. Firmware bisect run 48652040198
  finished: all 19 builds green.

- 42743e4 (install progress, on top of the quit handler a030084): run
  48670572679 green for Linux, Windows, firmware and the bundled tools,
  but GitHub never found a macOS arm64 runner for the app build ("not
  acquired … capacity constraints"), so the quit handler's and install
  progress' Swift has not been compiled by that run. The push with guest
  tools update, stuck installs and power profiles is the next chance:
  check its "macOS (Apple silicon build)" job first; if it is cancelled
  the same way, re-run it.
- 3a36554 (microphone, on top of Retina c10c929 and keyboard 6dc2b5f):
  run 48663344328 all green: Linux, Windows, firmware, the macOS app
  build (so the Retina and keyboard Swift compiles), bundled tools (our
  QEMU with the Core Audio patch; its version names `coreaudio-input`)
  and the developer preview bundle. The entries below are older.
- 7a16ed0 (low disk): Linux, Windows, firmware and the macOS app build
  green (so the third session's Swift changes compile); the bundled-tools
  job was still running.
- 2dc5a36 (the fourth session's three fixes, Rust only): pushed at
  handoff; check its run first with
  `gh api "repos/SoltyC/Perpendiculars/actions/runs?head_sha=<sha>"`.
- Firmware bisect run 48652040198 (round 2 builds): 13 of 19 builds green
  and the rest running at handoff; all builds that finished passed. Its
  job names print `{{ matrix.point }} {{ matrix.ref }}` literally: in
  `.github/workflows/firmware-bisect.yml` the build job's `name:` lacks
  the `$` (should be `EDK2 ${{ matrix.point }} ${{ matrix.ref }}`).
  Artifact names are right. Fixing it re-runs all 19 builds (any change to
  that file does), so fix it only together with a real change there, and
  then update the run number in `spikes/stage0/FIRMWARE-BISECT.md` step 2.

## Next steps, in order

0. Carry on with [ADR 0005](decisions/0005-protecting-the-mac.md)
   (accepted; steps 1 and 2 done, and step 3's QEMU profile: fifth session
   items 6, 7 and 9, with `smbd`'s and `samba-dcerpcd`'s) with the
   engine's and perp-mcp's profiles, then step 4, and
   [ADR 0006](decisions/0006-agent-control-over-mcp.md) (accepted; steps
   1 and 2 done, items 8 and 10) from step 3: UI Automation. See their
   "Order of work".
   Ask the owner for the round 2 bisect output when they next test, and
   for `sudo memory_pressure -S -l warn` with `footprint` before and
   after, to see whether the balloon (not free page reporting) gives
   memory back (sixth session, "Memory").
1. The firmware hang under HVF (see "Start here"): get the owner's round 2
   bisect output (run on 11 December, not yet recorded here) (if it ends in a gap, build the commits in that gap the same
   way), then fix or patch our build, then check `msinfo32` shows Secure Boot **On** and
   offer to mark ADR 0001 accepted.
2. Open issues from the M4 report:
   - Product key page: decided and done. Without a key, the answer file
     has the edition's generic install key (`Edition::generic_install_key`),
     so Setup shouldn't stop there; check on the next M4 install.
   - Windows puts its Recovery partition after C:. The guest service now
     handles it when the disk grows: it moves Windows RE into C:
     (`reagentc /disable`), deletes that partition, extends C: and turns
     Windows RE back on (`guest/windows/service/src/disk.rs`). Not run on
     a real install yet: try `perpctl set --disk` on the M4, then check
     `reagentc /info` says Enabled and Disk Management shows C: grown.
   - Windows' Display settings list no resolutions on virtio-gpu; check
     viogpudo's EDID and mode list. The guest tools' resize path could
     never run before c27ae3b (the feature was never agreed): try
     `--resizable-display` again with tools built from this branch.
   - QEMU's reported memory is about 1.8× the VM's (7.2 GB for 4 GiB);
     measure a long session to tell double counting from a leak. The
     first night swap filled the disk with Xcode open (the engine now
     pauses the VM below 2 GiB free, 7a16ed0).
   - `perpctl screenshot` writing PPM: done (`engine/qemu/src/image.rs`
     turns QEMU's PPM into PNG).
   - Microphone: done (item 7 of the fourth session). Check it on the
     M4 with the CHECKLIST row; if the bundled-tools CI job fails to
     compile the patch, the error is in `audio/coreaudio.m`. Worth sending
     upstream once it has run on real Macs.
3. Bundling follow-up: QEMU, Samba and swtpm are pinned (items 17, 19,
   20); the libraries they use (glib, gnutls, krb5, openssl, ...) still
   come from whatever Homebrew has that day. Pinning those means building
   a dozen libraries; worth it before 1.0, not urgent.
4. Display follow-ups: try the app's screen window on the M4 (the M4 run
   used QEMU's own window), with Retina (item 5 of the fourth session:
   check Display settings shows the pixel size and 200%, and that text is
   sharp); zero-copy (IOSurface + Metal) if copying frames costs too much.
5. Once `--fast-disk` installs and the `set --fast-disk` switch are proven
   on the M4, make the virtio disk the default.

## Not verified yet on the M4

These are all in `spikes/stage0/CHECKLIST.md`. The unattended install,
HVF with the bundled, re-signed QEMU, the virtio drivers, network and
sound passed on the M4.

- **Secure Boot:** Windows booting with our firmware with Secure Boot on
  (blocked by the firmware hang).
- **Guest tools on real Windows** (the service, agent, clean shutdown and
  restart, clipboard text, SMB drives, apps/open, input and updates
  passed in the sixth session):
  - the first-logon install with tools from a075b6a or later;
  - clipboard with formatted text and images;
  - time sync after the Mac sleeps;
  - C: extension.
- **macOS pasteboard:** works in CI only as an opt-in round-trip test.
- **App UI behaviour:** it has been compiled and unit-tested, but nobody has
  clicked through it, including the new Screen window (keyboard, mouse,
  scrolling).
- **macOS privacy prompts:** TCC prompts when `smbd` reads Desktop,
  Documents or Downloads, and for the microphone when Windows records.
- **Polish from the fourth session:** Retina scaling, the Mac keyboard
  layout in a new install and the ISO keys, the microphone.

## Environment notes for the next session

- CI uses stable Rust (1.100 when written); the container may have an older
  one (1.97 in the second and third sessions: `rustup toolchain install
  stable --profile minimal -c clippy,rustfmt -t aarch64-apple-darwin,aarch64-pc-windows-msvc`
  fixes that; rustup's self-update fails harmlessly), so CI's clippy can be stricter. Clippy 1.100 wants `as_chunks` rather
  than `chunks_exact` with a constant.
- Lint all three targets before pushing:
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `--target aarch64-pc-windows-msvc` for `perp-service perp-proto perp-clipboard`
  - `--target aarch64-apple-darwin` for `perp-engine perpctl`
- Windows binaries can't be linked here (cargo-xwin needs aka.ms, which the
  proxy blocks); CI builds them.
- There's no Swift toolchain here, so CI is the only Swift compiler: read
  Swift changes twice (generic nesting, names that hide C functions).
- CI: the repository is public, so Actions minutes are free and every
  push runs every job, including the two macOS packaging jobs (bundled
  QEMU tools, preview bundle). If it ever goes private again, macOS
  runners bill 10× (about 85-90 minutes a push): gate those two jobs to
  `main`, tags and `workflow_dispatch` as commit 6155493 did. A newer push
  cancels a running one; docs-only pushes run nothing. Batch commits
  anyway; a full run takes about 25 minutes.
- A fresh container lacks QEMU, swtpm, Samba and the EDK2 cross compiler;
  `apt-get install qemu-system-arm qemu-efi-aarch64 qemu-utils swtpm
  swtpm-tools samba smbclient xorriso mtools dosfstools gcc-aarch64-linux-gnu
  acpica-tools uuid-dev` and `pip install virt-firmware` bring everything.
  The EDK2 build takes about two minutes on 4 cores; run the Secure Boot
  test with `PERP_TEST_FIRMWARE_DIR=<out dir>`.
- Lint with `rustup target add aarch64-apple-darwin aarch64-pc-windows-msvc`
  for the cross-target clippy runs (no linking needed).
- The build scripts for our own QEMU, Samba and swtpm
  (`tools/bundle/build-*.sh`) have not been run in the cloud container:
  the assistant's safety check refuses to run downloaded source there. CI's
  bundled-tools job is the builder; check configure options by reading the
  source. What the macOS builds needed, found on CI: Samba wants Perl's
  Parse::Yapp (pinned), Homebrew's include and lib folders in
  `CFLAGS`/`LDFLAGS`, and GNU readline (macOS's libedit lacks
  `rl_event_hook`); libtpms finds OpenSSL with `AC_CHECK_LIB`, so the
  keg-only openssl@3 needs `CPPFLAGS`/`LDFLAGS` as well as pkg-config.
- The personal "perpendiculars" cloud environment allows
  `download.qemu.org`, `download.samba.org`, `cpan.metacpan.org` and
  GitHub's artifact storage host. GitHub source archives
  (`codeload.github.com`) are still refused by the proxy, but `git clone`
  of public repositories works, hence git in `build-swtpm.sh`.
- `smbd` signals its whole process group when it exits. Anything that
  starts it directly must `setsid` first (libslirp does).
- Never run destructive git commands (`git checkout -- .`, `reset --hard`)
  on this tree.
