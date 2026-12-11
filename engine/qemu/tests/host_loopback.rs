// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Whether Windows can reach services that listen only on the Mac's
//! localhost (docs/decisions/0005-protecting-the-mac.md).
//!
//! QEMU's user-mode network sends the guest's connections to 10.0.2.2 to
//! the host's 127.0.0.1. These tests stand in for the guest: QEMU runs with
//! no machine, its user-mode network joined by a hub to a UDP socket, and
//! the test writes Ethernet frames to that socket by hand (an ARP request,
//! then a TCP SYN) and reads what comes back.
//!
//! With any QEMU, a SYN to 10.0.2.2 reaches a listener on 127.0.0.1: that
//! is the hole. With our QEMU (`slirp-host-loopback` patch) and
//! `host-loopback=off`, it does not, while a `guestfwd` address (how shared
//! folders reach Samba) still answers. Skipped without QEMU.

use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use perp_qemu::platform::HOST_LOOPBACK_PATCH;
use perp_qemu::tools::{has_patch, qemu_version_text};

const GUEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const HOST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// Where the guestfwd rule listens, like the engine's Samba address.
const FORWARDED_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 100);
const FORWARDED_PORT: u16 = 4450;

const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const ACK: u8 = 0x10;

fn qemu() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PERP_QEMU") {
        return Some(p.into());
    }
    perp_qemu::QemuTools::discover().ok().map(|t| t.qemu)
}

/// QEMU's user-mode network, joined to a UDP socket the test owns.
struct Network {
    qemu: Child,
    socket: UdpSocket,
    /// The network's own MAC address, learned from its ARP reply.
    gateway_mac: [u8; 6],
}

impl Network {
    fn start(qemu: &PathBuf, user_options: &str) -> Network {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let ours = socket.local_addr().unwrap().port();
        let theirs = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let qemu = Command::new(qemu)
            .args(["-M", "none", "-nodefaults", "-display", "none"])
            .args(["-netdev", &format!("user,id=u0{user_options}")])
            .args([
                "-netdev",
                &format!(
                    "dgram,id=d0,local.type=inet,local.host=127.0.0.1,local.port={theirs},\
                     remote.type=inet,remote.host=127.0.0.1,remote.port={ours}"
                ),
            ])
            .args(["-netdev", "hubport,id=h0,hubid=0,netdev=u0"])
            .args(["-netdev", "hubport,id=h1,hubid=0,netdev=d0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        socket.connect(("127.0.0.1", theirs)).unwrap();
        let mut net = Network {
            qemu,
            socket,
            gateway_mac: [0; 6],
        };
        // Asking for 10.0.2.2's address also tells the network ours, so it
        // can answer. QEMU may not be listening yet: ask until it answers.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "the network never answered ARP");
            if let Ok(Some(status)) = net.qemu.try_wait() {
                panic!("QEMU exited: {status}");
            }
            let _ = net.socket.send(&arp_request(HOST_IP));
            if let Some(mac) = net.read_until(Duration::from_millis(500), arp_reply_from_host) {
                net.gateway_mac = mac;
                return net;
            }
        }
    }

    fn read_until<T>(&self, wait: Duration, mut pick: impl FnMut(&[u8]) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + wait;
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            if let Ok(n) = self.socket.recv(&mut buf)
                && let Some(t) = pick(&buf[..n])
            {
                return Some(t);
            }
        }
        None
    }

    /// Sends a SYN to `to` and returns the flags of the TCP answer, if any.
    fn connect(&self, to: Ipv4Addr, port: u16, source_port: u16) -> Option<u8> {
        self.socket
            .send(&tcp_syn(self.gateway_mac, to, port, source_port))
            .unwrap();
        self.read_until(Duration::from_secs(3), |frame| {
            tcp_answer(frame, to, port, source_port)
        })
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        let _ = self.qemu.kill();
        let _ = self.qemu.wait();
    }
}

fn arp_request(target: Ipv4Addr) -> Vec<u8> {
    let mut f = Vec::with_capacity(42);
    f.extend_from_slice(&[0xff; 6]);
    f.extend_from_slice(&GUEST_MAC);
    f.extend_from_slice(&[0x08, 0x06]);
    f.extend_from_slice(&[0, 1, 0x08, 0, 6, 4, 0, 1]);
    f.extend_from_slice(&GUEST_MAC);
    f.extend_from_slice(&GUEST_IP.octets());
    f.extend_from_slice(&[0; 6]);
    f.extend_from_slice(&target.octets());
    f
}

fn arp_reply_from_host(frame: &[u8]) -> Option<[u8; 6]> {
    let is_reply = frame.len() >= 42
        && frame[12..14] == [0x08, 0x06]
        && frame[20..22] == [0, 2]
        && frame[28..32] == HOST_IP.octets();
    is_reply.then(|| frame[22..28].try_into().unwrap())
}

fn checksum(data: &[u8], mut sum: u32) -> u16 {
    for chunk in data.chunks(2) {
        let word = u16::from_be_bytes([chunk[0], *chunk.get(1).unwrap_or(&0)]);
        sum += u32::from(word);
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn tcp_syn(gateway: [u8; 6], to: Ipv4Addr, port: u16, source_port: u16) -> Vec<u8> {
    let mut tcp = Vec::with_capacity(20);
    tcp.extend_from_slice(&source_port.to_be_bytes());
    tcp.extend_from_slice(&port.to_be_bytes());
    tcp.extend_from_slice(&1000u32.to_be_bytes()); // sequence
    tcp.extend_from_slice(&0u32.to_be_bytes()); // acknowledgement
    tcp.extend_from_slice(&[5 << 4, SYN]);
    tcp.extend_from_slice(&64240u16.to_be_bytes()); // window
    tcp.extend_from_slice(&[0, 0, 0, 0]); // checksum, urgent pointer
    let mut pseudo = Vec::with_capacity(12);
    pseudo.extend_from_slice(&GUEST_IP.octets());
    pseudo.extend_from_slice(&to.octets());
    pseudo.extend_from_slice(&[0, 6]);
    pseudo.extend_from_slice(&(tcp.len() as u16).to_be_bytes());
    let pseudo_sum = pseudo
        .chunks(2)
        .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
        .sum();
    let sum = checksum(&tcp, pseudo_sum);
    tcp[16..18].copy_from_slice(&sum.to_be_bytes());

    let mut ip = Vec::with_capacity(20);
    ip.extend_from_slice(&[0x45, 0]);
    ip.extend_from_slice(&(20 + tcp.len() as u16).to_be_bytes());
    ip.extend_from_slice(&[0, 1, 0x40, 0, 64, 6, 0, 0]);
    ip.extend_from_slice(&GUEST_IP.octets());
    ip.extend_from_slice(&to.octets());
    let sum = checksum(&ip, 0);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());

    let mut f = Vec::with_capacity(14 + ip.len() + tcp.len());
    f.extend_from_slice(&gateway);
    f.extend_from_slice(&GUEST_MAC);
    f.extend_from_slice(&[0x08, 0x00]);
    f.extend_from_slice(&ip);
    f.extend_from_slice(&tcp);
    f
}

/// The flags of a TCP segment from `from:port` to our `source_port`.
fn tcp_answer(frame: &[u8], from: Ipv4Addr, port: u16, source_port: u16) -> Option<u8> {
    if frame.len() < 34 || frame[12..14] != [0x08, 0x00] || frame[23] != 6 {
        return None;
    }
    let ip = &frame[14..];
    let header = usize::from(ip[0] & 0x0f) * 4;
    let tcp = ip.get(header..)?;
    let matches = ip[12..16] == from.octets()
        && tcp.len() >= 14
        && tcp[0..2] == port.to_be_bytes()
        && tcp[2..4] == source_port.to_be_bytes();
    matches.then(|| tcp[13])
}

/// Whether the listener had a connection within a few seconds.
fn accepted(listener: &TcpListener) -> bool {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if listener.accept().is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn any_qemu_lets_the_guest_reach_the_hosts_localhost() {
    let Some(qemu) = qemu() else {
        eprintln!("skipping: QEMU not found");
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let net = Network::start(
        &qemu,
        &format!(",guestfwd=tcp:{FORWARDED_IP}:{FORWARDED_PORT}-cmd:cat"),
    );
    let answer = net.connect(HOST_IP, port, 40001);
    assert_eq!(answer, Some(SYN | ACK), "10.0.2.2:{port} did not answer");
    assert!(accepted(&listener), "nothing reached 127.0.0.1:{port}");
    assert_eq!(
        net.connect(FORWARDED_IP, FORWARDED_PORT, 40005),
        Some(SYN | ACK),
        "the guestfwd address did not answer"
    );
}

#[test]
fn host_loopback_off_keeps_the_guest_off_the_hosts_localhost() {
    let Some(qemu) = qemu() else {
        eprintln!("skipping: QEMU not found");
        return;
    };
    let version = qemu_version_text(&qemu).unwrap_or_default();
    if !has_patch(&version, HOST_LOOPBACK_PATCH) {
        eprintln!(
            "skipping: {} has no {HOST_LOOPBACK_PATCH} patch",
            version.lines().next().unwrap_or("this QEMU")
        );
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let net = Network::start(
        &qemu,
        &format!(",host-loopback=off,guestfwd=tcp:{FORWARDED_IP}:{FORWARDED_PORT}-cmd:cat"),
    );

    let answer = net.connect(HOST_IP, port, 40002);
    assert!(
        answer.is_none_or(|flags| flags & RST != 0),
        "10.0.2.2:{port} answered {answer:?}"
    );
    assert!(!accepted(&listener), "the guest reached 127.0.0.1:{port}");

    // Other addresses in the network went to the host's loopback too.
    let other = Ipv4Addr::new(10, 0, 2, 77);
    let answer = net.connect(other, port, 40003);
    assert!(
        answer.is_none_or(|flags| flags & RST != 0),
        "{other}:{port} answered {answer:?}"
    );
    assert!(
        !accepted(&listener),
        "the guest reached 127.0.0.1:{port} through {other}"
    );

    // Shared folders still work: the guestfwd address answers.
    assert_eq!(
        net.connect(FORWARDED_IP, FORWARDED_PORT, 40004),
        Some(SYN | ACK),
        "the guestfwd address did not answer"
    );
}

#[test]
fn qemu_without_the_patch_refuses_host_loopback_off() {
    // What the engine relies on to pass host-loopback=off only to our QEMU.
    let Some(qemu) = qemu() else {
        eprintln!("skipping: QEMU not found");
        return;
    };
    let version = qemu_version_text(&qemu).unwrap_or_default();
    if has_patch(&version, HOST_LOOPBACK_PATCH) {
        return;
    }
    let out = Command::new(&qemu)
        .args(["-M", "none", "-nodefaults", "-display", "none"])
        .args(["-netdev", "user,id=u0,host-loopback=off"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("host-loopback"), "{err}");
}
