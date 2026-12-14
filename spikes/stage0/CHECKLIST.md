# Stage 0 spike checklist

Goal: prove Windows 11 ARM64 installs and runs on Hypervisor.framework with the
platform in [ARCHITECTURE.md §5](../../docs/ARCHITECTURE.md), and find every
driver gap. Copy this file to `results/<chip>-<macOS>.md` (for example
`results/m4-air-macos26.md`) and fill it in.

## 0. Before you start

- [ ] Xcode command-line tools: `xcode-select --install`
- [ ] Homebrew installed
- [ ] About 80 GB free disk (the VM disk is sparse; Windows uses ~25 GB)
- [ ] Windows 11 ARM64 ISO from Microsoft's official "Download Windows 11
      for Arm-based PCs" page
- [ ] virtio-win ISO from the Fedora virtio-win project (stable release)

## 1. Capability probe

```bash
./tools/perp-probe/build.sh && ./tools/perp-probe/build/perp-probe
```

- [ ] Paste the full output into your results file.

## 2. Driver audit

```bash
./spikes/stage0/audit-virtio-win.sh ~/Downloads/virtio-win.iso
```

- [ ] Paste the table into your results file. We need ARM64 Windows 11 builds
      of: NetKVM, vioserial, Balloon, viorng, viostor, viogpudo, viofs.

## 3. Install Windows

```bash
./spikes/stage0/boot-windows.sh setup ~/Downloads/Win11_ARM64.iso ~/Downloads/virtio-win.iso
```

| Check | Result | Notes |
| --- | --- | --- |
| UEFI boots the installer | | |
| Installer sees the NVMe disk without extra drivers | | |
| "This PC can't run Windows 11" does **not** appear (TPM and Secure Boot checks pass) | | |
| Install finishes; time taken | | |
| Local account possible (which bypass command worked) | | |
| Reaches the desktop | | |

## 3b. Unattended install with perpctl

The same install, but automated by Perpendiculars' own engine. Build it
first (needs Rust from rustup.rs):

```bash
cargo build --release
```

```bash
./target/release/perpctl doctor
```

`doctor` checks everything a VM needs (Apple silicon, macOS, the hypervisor,
QEMU, the firmware, swtpm, Samba, the guest tools, free space) and prints a
fix for anything missing. Paste its output into your results file.

```bash
./target/release/perpctl info
```

```bash
./target/release/perpctl create "Windows 11" --iso ~/Downloads/Win11_ARM64.iso --drivers ~/Downloads/virtio-win.iso --guest-tools ~/Downloads/perpendiculars-preview
```

(The guest tools come from the `perpendiculars-preview` CI download, see
`guest/windows/service/README.md`. Leave `--guest-tools` out if you don't
have them; the rows marked *tools* then don't apply.)

```bash
./target/release/perpctl start "Windows 11"
```

| Check | Result | Notes |
| --- | --- | --- |
| `perpctl doctor` ends with "Ready to run Windows VMs." (note any "note" lines) | | |
| `perpctl info` shows hvf and finds QEMU, swtpm, firmware | | |
| `create` accepts the ISO and lists the drivers it found | | |
| Installer starts without pressing a key (engine.log: "installer prompt on the console") | | |
| Install progress: during the install, the app's VM page shows "Step N of 4" moving from Copying to Setting up to Signing in as Windows restarts, with minutes so far; `perpctl status` shows the same; `perpctl logs` has "setup: Windows restarted (N so far…)" per restart and "setup: done in M min, N restarts" at the end. Note N (expected 3) and M | app; `perpctl status` | |
| Stuck install: during a normal install `perpctl status` never shows "stuck?" and engine.log has no "setup: Windows Setup's screen has not changed". Optional, to see it fire: leave an install sitting at an error message for 20 minutes; the app's Setup row turns orange and `perpctl status` shows "stuck?" | `perpctl status`; app | |
| No questions during setup, including no product-key page without `--product-key` (Microsoft's generic key is in the answer file; Settings > System > Activation then says "not activated") | | |
| Logs in by itself once, then the setup script runs (C:\Windows\Temp\perpendiculars-setup.log) | | |
| Network works straight away (NetKVM installed from the setup disc) | | |
| Computer name, language, keyboard and time zone are right | | |
| *tools*: `perpctl status` shows "guest tools connected" with the Windows version and build | yes, after a hand install | M4, 12 Dec, Windows 11 Pro 26H2 26300.10251: the 10 Dec tools never started (VCRUNTIME140.dll, fixed by a075b6a); 7313d27's installed by hand, then updated |
| *tools*: `perpctl restart` restarts Windows cleanly | yes (42a7ce1) | Failed before: InitiateShutdown error 1191 whenever someone is signed in. Now through the agent; tools back 27 s later |
| *tools*: Windows apps from the Mac: signed in to Windows, `perpctl apps NAME` lists the Start menu (Edge, Notepad, Settings, any installed program), `perpctl open NAME --app Notepad` starts Notepad on Windows' screen; `perpctl open NAME ~/Desktop/some.txt` (in the shared home folder) prints `Opened Z:\Desktop\some.txt` and Windows opens it in Notepad; a file outside the shared folders is refused with a clear message; signed out (lock screen after Sign out), `perpctl apps` says no one is signed in. In the app: Apps… on the VM page, double-click an app; Open Mac File… | `perpctl`; app | yes: `apps` lists the Start menu; `open --app Calculator`; a file in a share opened in Notepad as Z:\open-me.txt; /etc/hosts refused (not_shared) |
| *tools*: An AI agent through perp-mcp: `perpctl agent NAME --allow observe,operate`, then `claude mcp add windows -- /path/to/perp-mcp --vm NAME` and ask Claude to "open Notepad in Windows and write hello". It takes screenshots, opens Notepad (`open_app`), clicks and presses keys; the VM's page and window say "An AI agent (claude-code) is using Windows" with Stop. Move the mouse in the VM window: the agent's next click is refused for a few seconds. Press Stop: the agent's next call says the person stopped it. `perpctl agent NAME --log` lists every call. Note how many steps and how long it took | `perp-mcp`; app | partly: Notepad and "hello world" through the tools; `agent --log` lists every call (text as a count); `perpctl agent --stop` refuses the next call. The app's banner and Stop, and the pause on the person's own input, not tried |
| *tools*: An agent types and finds windows: with someone signed in, ask the agent to "open Notepad, write 'Grüße – 世界' and two lines, then save it as test.txt on the desktop". It should use `type_text` (the text arrives exactly, whatever Windows' keyboard layout), `press_keys` ctrl+s, and `list_windows`/`focus_window` to get back to Notepad after clicking elsewhere. On the sign-in screen, `type_text` should type a plain PIN by US key positions. Check that `wait_for_screen` returns soon after an app opens and that places from `list_windows` match the screenshot, on a scaled display too (150 %). Try an elevated window (Task Manager): `type_text` cannot reach it (UIPI); say so in the notes | Windows guest tools; `perp-mcp` | yes (56b9866): Bursts were garbled before (Notepad: "Grüße" then 50 copies of the last character; fixed by 42a7ce1 and 56b9866). Now 115 characters with 世界, emoji and symbols arrive byte-exact, then Ctrl+S and the file name. `list_windows` places match at 200% and 150%. Task Manager: `type_text` and `press_keys` fall back to keys by position, which reach it. PIN on the sign-in screen not tried |
| *tools*: Guest tools update: with tools built from an older commit installed (they must already have `tools-update`), `perpctl status` shows "update  newer guest tools" and the app's VM page an Update button; `perpctl update-tools NAME` says "Installed"; within ~10 s status shows the tools connected again, the update line is gone, the clipboard still works (the agent restarted: `%LOCALAPPDATA%\Perpendiculars\perp-agent.log` says "starting the new agent"), and after a Windows restart no `.old` files remain in the tools folder | `perpctl`; app | yes: 7313d27 → 42a7ce1 → 56b9866: status showed the update line, `update-tools` said Installed, service and agent back within 15 s. `.old` files and the app's button not checked. Status says "newer" for any difference, older too |
| *tools*: text copied on the Mac pastes in Notepad, and back | yes | Unicode both ways (PowerShell Get-Clipboard / Set-Clipboard) |
| *tools*: formatted text (a web page) and an image (Cmd-Ctrl-Shift-4) paste in WordPad/Paint, and a Snipping Tool capture pastes on the Mac | | |
| *tools*: after the first stop, `perpctl status` lists no installer discs (removed by themselves) | | |
| `perpctl screenshot` saves a PNG of the screen | | |
| *tools*: after the Mac sleeps for a few minutes, the Windows clock is right within seconds of waking | | |
| `perpctl stop` shuts Windows down cleanly | yes (42a7ce1) | Before: refused (error 1191) whenever someone is signed in; stop gave up after 120 s. Now 4-5 s through the agent; with older tools the engine presses the power button after 15 s (21 s in all) |
| `perpctl finish-setup`, then `start` boots straight into Windows | | |
| Snapshots: with the VM stopped, `perpctl snapshot take "Windows 11" "Clean install"` is instant and `du -sh` of the bundle barely grows | yes | 9 ms, no space at first; the snapshot then keeps old blocks, so free space fell from 11 to 8.4 GiB as Windows ran |
| Make a change in Windows (a file on the desktop), stop, `perpctl snapshot restore "Windows 11" "Clean install"`: the change is gone and Windows boots without a BitLocker recovery prompt | | |
| `perpctl clone "Windows 11" "Copy"` is instant; the copy boots (Windows may ask to be activated again) | yes | Instant, no extra space; the copy booted, tools connected in 15 s |
| `perpctl doctor` finds Samba after `brew install samba` (Homebrew calls it `samba-dot-org-smbd`) | | |
| *tools*: `brew install samba`, stopped, `perpctl share add "Windows 11" ~`, start: File Explorer shows "Mac Home" as a drive; a file saved there appears in Finder, and back | | |
| *tools*: with a shared folder, typing `\\10.0.2.4` in Explorer's address bar lists the shares (log has no "will not be able to list the shares") | yes | `net view \\10.0.2.4` lists both shares, with Samba's RPC server in its sandbox |
| *tools*: `perpctl status` lists the shared folder with its drive letter | yes | share-rw as Z:, share-ro (read-only) as Y: |
| *tools*: a Mac folder with `%` in its name (`mkdir ~/"Q3 100%D plan"`, `perpctl share add "Windows 11" ~/"Q3 100%D plan"`, restart): it opens in Explorer and shows its files | | |
| Power profiles: `perpctl set "Windows 11" --power battery`, start, unplug the MacBook: within 30 s `perpctl status` says "on battery: Windows is on the efficiency cores", Activity Monitor's CPU History shows QEMU on the E-cores only (P-cores idle), Windows is slower but usable; plug in again: full speed within 30 s. With `--power performance`, `pmset -g assertions` lists caffeinate's PreventUserIdleSystemSleep while the VM runs, gone after it stops | `perpctl`; Activity Monitor | |
| Low disk: with the Mac's disk under 2 GiB free while the VM runs (or watch `engine.log`), the VM pauses by itself and `perpctl status` says why; Resume carries on | | |
| *tools*: a second VM with `perpctl create … --drivers virtio-win.iso --fast-disk`: Windows Setup finds the virtio disk by itself and the install finishes unattended | | |
| *tools*: on that VM with Notepad open and unsaved text, `perpctl suspend`, then `perpctl start`: Notepad and the text are still there; the clock is right within a few seconds (log: "synced the guest clock (resumed from the saved state)"); the clipboard and shared folders work again | yes | On the converted VM (not a fresh `--fast-disk` install): the text was there; log "synced the guest clock (resumed from the saved state)" |
| *tools*: note how long suspend and resume take and the size of `saved-state.bin` for an 8 GB VM | 4 GiB VM: suspend 9 s, resume 4 s | `saved-state.bin` 3.8 GB: the whole memory, though Windows had been asked to keep 3 GiB |
| *tools*: on an installed NVMe VM, `perpctl set --fast-disk`, start: within a few minutes `perpctl status` shows "driver ready" (Disk Management shows the extra empty disk); shut Windows down: the log says "the disk is virtio from the next start"; start: Windows boots normally, `perpctl status` shows `virtio`, and `perpctl suspend` works | yes | "driver ready" 14 s after start; after a shutdown status says virtio; boots to the tools in about 10 s |
| *tools*: if that boot fails (INACCESSIBLE_BOOT_DEVICE), `perpctl set --nvme` brings Windows back; note it | | |
| *tools*: stopped, `perpctl set "Windows 11" --disk 160G`, start: File Explorer shows C: about 32 GB bigger (log: "extended C:", after "moved Windows RE into C:" when Setup put a Recovery partition after C:); in an admin Command Prompt, `reagentc /info` says Windows RE is Enabled | | |

If something fails, `perpctl logs "Windows 11" --lines 100` shows the
engine, QEMU, TPM and firmware console logs, and `perpctl diagnose
"Windows 11"` saves everything needed to look into it (logs, versions,
settings, setup checks) as one text file on the Desktop: send that.

Optional: boot test on real hardware (UEFI firmware + TPM under
Hypervisor.framework, about a second):

```bash
PERP_RUN_HVF_TESTS=1 cargo test -p perp-qemu --test boot_firmware
```

## 3c. The app

From the `perpendiculars-preview` CI download (`Perpendiculars.zip`), after
`xattr -dr com.apple.quarantine Perpendiculars.app`. It shows the VMs
`perpctl` made, so this can follow 3b.

| Check | Result | Notes |
| --- | --- | --- |
| The app opens and lists the VM with its state | | |
| **Install Windows**, from nothing: move any Windows and virtio-win ISOs out of Downloads and Desktop, start with no VMs (`perpctl list` empty) and press Install Windows. It should say both are "To download"; press Install Windows, check Microsoft's page shows in the sheet, choose the Arm64 ISO and a language, press Download: the sheet should switch to two progress bars (Windows about 6 GB from Microsoft, drivers from Fedora), keep the Mac awake, then make "Windows 11", start it and open its window, and Windows should install by itself. Note the minutes from the button to the desktop. Then with the ISOs in Downloads: the sheet should find both ("Found in Downloads") and download nothing. Also try: turning Wi-Fi off mid-download, then Retry (it should carry on, not restart); an Intel `Win11_x64.iso` alone (the sheet should say it is for Intel and AMD PCs) | | |
| With the 0.1.0 release, no `PERP_*` settings: `perpctl info` shows the firmware in `Perpendiculars.app/Contents/Resources/qemu/share/qemu` and "secure boot: available, no keys enrolled (off)"; Install Windows reaches the desktop without any question (Setup's Secure Boot check is skipped); `msinfo32` says Secure Boot State: Off | | |
| `install.sh` from a disk image: `tools/release/install.sh --dmg Perpendiculars-*.dmg` (from the CI download) installs into /Applications, opens the app on Install Windows when there are no VMs, and refuses while a VM runs from the installed app | | |
| With Homebrew's qemu, swtpm and samba uninstalled (`brew uninstall qemu swtpm samba`), Check Setup is all green and a VM starts: the app uses its own copies (`perpctl doctor` shows paths inside Perpendiculars.app) | | |
| The first VM start asks nothing about Hypervisor access and Windows runs at full speed (`perpctl status` shows hvf) | | |
| Perpendiculars → Check Setup… lists the same checks as `perpctl doctor`; with QEMU uninstalled (`brew uninstall qemu`, reinstall after), a "Setup isn't finished" banner appears under the VM list and goes away on its own after `brew install qemu` | | |
| Logs… on a VM shows the engine, QEMU and TPM logs; Copy All and Show in Finder work | | |
| The screen preview updates live while Windows runs; clicking it opens the Screen window | | |
| Start opens the VM's Screen window; Windows is usable there (click, type, scroll) | | |
| Typing in the Screen window: letters follow the Windows keyboard layout; Option works as Alt; Cmd-Q still quits the app | | |
| Mac shortcuts: Cmd-C / Cmd-V copy and paste inside Windows (Notepad), Cmd-Z undoes, Shift-Cmd-Z redoes; Cmd alone opens Start; Cmd-E opens Explorer; Cmd-← / Cmd-→ go to the start / end of a line in Notepad (with Shift they select) | | |
| Settings… (Cmd-,) › Mac shortcuts off: Cmd is the Windows key (Cmd-C does nothing special, Ctrl-C copies) | | |
| A VM set to "In QEMU's own window" opens QEMU's window and no Perpendiculars window; "No window" opens none | | |
| After Cmd-Tab away and back, no key is stuck down in Windows | | |
| The Mac pointer hides over the screen; Windows' pointer follows exactly, also after resizing the window | | |
| Resizable display (needs guest tools from commit c27ae3b or later; earlier ones never agreed the feature with the engine): with the VM shut down, Settings › Resize Windows with the window, then start: the firmware logo shows, then black until the sign-in screen (expected); after signing in, Windows' resolution matches the window (`perpctl status`: "Windows at W×H"), and follows when the window is resized or made full screen | | |
| Resizable display: the pointer still lands exactly after a resize; note whether viogpudo's picture is ever corrupted after a mode change (a known viogpudo issue on other hosts) | | |
| Resizable display: once signed in, the Mac pointer takes Windows' shapes (arrow, text I-beam, resize arrows, busy) at the screen's size, with clean edges (no dark fringe: if there is one, the pointer's alpha is premultiplied already); note what shows while Windows hides its pointer (typing in Notepad) and over the firmware after a restart | | |
| Retina (guest tools from this branch or later): on the MacBook's own screen, `perpctl status` says "Windows at W×H, 200%" with W×H twice the window's size in points; text in Windows is the size of the Mac's and sharp (compare with Settings › Full Retina resolution off, which should look softer and smaller) | | |
| Retina: in Windows, Settings › System › Display › Scale shows 200% (or the highest Windows offers if smaller: note it); with an external non-Retina display, moving the window there switches Windows to 100% within a second or two | | |
| Resizable display off again: the VM starts on the fixed-size display as before | | |
| Keyboard: on a fresh install, Windows' keyboard layout (Settings › Time & language › Typing) matches the Mac's at the time of `create`; with an ISO keyboard (§ left of 1), § and the key left of Z type what they say in the app's screen window | | |
| Trackpad and mouse-wheel scrolling feel right in Edge and Explorer | | |
| Shut Down, Start, Restart and Pause/Resume work from the window and from the menu-bar menu | | |
| New Windows VM: a second VM can be created and starts installing | | |
| Quitting the app leaves running VMs running | | |
| Snapshots section: Take Snapshot, Restore… and Delete… work on a stopped VM | | |
| Clone… and Rename… work on a stopped VM | | |
| Settings…: processors, memory, disk size, window and a port forward save and apply on the next start | | |
| USB…: a device without a Mac driver (a development board, a USB-serial adapter) shows in the list; switching it on makes it appear in Windows' Device Manager, switching it off gives it back; unplugging and replugging while on brings it back to Windows | | |
| USB…: switching on a USB stick or keyboard fails or does nothing harmful (macOS keeps it); note what the log says | | |
| Settings…: Add Folder… and Read-only for a shared folder; it shows in Windows after a restart | | |
| The first time Windows opens Desktop, Documents or Downloads through "Mac Home", macOS asks whether `samba-dot-org-smbd` may access them (note what it asks and whether allowing it sticks) | | |

## 4. In Windows

| Check | How | Result |
| --- | --- | --- |
| Keyboard and mouse work, pointer not captured | use it | |
| TPM 2.0 present | Win+R → `tpm.msc` | |
| Secure Boot state: **On** with the app or preview download (they bring their own firmware); `perpctl doctor` says "Secure Boot with Microsoft's keys" | Win+R → `msinfo32` → "Secure Boot State" | |
| Quitting the app with Windows running asks Suspend / Shut Down / Keep Running / Cancel; Suspend saves it (Start carries on), Shut Down shuts Windows down cleanly, Keep Running leaves it running and the reopened app shows it; "Do this every time" sticks and Settings > General changes it | Command-Q in the app | |
| Memory given back under pressure: with Windows running, fill the Mac's memory (e.g. many browser tabs, or `memory_pressure -S -l warn` in Terminal) until Activity Monitor's Memory Pressure turns yellow; within half a minute `perpctl logs` says "memory: the Mac is short of memory", and `perpctl status` (and the app) say how much Windows gave back; once pressure is green for a minute it is taken back. Task Manager in Windows shows less memory meanwhile. **And the Mac really gets it:** `footprint -p $(pgrep -f qemu-system-aarch64)` (or the Memory column for qemu-system-aarch64 in Activity Monitor) drops by about what `perpctl status` says was given back. If it does not move, QEMU's way of freeing the pages (`madvise(MADV_DONTNEED)`, only a hint on macOS) is not enough: write down both numbers | Activity Monitor; `perpctl status`; `footprint` | unclear: under a real warning the engine asked Windows to keep 3 GiB of 4 (BALLOON_CHANGE 3221225472). QEMU's `footprint`: 3192 MB, but `phys_footprint` 7274 MB (twice the guest's memory, probably Hypervisor.framework's mapping counted too). Windows filled 2.5 GB then freed it: 3442 → 3449 MB after 90 s, so freed pages did not come back (free page reporting, the same discard path). `memory_pressure -S` needs root, so the balloon could not be inflated on demand |
| Sound plays (HD Audio inbox driver) | play a video / test sound | |
| Microphone (HD Audio input), with the app or preview download (their QEMU records; `perpctl doctor` says "Microphone: Windows records…"; Homebrew's QEMU only plays and `qemu.log` says "no microphone"): macOS asks for the microphone the first time Windows records, the level meter moves when you speak, and the Mac's orange dot shows only while recording. A VM suspended by an older build gets its microphone after the next Windows restart | Sound settings → Input → Test your microphone; Voice Recorder | |
| Network after installing NetKVM from the virtio-win disc | Device Manager → update driver | |
| QEMU in its sandbox, with the app or preview download (`qemu.log` in the VM's logs says "QEMU runs in its sandbox"): Windows starts and runs under Hypervisor.framework; sound plays and the microphone records (Settings → Microphone); a USB device passes through (`perpctl usb attach`); a shared folder opens in Explorer, files copy both ways, and a read-only one refuses writes (`smbd` and Samba's RPC server run in their own sandboxes too; Explorer lists the shares at `\\10.0.2.4`); suspend and resume work. If any fails, start again with `PERP_SANDBOX_QEMU=0` set for the engine to confirm the sandbox is the cause, and send `log show --last 10m --predicate 'sender == "Sandbox"'` | app; `perpctl usb` | mostly yes (12 Dec, 7313d27): starts under hvf, network, files both ways, read-only share refuses writes, `\\10.0.2.4` lists the shares, suspend and resume. Windows sees Speakers and Line In. Not tried: hearing the sound, recording, USB (nothing plugged in). No sandbox denials in the log |
| Windows can't reach the Mac's own services, with the app or preview download (`perpctl doctor` says "Windows can't reach services that listen only on this Mac's localhost"): on the Mac run `python3 -m http.server --bind 127.0.0.1 8000`; in Windows, Edge at `http://10.0.2.2:8000` fails to connect, while the internet and shared folders work. Then `perpctl set NAME --reach-mac on` (VM stopped; or Settings → "Windows can reach services on this Mac"), start it, and the page lists the folder | Edge; `perpctl set` | |
| Device Manager: devices with no driver | list each one | |
| x64 app runs under Prism | install e.g. 7-Zip x64 or Notepad++ x64 | |
| Windows Update works | Settings → Windows Update | |
| Activation with your key | Settings → System → Activation | |
| Display resolution options (expect fixed until Stage 2) | Display settings | |
| Shutdown from Start menu closes QEMU cleanly | | yes (`shutdown /s /t 0`: QEMU gone in 15 s) |
| Reboot works | | |

## 5. Rough performance

| Check | Result |
| --- | --- |
| Boot to login screen (seconds, stopwatch) | |
| Geekbench 6 CPU (ARM64 Windows build) single / multi | |
| Same Geekbench on macOS for comparison | |
| CrystalDiskMark sequential read / write | |
| Idle CPU of QEMU in Activity Monitor with Windows idle | |

## 6. Notes

Anything surprising, crashes, logs (`~/PerpendicularsSpike/qemu.log`,
`~/PerpendicularsSpike/tpm/swtpm.log`).
