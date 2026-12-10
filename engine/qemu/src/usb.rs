// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! USB passthrough: the Mac's USB devices, given to the VM while it runs.
//!
//! QEMU lists the host's devices (`info usbhost`, through libusb) and
//! takes one with a `usb-host` device on the VM's xHCI controller. Matched
//! by vendor and product ID alone, a device comes back to the VM when it is
//! unplugged and plugged in again; with the bus and address as well, only
//! that one device is taken.
//!
//! macOS keeps devices its own drivers use (disks, keyboards, mice, most
//! audio): QEMU cannot take those without an entitlement Apple grants
//! case by case. Devices without a Mac driver (development boards,
//! programmers, many scanners, security keys in some modes) work.

use serde_json::{Value, json};

/// A USB device plugged into the Mac, as QEMU sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDevice {
    pub bus: u32,
    pub address: u32,
    /// Physical port path, like "1.2".
    pub port: String,
    /// Mb/s, as QEMU prints it ("480", "5000", "?").
    pub speed: String,
    /// Device class from the descriptor (0: defined per interface).
    pub class: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    /// The product string, when the device has one and QEMU could read it.
    pub name: Option<String>,
}

/// Which device to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub vendor_id: u16,
    pub product_id: u16,
    /// With both, only the device at that bus and address.
    pub bus: Option<u32>,
    pub address: Option<u32>,
}

impl Target {
    /// Whether `d` is a device this target takes.
    pub fn matches(&self, d: &HostDevice) -> bool {
        d.vendor_id == self.vendor_id
            && d.product_id == self.product_id
            && self.bus.is_none_or(|b| b == d.bus)
            && self.address.is_none_or(|a| a == d.address)
    }
}

/// Parses QEMU's `info usbhost` output:
///
/// ```text
///   Bus 1, Addr 2, Port 1.2, Speed 480 Mb/s
///     Class 00: USB device 05ac:12a8, iPhone
/// ```
///
/// Hubs are left out (QEMU leaves them out too).
pub fn parse_info_usbhost(text: &str) -> Vec<HostDevice> {
    let mut devices = Vec::new();
    let mut pending: Option<(u32, u32, String, String)> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Bus ") {
            pending = parse_location(rest);
        } else if let (Some(rest), Some((bus, address, port, speed))) =
            (line.strip_prefix("Class "), pending.take())
        {
            let Some((class, rest)) = rest.split_once(':') else {
                continue;
            };
            let Some(ids) = rest.trim().strip_prefix("USB device ") else {
                continue;
            };
            let (ids, name) = match ids.split_once(',') {
                Some((ids, name)) => (ids, Some(name.trim())),
                None => (ids, None),
            };
            let Some((vendor, product)) = ids.trim().split_once(':') else {
                continue;
            };
            let (Ok(class), Ok(vendor_id), Ok(product_id)) = (
                u8::from_str_radix(class.trim(), 16),
                u16::from_str_radix(vendor, 16),
                u16::from_str_radix(product, 16),
            ) else {
                continue;
            };
            if class == 0x09 {
                continue;
            }
            devices.push(HostDevice {
                bus,
                address,
                port,
                speed,
                class,
                vendor_id,
                product_id,
                name: name.filter(|n| !n.is_empty()).map(str::to_string),
            });
        }
    }
    devices
}

/// "1, Addr 2, Port 1.2, Speed 480 Mb/s" → (1, 2, "1.2", "480").
fn parse_location(rest: &str) -> Option<(u32, u32, String, String)> {
    let mut bus = None;
    let mut address = None;
    let mut port = String::new();
    let mut speed = String::from("?");
    for (i, part) in rest.split(',').map(str::trim).enumerate() {
        if i == 0 {
            bus = part.parse().ok();
        } else if let Some(a) = part.strip_prefix("Addr ") {
            address = a.parse().ok();
        } else if let Some(p) = part.strip_prefix("Port ") {
            port = p.to_string();
        } else if let Some(s) = part.strip_prefix("Speed ") {
            speed = s.trim_end_matches("Mb/s").trim().to_string();
        }
    }
    Some((bus?, address?, port, speed))
}

/// `device_add` arguments for taking `target` as QEMU device `id`.
pub fn device_add_args(id: &str, target: &Target) -> Value {
    let mut args = json!({
        "driver": "usb-host",
        "id": id,
        "bus": "xhci.0",
        "vendorid": target.vendor_id,
        "productid": target.product_id,
    });
    if let (Some(bus), Some(address)) = (target.bus, target.address) {
        args["hostbus"] = json!(bus);
        args["hostaddr"] = json!(address);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "  Bus 0, Addr 1, Port 1, Speed 480 Mb/s
    Class 09: USB device 05e3:0610, USB2.1 Hub
  Bus 0, Addr 2, Port 1.3, Speed 12 Mb/s
    Class 00: USB device 2e8a:000c, Picoprobe (CMSIS-DAP)
  Bus 2, Addr 5, Port 2.1.4, Speed 5000 Mb/s
    Class ef: USB device 1050:0407
  Bus 2, Addr 6, Port 2.2, Speed ? Mb/s
    Class 00: USB device 04b8:0142, Scanner, with a comma
";

    #[test]
    fn reads_qemus_list_without_hubs() {
        let d = parse_info_usbhost(SAMPLE);
        assert_eq!(d.len(), 3, "{d:?}");
        assert_eq!(
            d[0],
            HostDevice {
                bus: 0,
                address: 2,
                port: "1.3".into(),
                speed: "12".into(),
                class: 0,
                vendor_id: 0x2e8a,
                product_id: 0x000c,
                name: Some("Picoprobe (CMSIS-DAP)".into()),
            }
        );
        assert_eq!(d[1].name, None);
        assert_eq!(d[1].class, 0xef);
        assert_eq!(d[1].speed, "5000");
        assert_eq!(d[1].port, "2.1.4");
        assert_eq!(d[2].name.as_deref(), Some("Scanner, with a comma"));
        assert_eq!(d[2].speed, "?");
        // Nothing to list, or a QEMU without libusb.
        assert!(parse_info_usbhost("").is_empty());
        assert!(parse_info_usbhost("unknown command: 'info usbhost'\r\n").is_empty());
    }

    #[test]
    fn targets_and_qmp_arguments() {
        let d = parse_info_usbhost(SAMPLE);
        let any = Target {
            vendor_id: 0x2e8a,
            product_id: 0x000c,
            bus: None,
            address: None,
        };
        assert!(any.matches(&d[0]));
        assert!(!any.matches(&d[1]));
        let elsewhere = Target {
            bus: Some(1),
            address: Some(2),
            ..any
        };
        assert!(!elsewhere.matches(&d[0]));

        assert_eq!(
            device_add_args("usb1", &any),
            json!({"driver": "usb-host", "id": "usb1", "bus": "xhci.0",
                   "vendorid": 0x2e8a, "productid": 0x000c})
        );
        let one = Target {
            bus: Some(0),
            address: Some(2),
            ..any
        };
        let args = device_add_args("usb2", &one);
        assert_eq!(args["hostbus"], 0);
        assert_eq!(args["hostaddr"], 2);
    }
}
