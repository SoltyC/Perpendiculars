# Firmware bisect on the M4

Finds which EDK2 release made our UEFI firmware hang under
Hypervisor.framework. Our 202608 build stops at "Start boot option" on the
M4 (it never gets a timer interrupt); QEMU's own 202408 build boots. This
test boots our build of every release in between and reports which hang.
No Windows needed: each test boots the firmware into a UEFI shell and types
into it.

Takes up to about 30 minutes. A release that boots passes in about a
minute; one that hangs gives up after about 3 minutes.

## What you need

- The Mac with Apple silicon (the test needs Hypervisor.framework).
- A checkout of the repository with Rust (`cargo`). If `cargo` is
  missing: install it from https://rustup.rs.
- QEMU and swtpm: Homebrew's (`brew install qemu swtpm`), or the ones
  inside Perpendiculars.app (step 3).
- `mkfs.vfat`, `mmd` and `mcopy`, which the test uses to make the disk with
  the UEFI shell: `brew install dosfstools mtools`. Without them every
  release "fails another way" in 0 s.
- No Windows VM running, so the test has the memory it needs.

## 1. Update the checkout

```bash
cd ~/path/to/Perpendiculars
git pull origin claude/focused-archimedes-scg4h8
```

## 2. Download the firmware

1. On GitHub, open **Actions**, then the **Firmware bisect** run for
   commit **b90dd7c** (green tick; or any later green Firmware bisect run).
2. At the bottom of the run's page, under **Artifacts**, download
   **firmware-bisect** (about 14 MiB). Not the single
   `firmware-edk2-stable…` downloads.
3. Unzip it (Safari does this by itself). You get a `firmware-bisect`
   folder with one folder per release:

   ```
   firmware-bisect/
     firmware-edk2-stable202408/
     firmware-edk2-stable202411/
     ...
     firmware-edk2-stable202608/
   ```

   Each holds `perp-aarch64-code.fd`, `perp-aarch64-vars.fd`, `Shell.efi`
   and `VERSION`.

## 3. Only without Homebrew's QEMU and swtpm

Point the test at the app's own copies (change the path to where the app
is):

```bash
export PERP_QEMU=/Applications/Perpendiculars.app/Contents/Resources/qemu/bin/qemu-system-aarch64
export PERP_SWTPM=/Applications/Perpendiculars.app/Contents/Resources/qemu/bin/swtpm
```

Without Homebrew's QEMU there is no firmware beside it either, and the test
then skips (`FirmwareNotFound`). Name any of the downloaded ones; each
release still boots its own files:

```bash
export PERP_FIRMWARE_CODE=~/Downloads/firmware-bisect/firmware-edk2-stable202408/perp-aarch64-code.fd
export PERP_FIRMWARE_VARS=~/Downloads/firmware-bisect/firmware-edk2-stable202408/perp-aarch64-vars.fd
```

## 4. Run it

From the checkout:

```bash
tools/firmware/bisect-hvf.sh ~/Downloads/firmware-bisect
```

It builds the test once (a minute or two the first time), then prints one
line per release as it goes:

```
edk2-stable202408      boots (52 s)
edk2-stable202411      boots (49 s)
edk2-stable202502      HANGS (no shell prompt) (196 s)
...
```

(Example only: the real results are what we're after.)

## 5. Send the results

Paste the **Summary** it prints at the end; it is also saved in
`build/bisect-hvf/summary.txt`. Each release's full output is in
`build/bisect-hvf/<release>.log`, in case it's asked for.

## Reading the result

- **The first release that hangs right after one that boots** holds the
  change that broke it. The next step narrows it to one commit.
- **202408 hangs too:** the release isn't the cause. Our build options are
  (Secure Boot, TPM), since QEMU's own 202408 build has neither and boots.
- **Every release boots, 202608 included:** the hang depends on something
  this test doesn't do (Windows, the setup discs, more memory). Say so,
  and we'll make the test closer to a real start.
- **"fails another way":** look at that release's log in
  `build/bisect-hvf/`; send its last 40 lines.

## If something goes wrong

| What you see | What to do |
| --- | --- |
| `This needs an Apple silicon Mac` | Run it on the M4, not in a VM or under Rosetta. |
| `the test skipped instead of booting` | QEMU or swtpm wasn't found: install them with Homebrew, or do step 3. |
| `No firmware folders in …` | Give the folder that holds the `firmware-edk2-…` folders (unzip first). |
| `cargo: command not found` | Install Rust from https://rustup.rs, open a new Terminal, run again. |
| A macOS prompt about QEMU and the network or files | Allow it; the test makes a small temporary disk and needs nothing else. |
