# Stage 0 results: M4 MacBook Air, macOS 27.0

Mac16,12, Apple M4 (4P + 6E), 16 GB, macOS 27.0 (26A428). Tested 2026-12-10.

## 0. Before you start

- [x] Xcode command-line tools (full Xcode installed)
- [x] Homebrew installed
- [ ] About 80 GB free disk: 11 GB free at first, 46 GB for the second
      session (doctor: "only 45.2 GiB free; Windows needs about 64 GiB").
      Not enough: see finding 7.
- [x] Windows 11 ARM64 ISO: `Windows11_Client_arm64_en-us_26300_9457.iso`
- [x] virtio-win ISO: `virtio-win-0.1.302.iso`

## 1. Capability probe

```bash
./tools/perp-probe/build.sh && ./tools/perp-probe/build/perp-probe
```

- [x] Full output:

```
== Host ==
CPU                                Apple M4
Model                              Mac16,12
macOS                              27.0
Build                              26A428
Memory                             16 GB
Performance cores                  4
Efficiency cores                   6
Page size (bytes)                  16384
Hypervisor support (kern.hv_support) 1

== CPU features (hw.optional.arm.*) ==
FEAT_LSE                           yes
FEAT_LSE2                          yes
FEAT_CRC32                         yes
FEAT_SHA256                        yes
FEAT_SHA512                        yes
FEAT_SHA3                          yes
FEAT_AES                           yes
FEAT_PMULL                         yes
FEAT_DotProd                       yes
FEAT_FP16                          yes
FEAT_FHM                           yes
FEAT_BF16                          yes
FEAT_I8MM                          yes
FEAT_RDM                           yes
FEAT_JSCVT                         yes
FEAT_FCMA                          yes
FEAT_LRCPC                         yes
FEAT_LRCPC2                        yes
FEAT_DPB                           yes
FEAT_DPB2                          yes
FEAT_BTI                           yes
FEAT_SB                            yes
FEAT_SSBS                          no
FEAT_ECV                           yes
FEAT_AFP                           yes
FEAT_RPRES                         yes
FEAT_EBF16                         no
FEAT_SME                           yes
FEAT_SME2                          yes

== Hypervisor.framework ==
Max IPA size                       40 bits (1024 GB guest address space)
Default IPA size                   36 bits
Nested virtualization (EL2)        yes
In-kernel GICv3 (hv_gic_create)    available

== Guest-visible CPU ID registers ==
hv_vm_create                       ok
hv_vcpu_create                     ok
  guest ID_AA64PFR0_EL1              0x1101000010110011
  guest ID_AA64PFR1_EL1              0x0000000202000001
  guest ID_AA64ISAR0_EL1             0x0221100110212120
  guest ID_AA64ISAR1_EL1             0x0010111110211502
  guest ID_AA64MMFR0_EL1             0x000010000f100022
  guest ID_AA64MMFR1_EL1             0x0000100011312000
  guest ID_AA64MMFR2_EL1             0x1001001102001011
  guest ID_AA64DFR0_EL1              0x0000000010305006
```

## 2. Driver audit

```bash
./spikes/stage0/audit-virtio-win.sh ~/Downloads/virtio-win-0.1.302.iso
```

- [x] All seven required drivers (NetKVM, vioserial, Balloon, viorng, viostor,
      viogpudo, viofs) have ARM64 Windows 11 builds.

```
Driver         Win11    ARM64 .inf files
------         -----    ----------------
amd64          -        no ARM64 build
Balloon        yes      balloon.inf
cert           -        no ARM64 build
data           -        no ARM64 build
debug          -        no ARM64 build
fwcfg          -        no ARM64 build
guest-agent    -        no ARM64 build
i386           -        no ARM64 build
NetKVM         yes      netkvm.inf
pvpanic        yes      pvpanic.inf
qemufwcfg      -        no ARM64 build
qemupciserial  -        no ARM64 build
qxl            -        no ARM64 build
qxldod         -        no ARM64 build
smbus          -        no ARM64 build
sriov          -        no ARM64 build
viofs          yes      viofs.inf
viogpudo       yes      viogpudo.inf
vioinput       yes      vioinput.inf
viomem         yes      viomem.inf
viorng         yes      viorng.inf
vioscsi        yes      vioscsi.inf
vioserial      yes      vioser.inf
viosock        yes      viosock.inf
viostor        yes      viostor.inf
```

## 3b. Unattended install with perpctl (second session, 10 December)

Run with the `perpendiculars-preview` download from CI run 48494952176
(ab404ad): bundled QEMU 11.1.3, swtpm, Samba, our EDK2 202608 firmware and
the guest tools. `perpctl` and `perp-engine` were then rebuilt locally with
the fixes below. VM: 4 vCPUs, 5 GiB, 128 GiB NVMe, `--no-password`,
`--qemu-window`.

| Check | Result | Notes |
| --- | --- | --- |
| `perpctl doctor` ends with "Ready to run Windows VMs." | yes | one note: free space 45.2 GiB, wants 64 |
| `perpctl info` shows hvf and finds QEMU, swtpm, firmware | yes | all from the preview folder; "secure boot: Microsoft keys enrolled" |
| `create` accepts the ISO and lists the drivers it found | yes | all 7: NetKVM, vioserial, Balloon, viorng, viostor, viogpudo, viofs |
| QEMU starts under HVF | **no → fixed** | finding 1: aborts on `tpm-tis-device` |
| Our firmware boots the installer under HVF | **no, open** | finding 2: hangs at "Start boot option" |
| Installer starts without pressing a key | **no → fixed** | finding 3: the prompt never reaches serial |
| No questions during setup | **no** | language page (finding 4, fixed); product-key page (finding 5, open); "must support Secure Boot" (finding 2) |
| Install finishes, reaches the desktop | yes | with the stock firmware and the Secure Boot bypass (see below); about 25 min, three restarts, 12.4 GiB used |
| Logs in by itself once, then the setup script runs | yes | 21:48:52–21:50:33; drivers added, tools copied |
| *tools*: guest tools connected | **no → fixed, untested** | finding 6: `VCRUNTIME140.dll` missing |
| Computer name, language, keyboard, time zone | partly | dates show 10/12/2026 (en-AU formats); time zone not checked |
| Network works straight away | unclear | NetKVM is bound to the device (setup log), but the tray icon looked disconnected; not checked |
| `perpctl screenshot` saves a PNG | **no** | finding 8: writes `.ppm` even with `-o x.png` |
| Typing and clicking through the engine's `input` API | yes | slow to show (several seconds) once Windows was busy |
| Rest of 3b, 3c, 4, 5 | not run | stopped by finding 7 (Mac out of disk) |

How the install was finally run (test only, nothing committed): QEMU's
stock `edk2-aarch64-code.fd` (edk2-stable202408, from Homebrew's 11.1.4
bottle; TPM yes, Secure Boot no) in place of ours, the Microsoft-keys vars
unchanged, and `reg add HKLM\SYSTEM\Setup\LabConfig /v BypassSecureBootCheck
/t REG_DWORD /d 1` added to this VM's setup disc by hand. "I don't have a
product key" was clicked through the engine's input API.

### Findings

1. **QEMU aborts at start under HVF (fixed in the engine).**
   `-device tpm-tis-device,tpmdev=tpm0: Error: ret = HV_BAD_ARGUMENT (... accel/hvf/hvf-all.c:123)`.
   The TPM's 1 KiB `tpm-ppi` RAM region isn't page aligned; QEMU 11's
   `hvf_set_phys_mem` then calls `hv_vm_unmap` on it and asserts. Same
   code on QEMU master (worth reporting upstream). The engine now passes
   `ppi=off` (and `boot-windows.sh`); Windows loses only asking the
   firmware to clear the TPM. Reproduced and confirmed by hand with the
   bundled QEMU: `ppi=on` aborts, `ppi=off` boots.
2. **Our EDK2 202608 firmware hangs under HVF (open, blocks Secure Boot).**
   It shows the logo and "Start boot option" and stays there; the serial
   log stops after the screen clears. The same firmware boots the ISO
   under TCG. Ruled out one at a time with QEMU run by hand: the TPM (none),
   USB (ISO on virtio-blk, no xHCI), the in-kernel vGIC
   (`-accel hvf,kernel-irqchip=off`), Secure Boot (blank vars). QEMU's
   stock firmware (edk2-stable202408) with the same QEMU and devices boots
   fine. The vCPU sits in `ArmCpuDxe`'s `wfi; ret` (idle wait), and with
   QEMU's GIC (`kernel-irqchip=off`) **no interrupt is ever injected**
   (stock firmware: about 240 a second): our firmware never gets a timer
   tick under HVF. No unhandled system registers or unknown calls are
   trapped except SMCCC_VERSION and TRNG_VERSION. A plain HVF guest reads
   `ID_AA64PFR2_EL1 = 0` (so not the new GICv5 detection, unless QEMU
   changes it). Next: bisect EDK2 stable tags between 202408 and 202608 on
   the M4 (CI builds the firmware), or boot a DEBUG build to see what
   TimerDxe and ArmGicDxe do.
3. **The installer's key prompt never reaches the serial console (fixed).**
   Windows 11 ARM64's loader draws "Press any key to boot from CD or DVD"
   on the screen only (same with both firmwares), so the engine never
   pressed a key and the loader timed out. The engine now also presses
   Enter (12 times, every 0.5 s) when the firmware logs `BdsDxe: starting
   Boot...` during the first boot. Worked: Setup started by itself.
4. **Setup stopped on "Select language settings" (fixed).** The answer
   file asked for display language `en-AU` (the Mac's locale); Windows has
   no such display language and the ISO carries only `en-US`. `create` now
   takes the display language from the ISO's `sources/lang.ini` (same
   language first, e.g. en-AU → en-GB or en-US) and keeps the Mac's
   locale for formats and keyboard; it prints "language: Windows in en-US,
   formats en-AU, keyboard en-AU". The page no longer appeared.
5. **Product key page without a key (open, owner's decision).** With an
   empty `<ProductKey>` and `WillShowUI=OnError`, this Setup (build 26300)
   asks for a key. Usual fix: Microsoft's generic install key for the
   chosen edition (installs only, never activates); the handoff says never
   to ship keys, so it's not done.
6. **Guest tools can't start on a fresh Windows (fixed, needs CI).**
   System event log: "perp-service.exe - System Error: The code execution
   cannot proceed because VCRUNTIME140.dll was not found" (and the same
   for perp-agent.exe); both import it (`objdump -p`). So the service was
   never registered and nothing guest-side could work. New
   `.cargo/config.toml` links the C runtime statically
   (`+crt-static`) for MSVC targets; CI's Windows job will show whether
   the imports are gone. Worth a CI check on the import table.
7. **The Mac ran out of disk; QEMU used 10 GB for a 5 GiB VM (open).**
   About 70 minutes in, with the Mac asleep for part of it, QEMU stopped
   answering QMP. `top` showed QEMU's footprint at 10 GB, swap at 31 GB
   (full) and 302 MB left on the disk. Stopping the VM brought swap back
   to 3.9 GB and the disk to 20 GB free. Either a leak in QEMU or the
   engine, or guest RAM counted twice; next run should log QEMU's
   footprint over time (`footprint` or `vmmap --summary`). `perpctl doctor`
   should probably refuse below the needed space, not just note it.
8. **`perpctl screenshot` writes PPM (open).** Our QEMU build has no PNG
   support, so `-o shot.png` saves `shot.ppm`. perpctl could convert it
   (or say so).
9. **Microphone (note).** `qemu.log` repeats `audio: Can not open 'adc'
   (no host audio driver)`: probably macOS microphone permission for
   qemu-system-aarch64 started from Terminal. Not checked in Windows.
10. **Partitions (note).** Windows Setup put a 900 MB Windows Recovery
    partition **after** C: (EFI, MSR, C:, Recovery), although the answer
    file makes C: the last partition. Growing the disk can't extend C:
    with that layout; check `perpctl set --disk` on a real install.

## 3c. The app

Not run.

## 4. In Windows

Not run (Secure Boot state would be Off with the stock firmware).

## 5. Rough performance

| Check | Result |
| --- | --- |
| Install, start to desktop (stock firmware, NVMe, 4 vCPUs) | about 25 min |
| Rest | not run |

## 6. Notes

- `hdiutil attach -nomount -imagekey diskimage-class=CRawDiskImage
  disk.img` plus `diskutil mount readOnly` reads a stopped VM's C: on macOS
  27 (`mount -t ntfs` no longer works): handy for setup logs and event
  logs when the guest tools are down.
- Typing through the engine works but needs about 0.1 s between keys;
  faster keys were dropped while Windows was busy.
