// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Builds the QEMU command line for a VM.
//!
//! The virtual hardware follows docs/ARCHITECTURE.md §5 and is chosen so that
//! Windows 11 ARM64 installs with its inbox drivers alone: NVMe disk, xHCI
//! with USB keyboard, tablet and mass storage, ramfb display, HD Audio, TPM.
//! virtio devices (network, agent channel, balloon, rng) work once the
//! drivers from the setup disc are installed.

use std::path::{Path, PathBuf};

use perp_vm::RuntimePaths;
use perp_vm::config::{
    DiskInterface, DisplayAdapter, DisplayConfig, DisplayMode, MediaKind, NetworkMode, Protocol,
    ScreenSize, VmConfig,
};

use crate::platform::Platform;

/// Name of the virtio-serial port the guest agent opens.
pub const AGENT_PORT_NAME: &str = "org.perpendiculars.agent.0";
/// QEMU device id of that port, as reported in `VSERPORT_CHANGE` events.
pub const AGENT_PORT_ID: &str = "agentport";

/// Everything needed to build a command line, already resolved to paths.
#[derive(Debug, Clone)]
pub struct LaunchSpec<'a> {
    pub config: &'a VmConfig,
    pub disk: PathBuf,
    pub nvram: PathBuf,
    pub firmware_code: PathBuf,
    pub media: Vec<(MediaKind, PathBuf)>,
    pub runtime: &'a RuntimePaths,
    pub serial_log: PathBuf,
    pub platform: &'a Platform,
    /// Extra `guestfwd=` rules for the user-mode network (shared folders).
    pub guestfwd: Vec<String>,
    /// Waits for a saved state instead of booting (`-incoming defer`); see
    /// [`crate::QemuVm::restore`].
    pub incoming: bool,
    /// QEMU's (major, minor) version, when known.
    pub qemu_version: Option<(u32, u32)>,
}

/// QEMU 11.1 gave `tpm-tis-device` a PPI region (and its `ppi` option).
const TPM_PPI_SINCE: (u32, u32) = (11, 1);

/// Escapes a value for a QEMU `key=value,...` option (commas are doubled).
pub fn esc(value: &str) -> String {
    value.replace(',', ",,")
}

fn p(path: &Path) -> String {
    esc(&path.to_string_lossy())
}

pub fn build(spec: &LaunchSpec<'_>) -> Vec<String> {
    let cfg = spec.config;
    let accel = spec.platform.accelerator;
    let short_id = cfg.short_id();
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    // Machine, CPU, memory, identity.
    push(&["-name", &format!("{},debug-threads=on", esc(&cfg.name))]);
    push(&["-uuid", &cfg.id.to_string()]);
    push(&["-machine", "virt,gic-version=3"]);
    push(&["-accel", accel.qemu_accel()]);
    push(&["-cpu", accel.qemu_cpu()]);
    push(&["-smp", &cfg.cpu.count.to_string()]);
    push(&["-m", &format!("{}M", cfg.memory_mib)]);
    push(&["-nodefaults", "-no-user-config"]);
    // A stable SMBIOS identity keeps Windows activation tied to this VM.
    push(&[
        "-smbios",
        &format!(
            "type=1,manufacturer=Perpendiculars,product=Perpendiculars Virtual Machine,version=1,serial=PERP-{short_id},uuid={}",
            cfg.id
        ),
    ]);

    // UEFI firmware: shared read-only code, per-VM variables.
    push(&[
        "-drive",
        &format!(
            "if=pflash,format=raw,unit=0,readonly=on,file={}",
            p(&spec.firmware_code)
        ),
    ]);
    push(&[
        "-drive",
        &format!("if=pflash,format=raw,unit=1,file={}", p(&spec.nvram)),
    ]);

    // TPM 2.0 through swtpm.
    if cfg.tpm {
        push(&[
            "-chardev",
            &format!("socket,id=tpmchr,path={}", p(&spec.runtime.tpm_socket)),
        ]);
        push(&["-tpmdev", "emulator,id=tpm0,chardev=tpmchr"]);
        // No PPI: its 1 KiB RAM region isn't page aligned, and QEMU 11's HVF
        // aborts unmapping it (HV_BAD_ARGUMENT). Windows only loses asking
        // the firmware to clear the TPM at the next boot. Older QEMU has
        // neither the region nor the option.
        let has_ppi = spec.qemu_version.is_some_and(|v| v >= TPM_PPI_SINCE);
        let ppi = if has_ppi { ",ppi=off" } else { "" };
        push(&["-device", &format!("tpm-tis-device,tpmdev=tpm0{ppi}")]);
    }

    // Boot disk.
    push(&[
        "-drive",
        &format!(
            "if=none,id=disk0,file={},format=raw,cache=writeback,discard=unmap,detect-zeroes=unmap",
            p(&spec.disk)
        ),
    ]);
    match cfg.disk.interface {
        DiskInterface::Nvme => push(&[
            "-device",
            &format!("nvme,drive=disk0,serial=PERP{},bootindex=0", &short_id[..8]),
        ]),
        DiskInterface::VirtioBlk => push(&["-device", "virtio-blk-pci,drive=disk0,bootindex=0"]),
    }

    // USB: keyboard, absolute pointer (no mouse capture), removable media.
    push(&["-device", "qemu-xhci,id=xhci"]);
    push(&["-device", "usb-kbd,bus=xhci.0"]);
    push(&["-device", "usb-tablet,bus=xhci.0"]);
    for (i, (kind, path)) in spec.media.iter().enumerate() {
        push(&[
            "-drive",
            &format!(
                "if=none,id=media{i},file={},format=raw,media=cdrom,readonly=on",
                p(path)
            ),
        ]);
        // The empty disk is tried first, then the installer; after Windows is
        // installed the disk boots and the installer is never reached.
        let boot = if *kind == MediaKind::Installer {
            ",bootindex=1"
        } else {
            ""
        };
        push(&[
            "-device",
            &format!("usb-storage,bus=xhci.0,drive=media{i},removable=on{boot}"),
        ]);
    }

    // Display: boot framebuffer (Microsoft Basic Display Adapter in
    // Windows), unless the VM uses virtio-gpu (added at the end, below).
    if cfg.display.adapter == DisplayAdapter::Ramfb {
        push(&["-device", "ramfb"]);
    }
    match cfg.display.mode {
        DisplayMode::QemuWindow => push(&["-display", spec.platform.window_display]),
        // The app shows the screen (through VNC below), or nothing does.
        DisplayMode::Window | DisplayMode::Headless => push(&["-display", "none"]),
    }
    // The screen for the app, through the engine: VNC on a private socket.
    push(&["-vnc", &format!("unix:{}", p(&spec.runtime.display_socket))]);

    // Audio through Intel HD Audio (inbox driver).
    let microphone = cfg.audio.input && spec.platform.audio_input;
    if cfg.audio.output || microphone {
        push(&[
            "-audiodev",
            &format!("{},id=snd0", spec.platform.audio_driver),
        ]);
        push(&["-device", "intel-hda,id=hda"]);
        // A microphone only where the driver records (see Platform).
        let codec = if microphone {
            "hda-duplex"
        } else {
            "hda-output"
        };
        push(&["-device", &format!("{codec},bus=hda.0,audiodev=snd0")]);
    }

    // Network: NAT inside QEMU; forwarded ports listen on localhost only.
    // Windows reaches the Mac's own localhost (through 10.0.2.2) only when
    // the VM allows it and this QEMU can say no (see Platform).
    if cfg.network.mode == NetworkMode::UserNat {
        let mut netdev = "user,id=net0".to_string();
        if !cfg.network.reach_mac && spec.platform.block_host_loopback {
            netdev.push_str(",host-loopback=off");
        }
        for f in &cfg.network.port_forwards {
            let proto = match f.protocol {
                Protocol::Tcp => "tcp",
                Protocol::Udp => "udp",
            };
            netdev.push_str(&format!(
                ",hostfwd={proto}:127.0.0.1:{}-:{}",
                f.host_port, f.guest_port
            ));
        }
        for g in &spec.guestfwd {
            netdev.push_str(&format!(",guestfwd={g}"));
        }
        push(&["-netdev", &netdev]);
        push(&[
            "-device",
            &format!(
                "virtio-net-pci,netdev=net0,mac={},romfile=",
                cfg.mac_address()
            ),
        ]);
    }

    // Guest agent channel, memory balloon, entropy.
    push(&["-device", "virtio-serial-pci,id=vser0"]);
    push(&[
        "-chardev",
        &format!(
            "socket,id=agent0,path={},server=on,wait=off",
            p(&spec.runtime.agent_socket)
        ),
    ]);
    push(&[
        "-device",
        &format!(
            "virtserialport,bus=vser0.0,chardev=agent0,id={AGENT_PORT_ID},name={AGENT_PORT_NAME}"
        ),
    ]);
    push(&["-device", "virtio-balloon-pci,free-page-reporting=on"]);
    push(&["-device", "virtio-rng-pci"]);

    // Clock, serial console log (firmware output), control socket.
    push(&["-rtc", "base=localtime"]);
    push(&[
        "-chardev",
        &format!("file,id=serial0,path={}", p(&spec.serial_log)),
    ]);
    push(&["-serial", "chardev:serial0"]);
    push(&[
        "-qmp",
        &format!("unix:{},server=on,wait=off", p(&spec.runtime.qmp_socket)),
    ]);
    // A resizable display: QEMU passes the window's size (from the engine's
    // VNC client) to Windows' viogpudo. Late on the command line, so that it
    // takes no PCI slot another device had.
    if cfg.display.adapter == DisplayAdapter::VirtioGpu {
        push(&["-device", &virtio_gpu_device(&cfg.display)]);
    }
    // Moving to the virtio disk: an empty virtio disk, so Windows installs
    // viostor (as a boot driver) for it. Last, so that every other device
    // keeps its PCI slot and Windows sees no new network adapter.
    if cfg.disk.switch_to_virtio && cfg.disk.interface == DiskInterface::Nvme {
        push(&["-blockdev", VIRTIO_PREP_BLOCKDEV]);
        push(&["-device", VIRTIO_PREP_DEVICE]);
    }
    if spec.incoming {
        push(&["-incoming", "defer"]);
    }
    a
}

/// The resizable display, at the size Windows starts at until the
/// window's size arrives.
fn virtio_gpu_device(display: &DisplayConfig) -> String {
    let ScreenSize { width, height } = display.start_size.unwrap_or(DEFAULT_GPU_SIZE);
    format!("virtio-gpu-pci,id=gpu0,xres={width},yres={height}")
}

const DEFAULT_GPU_SIZE: ScreenSize = ScreenSize {
    width: 1280,
    height: 800,
};

/// A 64 MiB disk of zeros that needs no file (QEMU's null driver).
const VIRTIO_PREP_BLOCKDEV: &str = "null-co,node-name=virtio-prep,size=67108864,read-zeroes=on";
const VIRTIO_PREP_DEVICE: &str = "virtio-blk-pci,drive=virtio-prep,serial=PERP-VIRTIO-PREP";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Accelerator;
    use perp_vm::HostInfo;
    use perp_vm::config::{PortForward, VmOptions};
    use perp_vm::size::GIB;

    fn config() -> VmConfig {
        let host = HostInfo {
            chip: "Test".into(),
            performance_cores: 4,
            efficiency_cores: 6,
            total_cores: 10,
            memory_bytes: 16 * GIB,
        };
        VmConfig::new_windows("Windows 11", &host, &VmOptions::default()).unwrap()
    }

    fn platform() -> Platform {
        Platform {
            accelerator: Accelerator::Hvf,
            window_display: "cocoa",
            audio_driver: "coreaudio",
            audio_input: true,
            block_host_loopback: false,
            guestfwd_unix: false,
        }
    }

    fn build_for(cfg: &VmConfig, media: Vec<(MediaKind, PathBuf)>) -> Vec<String> {
        build_with(cfg, media, vec![])
    }

    fn build_with(
        cfg: &VmConfig,
        media: Vec<(MediaKind, PathBuf)>,
        guestfwd: Vec<String>,
    ) -> Vec<String> {
        build_on(&platform(), cfg, media, guestfwd)
    }

    fn build_on(
        platform: &Platform,
        cfg: &VmConfig,
        media: Vec<(MediaKind, PathBuf)>,
        guestfwd: Vec<String>,
    ) -> Vec<String> {
        let runtime = RuntimePaths::under("/tmp/perp/abc".into());
        build(&LaunchSpec {
            config: cfg,
            disk: "/VMs/Windows 11.perpvm/disk.img".into(),
            nvram: "/VMs/Windows 11.perpvm/nvram.fd".into(),
            firmware_code: "/fw/code.fd".into(),
            media,
            runtime: &runtime,
            serial_log: "/VMs/Windows 11.perpvm/logs/serial.log".into(),
            platform,
            guestfwd,
            incoming: false,
            qemu_version: Some((11, 1)),
        })
    }

    /// Value following `flag` each time it appears.
    fn values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn windows_platform_on_hvf() {
        let cfg = config();
        let args = build_for(&cfg, vec![]);
        assert_eq!(values(&args, "-accel"), ["hvf"]);
        assert_eq!(values(&args, "-cpu"), ["host"]);
        assert_eq!(values(&args, "-smp"), ["4"]);
        assert_eq!(values(&args, "-m"), ["5120M"]);
        // The app shows the screen; QEMU's window only when asked for.
        assert_eq!(values(&args, "-display"), ["none"]);
        let mut qemu_window = cfg.clone();
        qemu_window.display.mode = DisplayMode::QemuWindow;
        assert_eq!(
            values(&build_for(&qemu_window, vec![]), "-display"),
            ["cocoa"]
        );
        // The app's screen: VNC on the private runtime socket only.
        let vnc = values(&args, "-vnc");
        assert_eq!(vnc.len(), 1);
        assert!(
            vnc[0].starts_with("unix:") && vnc[0].ends_with("/display.sock"),
            "{vnc:?}"
        );
        let devices = values(&args, "-device");
        for needed in [
            "qemu-xhci,id=xhci",
            "usb-kbd,bus=xhci.0",
            "usb-tablet,bus=xhci.0",
            "ramfb",
            "tpm-tis-device,tpmdev=tpm0,ppi=off",
        ] {
            assert!(devices.contains(&needed), "missing {needed}: {devices:?}");
        }
        assert!(
            devices
                .iter()
                .any(|d| d.starts_with("nvme,drive=disk0,") && d.ends_with("bootindex=0"))
        );
        assert!(devices.iter().any(|d| d.contains(AGENT_PORT_NAME)));
        assert!(devices.iter().any(|d| *d
            == format!(
                "virtio-net-pci,netdev=net0,mac={},romfile=",
                cfg.mac_address()
            )));
        assert!(values(&args, "-uuid") == [cfg.id.to_string()]);
        assert!(values(&args, "-qmp")[0].starts_with("unix:/tmp/perp/abc/qmp.sock,"));
        assert!(!args.iter().any(|a| a == "-incoming"));
        assert!(args.contains(&"-nodefaults".to_string()));
    }

    #[test]
    fn installer_boots_after_disk() {
        let cfg = config();
        let args = build_for(
            &cfg,
            vec![
                (MediaKind::Installer, "/isos/win.iso".into()),
                (MediaKind::Setup, "/VMs/x/setup.iso".into()),
            ],
        );
        let devices = values(&args, "-device");
        assert!(devices.contains(&"usb-storage,bus=xhci.0,drive=media0,removable=on,bootindex=1"));
        assert!(devices.contains(&"usb-storage,bus=xhci.0,drive=media1,removable=on"));
        let drives = values(&args, "-drive");
        assert!(
            drives
                .iter()
                .any(|d| d.contains("file=/isos/win.iso,") && d.contains("readonly=on"))
        );
    }

    #[test]
    fn options_are_escaped() {
        assert_eq!(esc("a,b,,c"), "a,,b,,,,c");
        let mut cfg = config();
        cfg.name = "odd,name".into();
        let args = build_for(
            &cfg,
            vec![(MediaKind::Installer, "/my,isos/win.iso".into())],
        );
        assert_eq!(values(&args, "-name"), ["odd,,name,debug-threads=on"]);
        assert!(
            values(&args, "-drive")
                .iter()
                .any(|d| d.contains("file=/my,,isos/win.iso,"))
        );
    }

    #[test]
    fn headless_no_audio_no_tpm_virtio_disk_and_forwards() {
        let mut cfg = config();
        cfg.display.mode = DisplayMode::Headless;
        cfg.audio.output = false;
        cfg.audio.input = false;
        cfg.tpm = false;
        cfg.disk.interface = DiskInterface::VirtioBlk;
        cfg.network.port_forwards.push(PortForward {
            protocol: Protocol::Tcp,
            host_port: 3389,
            guest_port: 3389,
        });
        let args = build_for(&cfg, vec![]);
        assert_eq!(values(&args, "-display"), ["none"]);
        assert!(values(&args, "-audiodev").is_empty());
        assert!(values(&args, "-tpmdev").is_empty());
        assert!(values(&args, "-device").contains(&"virtio-blk-pci,drive=disk0,bootindex=0"));
        assert_eq!(
            values(&args, "-netdev"),
            ["user,id=net0,hostfwd=tcp:127.0.0.1:3389-:3389"]
        );
    }

    #[test]
    fn a_microphone_only_where_the_audio_driver_records() {
        let cfg = config();
        let devices = |audio_input: bool, cfg: &VmConfig| {
            let runtime = RuntimePaths::under("/tmp/perp/abc".into());
            let platform = Platform {
                audio_input,
                ..platform()
            };
            let args = build(&LaunchSpec {
                config: cfg,
                disk: "/vm/disk.img".into(),
                nvram: "/vm/nvram.fd".into(),
                firmware_code: "/fw/code.fd".into(),
                media: vec![],
                runtime: &runtime,
                serial_log: "/vm/logs/serial.log".into(),
                platform: &platform,
                guestfwd: vec![],
                incoming: false,
                qemu_version: Some((11, 1)),
            });
            values(&args, "-device")
                .into_iter()
                .filter(|d| d.starts_with("hda-"))
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(devices(true, &cfg), ["hda-duplex,bus=hda.0,audiodev=snd0"]);
        // QEMU's own CoreAudio (Homebrew's build): sound plays, no microphone.
        assert_eq!(devices(false, &cfg), ["hda-output,bus=hda.0,audiodev=snd0"]);
        // Sound off and no microphone to give: no sound device at all.
        let mut quiet = config();
        quiet.audio.output = false;
        assert!(devices(false, &quiet).is_empty());
    }

    #[test]
    fn shared_folders_reach_the_guest_only() {
        let cfg = config();
        let args = build_with(
            &cfg,
            vec![],
            vec!["tcp:10.0.2.4:445-cmd:/run/perp/abc/smb/smbd.sh".into()],
        );
        assert_eq!(
            values(&args, "-netdev"),
            ["user,id=net0,guestfwd=tcp:10.0.2.4:445-cmd:/run/perp/abc/smb/smbd.sh"]
        );
    }

    #[test]
    fn windows_stays_off_the_macs_localhost_unless_allowed() {
        let mut cfg = config();
        let ours = Platform {
            block_host_loopback: true,
            guestfwd_unix: false,
            ..platform()
        };
        let netdev = |p: &Platform, cfg: &VmConfig| {
            let args = build_on(p, cfg, vec![], vec![]);
            values(&args, "-netdev")
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(netdev(&ours, &cfg), ["user,id=net0,host-loopback=off"]);
        // A QEMU without the option (Homebrew's) would refuse to start.
        assert_eq!(netdev(&platform(), &cfg), ["user,id=net0"]);
        cfg.network.reach_mac = true;
        assert_eq!(netdev(&ours, &cfg), ["user,id=net0"]);
    }

    #[test]
    fn switching_to_virtio_adds_an_empty_virtio_disk_last() {
        let mut cfg = config();
        let plain = build_for(&cfg, vec![]);
        assert!(values(&plain, "-blockdev").is_empty());

        cfg.disk.switch_to_virtio = true;
        let args = build_for(&cfg, vec![]);
        assert_eq!(values(&args, "-blockdev"), [VIRTIO_PREP_BLOCKDEV]);
        // Still booting from NVMe; the extra disk comes after every other
        // device, so none of them moves.
        let devices = values(&args, "-device");
        assert!(
            devices.iter().any(|d| d.starts_with("nvme,drive=disk0")),
            "{devices:?}"
        );
        assert_eq!(*devices.last().unwrap(), VIRTIO_PREP_DEVICE);
        assert_eq!(
            &devices[..devices.len() - 1],
            &values(&plain, "-device")[..]
        );

        // Once switched, the boot disk is virtio and the extra one is gone.
        cfg.disk.interface = DiskInterface::VirtioBlk;
        let args = build_for(&cfg, vec![]);
        assert!(values(&args, "-blockdev").is_empty());
    }

    #[test]
    fn a_resizable_display_replaces_ramfb_without_moving_devices() {
        let mut cfg = config();
        let ramfb = build_for(&cfg, vec![]);
        assert!(values(&ramfb, "-device").contains(&"ramfb"));

        cfg.display.adapter = DisplayAdapter::VirtioGpu;
        let gpu = build_for(&cfg, vec![]);
        let devices = values(&gpu, "-device");
        assert!(!devices.contains(&"ramfb"));
        assert_eq!(*devices.last().unwrap(), virtio_gpu_device(&cfg.display));
        // Every PCI device before it is where it was (ramfb is not PCI).
        let before: Vec<&str> = values(&ramfb, "-device")
            .into_iter()
            .filter(|d| *d != "ramfb")
            .collect();
        assert_eq!(&devices[..devices.len() - 1], &before[..]);
        // The VNC screen is the only one either way.
        assert_eq!(values(&gpu, "-vnc"), values(&ramfb, "-vnc"));

        // With the disk switch as well, the extra disk comes after it.
        cfg.disk.switch_to_virtio = true;
        let both = build_for(&cfg, vec![]);
        let devices = values(&both, "-device");
        assert_eq!(devices[devices.len() - 2], virtio_gpu_device(&cfg.display));
        assert_eq!(*devices.last().unwrap(), VIRTIO_PREP_DEVICE);
    }

    #[test]
    fn tpm_has_no_ppi_region_from_qemu_11_1() {
        // QEMU 11.1 added the region (and its option); older QEMU knows
        // neither and refuses `ppi=off`.
        let cfg = config();
        let runtime = RuntimePaths::under("/tmp/perp/abc".into());
        let platform = platform();
        let tpm_device = |qemu_version| {
            let args = build(&LaunchSpec {
                config: &cfg,
                disk: "/d.img".into(),
                nvram: "/n.fd".into(),
                firmware_code: "/c.fd".into(),
                media: vec![],
                runtime: &runtime,
                serial_log: "/s.log".into(),
                platform: &platform,
                guestfwd: vec![],
                incoming: false,
                qemu_version,
            });
            values(&args, "-device")
                .into_iter()
                .find(|d| d.starts_with("tpm-tis-device"))
                .unwrap()
                .to_string()
        };
        assert_eq!(
            tpm_device(Some((11, 1))),
            "tpm-tis-device,tpmdev=tpm0,ppi=off"
        );
        assert_eq!(
            tpm_device(Some((12, 0))),
            "tpm-tis-device,tpmdev=tpm0,ppi=off"
        );
        assert_eq!(tpm_device(Some((10, 2))), "tpm-tis-device,tpmdev=tpm0");
        assert_eq!(tpm_device(None), "tpm-tis-device,tpmdev=tpm0");
    }

    #[test]
    fn a_resizable_display_starts_at_its_size() {
        let mut cfg = config();
        cfg.display.adapter = DisplayAdapter::VirtioGpu;
        cfg.display.start_size = Some(ScreenSize {
            width: 2560,
            height: 1600,
        });
        let devices = build_for(&cfg, vec![]);
        assert_eq!(
            *values(&devices, "-device").last().unwrap(),
            "virtio-gpu-pci,id=gpu0,xres=2560,yres=1600"
        );
    }

    #[test]
    fn no_network() {
        let mut cfg = config();
        cfg.network.mode = NetworkMode::None;
        let args = build_for(&cfg, vec![]);
        assert!(values(&args, "-netdev").is_empty());
    }
}
