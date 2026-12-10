# Firmware bisect on the M4

Finds which EDK2 change made our UEFI firmware hang under
Hypervisor.framework. Our 202608 build stops at "Start boot option" on the
M4 (it never gets a timer interrupt); QEMU's own 202408 build boots. No
Windows needed: each test boots the firmware into a UEFI shell and types
into it.

- **Round 1 (done, 11 December):** every release from 202408 to 202608.
  edk2-stable202411 boots, edk2-stable202502 and everything later hangs.
- **Round 2 (this one):** 19 builds of commits between those two releases,
  around the GIC, timer, CPU and MMU changes. With `--search` the script
  boots only about five of them (a binary search) and names the last that
  boots and the first that hangs. About 15 minutes.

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
git fetch origin claude/amazing-carson-umbij2
git checkout claude/amazing-carson-umbij2
```

## 2. Download the firmware

1. On GitHub, open **Actions**, then the latest green **Firmware
   bisect** run on branch `claude/amazing-carson-umbij2` (the first is run
   48652040198, for commit 743e456; its jobs show as
   "EDK2 {{ matrix.point }} {{ matrix.ref }} (000, edk2-stable202411)" and
   so on, a cosmetic slip in the job name; round 1 runs have jobs named by
   release only).
2. At the bottom of the run's page, under **Artifacts**, download
   **firmware-bisect** (about 30 MiB). Not the single `firmware-…`
   downloads.
3. Unzip it (Safari does this by itself). You get a `firmware-bisect`
   folder with one folder per build, in history order:

   ```
   firmware-bisect/
     firmware-000-edk2-stable202411/
     firmware-029-ae8ab7190cb86b95455328870eb747f50a9bf291/
     ...
     firmware-439-edk2-stable202502/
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
export PERP_FIRMWARE_CODE=~/Downloads/firmware-bisect/firmware-000-edk2-stable202411/perp-aarch64-code.fd
export PERP_FIRMWARE_VARS=~/Downloads/firmware-bisect/firmware-000-edk2-stable202411/perp-aarch64-vars.fd
```

## 4. Run it

From the checkout:

```bash
tools/firmware/bisect-hvf.sh --search ~/Downloads/firmware-bisect
```

It builds the test once (a minute or two the first time), then prints one
line per build it boots as it goes, and ends with the pair that matters:

```
000-edk2-stable202411                                boots (49 s)
439-edk2-stable202502                                HANGS (no shell prompt) (196 s)
301-2d2642f4832ebc45cb7d5ba9430b933d953b94f2         boots (51 s)
...
Last that boots:  firmware-377-fb7497cbf9dc6c1b20976dd0abe724166c463a56
First that hangs: firmware-378-387fcf4fa19cd0f90363683d492b5b6fb31c0844
```

(Example only: the real results are what we're after.) Without `--search`
it boots every build, which takes about an hour.

## 5. Send the results

Paste the **Last that boots / First that hangs** lines and the
**Summary** it prints at the end; the summary is also saved in
`build/bisect-hvf/summary.txt`. Each build's full output is in
`build/bisect-hvf/<build>.log`, in case it's asked for.

## Reading the result

- **Two neighbouring numbers (for example 377 and 378):** that one commit
  is the cause.
- **A gap (for example 299 and 301, or 029 and 062):** the cause is one of
  the commits in between; the next round builds those.
- **"The first build must boot":** 202411 hung this time, though it booted
  in round 1. Run it again; if it still hangs, send its log.
- **"fails another way":** the search skips that build and goes on. Send
  the last 40 lines of its log in `build/bisect-hvf/`.

## If something goes wrong

| What you see | What to do |
| --- | --- |
| `This needs an Apple silicon Mac` | Run it on the M4, not in a VM or under Rosetta. |
| `the test skipped instead of booting` | QEMU or swtpm wasn't found: install them with Homebrew, or do step 3. |
| `No firmware folders in …` | Give the folder that holds the `firmware-000-…` folders (unzip first). |
| `cargo: command not found` | Install Rust from https://rustup.rs, open a new Terminal, run again. |
| A macOS prompt about QEMU and the network or files | Allow it; the test makes a small temporary disk and needs nothing else. |
