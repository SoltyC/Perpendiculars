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
//! folders reach Samba) still answers. And with our QEMU
//! (`slirp-guestfwd-unix` patch), a `guestfwd` rule can hand each guest
//! connection to a new connection to a Unix socket, so QEMU starts no
//! program for shared folders. Skipped without QEMU.

use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use perp_qemu::platform::{GUESTFWD_UNIX_PATCH, HOST_LOOPBACK_PATCH};
use perp_qemu::tools::{has_patch, qemu_version_text};

const GUEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const GUEST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const HOST_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
/// Where the guestfwd rule listens, like the engine's Samba address.
const FORWARDED_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 100);
const FORWARDED_PORT: u16 = 4450;

const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

fn qemu() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PERP_QEMU") {
        return Some(p.into());
    }
    perp_qemu::QemuTools::discover().ok().map(|t| t.qemu)
}

/// QEMU's user-mode network, joined to a datagram socket the test owns
/// (the other end of a socket pair QEMU inherits as fd 3).
struct Network {
    qemu: Child,
    socket: UnixDatagram,
    /// The network's own MAC address, learned from its ARP reply.
    gateway_mac: [u8; 6],
}

impl Network {
    fn start(qemu: &PathBuf, user_options: &str) -> Network {
        Self::start_with(Command::new(qemu), user_options)
    }

    /// `command` runs QEMU (perhaps through perp-sandbox); its options
    /// follow.
    fn start_with(mut command: Command, user_options: &str) -> Network {
        let (socket, theirs) = UnixDatagram::pair().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&theirs);
        // SAFETY: dup2 and fcntl are async-signal-safe; QEMU gets the
        // socket as fd 3, kept open across exec.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut command, move || {
                if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let qemu = command
            .args(["-M", "none", "-nodefaults", "-display", "none"])
            .args(["-netdev", &format!("user,id=u0{user_options}")])
            .args(["-netdev", "dgram,id=d0,local.type=fd,local.str=3"])
            .args(["-netdev", "hubport,id=h0,hubid=0,netdev=u0"])
            .args(["-netdev", "hubport,id=h1,hubid=0,netdev=d0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        drop(theirs);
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

    /// Opens a TCP connection to `to` (SYN, SYN-ACK, ACK), sends `payload`
    /// on it, and says whether the handshake was answered.
    fn open_and_send(&self, to: Ipv4Addr, port: u16, source_port: u16, payload: &[u8]) -> bool {
        self.socket
            .send(&tcp_syn(self.gateway_mac, to, port, source_port))
            .unwrap();
        let Some(their_seq) = self.read_until(Duration::from_secs(3), |frame| {
            tcp_answer_seq(frame, to, port, source_port)
                .filter(|(flags, _)| *flags == SYN | ACK)
                .map(|(_, seq)| seq)
        }) else {
            return false;
        };
        let acked = (OUR_SEQ + 1, their_seq.wrapping_add(1));
        let segment = |flags, payload| {
            tcp_segment(
                self.gateway_mac,
                to,
                port,
                source_port,
                acked,
                flags,
                payload,
            )
        };
        self.socket.send(&segment(ACK, &[])).unwrap();
        self.socket.send(&segment(ACK | PSH, payload)).unwrap();
        true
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
    tcp_segment(gateway, to, port, source_port, (OUR_SEQ, 0), SYN, &[])
}

/// Our first sequence number.
const OUR_SEQ: u32 = 1000;

/// A TCP segment from the guest: `(sequence, acknowledgement)` numbers.
fn tcp_segment(
    gateway: [u8; 6],
    to: Ipv4Addr,
    port: u16,
    source_port: u16,
    (seq, ack): (u32, u32),
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut tcp = Vec::with_capacity(20 + payload.len());
    tcp.extend_from_slice(&source_port.to_be_bytes());
    tcp.extend_from_slice(&port.to_be_bytes());
    tcp.extend_from_slice(&seq.to_be_bytes());
    tcp.extend_from_slice(&ack.to_be_bytes());
    tcp.extend_from_slice(&[5 << 4, flags]);
    tcp.extend_from_slice(&64240u16.to_be_bytes()); // window
    tcp.extend_from_slice(&[0, 0, 0, 0]); // checksum, urgent pointer
    tcp.extend_from_slice(payload);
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
    tcp_answer_seq(frame, from, port, source_port).map(|(flags, _)| flags)
}

/// The flags and sequence number of a TCP segment from `from:port` to our
/// `source_port`.
fn tcp_answer_seq(frame: &[u8], from: Ipv4Addr, port: u16, source_port: u16) -> Option<(u8, u32)> {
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
    matches.then(|| (tcp[13], u32::from_be_bytes(tcp[4..8].try_into().unwrap())))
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

#[test]
fn guestfwd_unix_connects_anew_for_each_guest_connection() {
    let Some(qemu) = qemu() else {
        eprintln!("skipping: QEMU not found");
        return;
    };
    let version = qemu_version_text(&qemu).unwrap_or_default();
    if !has_patch(&version, GUESTFWD_UNIX_PATCH) {
        eprintln!(
            "skipping: {} has no {GUESTFWD_UNIX_PATCH} patch",
            version.lines().next().unwrap_or("this QEMU")
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    // A comma in the path, as a VM's name can put there.
    let dir = tmp.path().join("a,b");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("conn.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let net = Network::start(
        &qemu,
        &format!(
            ",guestfwd=tcp:{FORWARDED_IP}:{FORWARDED_PORT}-unix:{}",
            path.to_str().unwrap().replace(',', ",,")
        ),
    );

    let accept = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok((conn, _)) = listener.accept() {
                return Some(conn);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    };
    let read = |mut conn: std::os::unix::net::UnixStream, want: &[u8]| {
        conn.set_nonblocking(false).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut got = vec![0; want.len()];
        std::io::Read::read_exact(&mut conn, &mut got).unwrap();
        assert_eq!(got, want);
        conn
    };
    // Each connection from the guest is a new connection to the socket,
    // with the guest's bytes on it.
    assert!(net.open_and_send(FORWARDED_IP, FORWARDED_PORT, 40010, b"first"));
    let first = read(accept().expect("no connection for the first"), b"first");
    assert!(net.open_and_send(FORWARDED_IP, FORWARDED_PORT, 40011, b"second"));
    let second = read(accept().expect("no connection for the second"), b"second");
    drop((first, second));
}

/// perp-sandbox, from `PERP_SANDBOX` (the macOS CI job sets it).
fn sandbox() -> Option<PathBuf> {
    std::env::var_os("PERP_SANDBOX")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

/// QEMU in its sandbox (perp-sandbox's qemu profile), for a VM whose
/// runtime folder is `run`.
fn sandboxed(sandbox: &PathBuf, qemu: &PathBuf, run: &std::path::Path, reach_mac: bool) -> Command {
    let mut c = Command::new(sandbox);
    c.args(["--profile", "qemu", "--param"])
        .arg(format!("RUN_DIR={}", run.display()));
    if reach_mac {
        c.args(["--feature", "reach-mac"]);
    }
    c.arg("--").arg(qemu);
    c
}

#[test]
fn qemus_sandbox_keeps_it_off_the_macs_localhost() {
    let (Some(qemu), Some(sandbox)) = (qemu(), sandbox()) else {
        eprintln!("skipping: needs QEMU and PERP_SANDBOX (macOS)");
        return;
    };
    let version = qemu_version_text(&qemu).unwrap_or_default();
    let tmp = tempfile::tempdir().unwrap();
    // As the engine names it: as the kernel sees it.
    let run = std::fs::canonicalize(tmp.path()).unwrap().join("run");
    std::fs::create_dir_all(run.join("smb")).unwrap();
    let smb = std::os::unix::net::UnixListener::bind(run.join("smb/conn.sock")).unwrap();
    smb.set_nonblocking(true).unwrap();
    // Shared folders the way the engine serves them, with our QEMU.
    let guestfwd = if has_patch(&version, GUESTFWD_UNIX_PATCH) {
        format!(
            ",guestfwd=tcp:{FORWARDED_IP}:{FORWARDED_PORT}-unix:{}",
            run.join("smb/conn.sock").display()
        )
    } else {
        String::new()
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    // QEMU's network lets Windows reach 10.0.2.2 here (no
    // host-loopback=off): the sandbox alone must stop it.
    let net = Network::start_with(sandboxed(&sandbox, &qemu, &run, false), &guestfwd);
    let answer = net.connect(HOST_IP, port, 40020);
    assert!(
        answer.is_none_or(|flags| flags & RST != 0),
        "10.0.2.2:{port} answered {answer:?} inside the sandbox"
    );
    assert!(
        !accepted(&listener),
        "QEMU reached 127.0.0.1:{port} inside its sandbox"
    );
    if !guestfwd.is_empty() {
        assert!(net.open_and_send(FORWARDED_IP, FORWARDED_PORT, 40021, b"smb"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut connected = false;
        while !connected && Instant::now() < deadline {
            connected = smb.accept().is_ok();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            connected,
            "shared folders did not reach the engine's socket"
        );
    }
    drop(net);

    // A VM allowed to reach the Mac's services does.
    let net = Network::start_with(sandboxed(&sandbox, &qemu, &run, true), "");
    assert_eq!(net.connect(HOST_IP, port, 40022), Some(SYN | ACK));
    assert!(accepted(&listener), "nothing reached 127.0.0.1:{port}");
}
