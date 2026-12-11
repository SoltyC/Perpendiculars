// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Shared folders: Mac folders served to Windows over SMB.
//!
//! Windows' own SMB client needs no driver, so the folders are served by
//! Samba's `smbd` (a separate program: `brew install samba`). It never
//! listens on the Mac's network. QEMU's user-mode network answers
//! connections to [`SERVER_ADDR`]:445 *inside the VM* by starting `smbd` for
//! each one with the connection as its stdin and stdout (`guestfwd=...-cmd:`,
//! the way QEMU's own `smb=` option works). `smbd` runs as the Mac user, so
//! Windows can reach only what the user can.
//!
//! Windows 11 refuses unsigned guest logons, so each start makes a Samba
//! account for the Mac user with a new random password, which the engine
//! hands to the guest tools over the agent channel; they map the drives.
//! Everything lives in a private folder under the VM's runtime directory.
//!
//! libslirp starts each `smbd` in a session of its own (`setsid`), which
//! matters: `smbd` signals its whole process group when it finishes.
//!
//! Listing the shares (what Explorer does for `\\10.0.2.4`) is an RPC call
//! that `smbd` hands to `samba-dcerpcd`. Samba starts that helper from a
//! path compiled into it, which the copy inside the app does not have, so
//! when the helper is found the engine starts it itself for the VM's run,
//! naming the RPC services to load ([`SmbServer::start_rpc`]).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The file server's address inside the VM's network (QEMU's usual SMB
/// address; 10.0.2.2 is the Mac, 10.0.2.3 DNS).
pub const SERVER_ADDR: &str = "10.0.2.4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbTools {
    pub smbd: PathBuf,
    pub pdbedit: PathBuf,
    /// Samba's RPC server, for listing shares; without it the shares still
    /// work, by name.
    pub rpc: Option<RpcTools>,
}

/// `samba-dcerpcd` and the RPC services it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcTools {
    pub dcerpcd: PathBuf,
    pub services: Vec<PathBuf>,
}

/// The RPC services Windows uses with a file server: share listing
/// (srvsvc, in `rpcd_classic`), the endpoint mapper, name lookups (lsarpc)
/// and the registry calls Explorer makes.
const RPC_SERVICES: &[&str] = &["rpcd_classic", "rpcd_epmapper", "rpcd_lsad", "rpcd_winreg"];

/// Where Samba's RPC programs may be for a given `smbd`: beside it (the
/// app's copy), in its installation's `libexec/samba` (Homebrew's, through
/// the symlink), or the system's.
fn rpc_dirs(smbd: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for s in [
        smbd.to_path_buf(),
        fs::canonicalize(smbd).unwrap_or_default(),
    ] {
        if let Some(dir) = s.parent() {
            v.push(dir.to_path_buf());
            if let Some(prefix) = dir.parent() {
                v.push(prefix.join("libexec/samba"));
            }
        }
    }
    v.push(PathBuf::from("/usr/libexec/samba"));
    v.push(PathBuf::from("/usr/lib/samba"));
    v
}

fn find_rpc(smbd: &Path) -> Option<RpcTools> {
    rpc_dirs(smbd).into_iter().find_map(|dir| {
        let dcerpcd = dir.join("samba-dcerpcd");
        let services: Vec<PathBuf> = RPC_SERVICES
            .iter()
            .map(|s| dir.join(s))
            .filter(|p| p.is_file())
            .collect();
        (dcerpcd.is_file() && services.iter().any(|p| p.ends_with("rpcd_classic")))
            .then_some(RpcTools { dcerpcd, services })
    })
}

impl SmbTools {
    /// Finds Samba: `$PERP_SMBD` (with `pdbedit` beside it or in the
    /// matching `bin`), the copy Perpendiculars brings, then Homebrew and
    /// system locations.
    pub fn discover() -> Option<Self> {
        let smbd = match std::env::var_os("PERP_SMBD") {
            Some(p) => Some(PathBuf::from(p)).filter(|p| p.is_file())?,
            None => crate::tools::bundled("smbd").or_else(|| {
                SMBD_CANDIDATES
                    .iter()
                    .map(PathBuf::from)
                    .find(|p| p.is_file())
            })?,
        };
        let pdbedit = pdbedit_candidates(&smbd)
            .into_iter()
            .find(|p| p.is_file())?;
        let rpc = find_rpc(&smbd);
        Some(Self { smbd, pdbedit, rpc })
    }
}

/// Where `smbd` may be. Homebrew installs it as `samba-dot-org-smbd`, so it
/// cannot be mistaken for anything macOS ships.
const SMBD_CANDIDATES: &[&str] = &[
    "/opt/homebrew/sbin/samba-dot-org-smbd",
    "/opt/homebrew/sbin/smbd",
    "/usr/local/sbin/samba-dot-org-smbd",
    "/usr/local/sbin/smbd",
    "/usr/sbin/smbd",
];

/// Where `pdbedit` may be for a given `smbd`: beside it, in the matching
/// `bin` (`/opt/homebrew/sbin` → `/opt/homebrew/bin`), with Homebrew's
/// prefix, or the system's.
fn pdbedit_candidates(smbd: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(dir) = smbd.parent() {
        v.push(dir.join("pdbedit"));
        v.push(dir.join("samba-dot-org-pdbedit"));
        if let Some(prefix) = dir.parent() {
            v.push(prefix.join("bin/pdbedit"));
            v.push(prefix.join("bin/samba-dot-org-pdbedit"));
        }
    }
    v.push(PathBuf::from("/usr/bin/pdbedit"));
    v
}

/// One folder to serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub name: String,
    pub path: PathBuf,
    pub read_only: bool,
}

/// A prepared file server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbServer {
    pub user: String,
    pub password: String,
    pub dir: PathBuf,
    /// Run this with a connection on stdin/stdout to serve it.
    pub launcher: PathBuf,
    pub conf: PathBuf,
    /// Started with [`Self::start_rpc`].
    pub rpc: Option<RpcTools>,
}

/// A running `samba-dcerpcd`; stopped (with its services) when dropped.
pub struct RpcDaemon {
    child: std::process::Child,
}

impl Drop for RpcDaemon {
    fn drop(&mut self) {
        // It leads its own process group, with the services in it.
        let pid = self.child.id() as libc::pid_t;
        // SAFETY: signals a process group this process started.
        unsafe { libc::kill(-pid, libc::SIGTERM) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // SAFETY: as above.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

impl SmbServer {
    /// The `guestfwd` value for QEMU's `-netdev user`.
    pub fn guestfwd(&self) -> String {
        format!(
            "tcp:{SERVER_ADDR}:445-cmd:{}",
            crate::args::esc(&self.launcher.to_string_lossy())
        )
    }

    /// Starts Samba's RPC server for this run, so Windows can list the
    /// shares. None when this Samba has no `samba-dcerpcd` (then `smbd`
    /// starts its own, if it can). Waits until it is ready.
    pub fn start_rpc(&self) -> io::Result<Option<RpcDaemon>> {
        let Some(rpc) = &self.rpc else {
            return Ok(None);
        };
        let log = fs::File::create(self.dir.join("dcerpcd.stderr"))?;
        let mut cmd = Command::new(&rpc.dcerpcd);
        cmd.arg("-s")
            .arg(&self.conf)
            .arg("--foreground")
            .args(&rpc.services)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
                libc::setsid();
                Ok(())
            });
        }
        let mut daemon = RpcDaemon {
            child: cmd.spawn()?,
        };
        // Ready once it listens for smbd's share-listing pipe.
        let pipe = self.dir.join("ncalrpc/np/srvsvc");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !pipe.exists() {
            if let Some(status) = daemon.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "samba-dcerpcd stopped ({status}): {}",
                    fs::read_to_string(self.dir.join("dcerpcd.stderr")).unwrap_or_default()
                )));
            }
            if std::time::Instant::now() > deadline {
                return Err(io::Error::other(format!(
                    "samba-dcerpcd did not start in 10 s: {}{}",
                    fs::read_to_string(self.dir.join("dcerpcd.stderr")).unwrap_or_default(),
                    fs::read_to_string(self.dir.join("smbd.log")).unwrap_or_default()
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Ok(Some(daemon))
    }

    /// `\\10.0.2.4\<share>`.
    pub fn unc(share: &str) -> String {
        format!(r"\\{SERVER_ADDR}\{share}")
    }
}

/// The Mac user this process runs as.
pub fn current_user() -> io::Result<String> {
    // SAFETY: getpwuid returns a pointer into static storage or null; the
    // name is copied out at once.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if pw.is_null() || (*pw).pw_name.is_null() {
            return Err(io::Error::other("cannot find the current user's name"));
        }
        Ok(std::ffi::CStr::from_ptr((*pw).pw_name)
            .to_string_lossy()
            .into_owned())
    }
}

/// Samba configuration for `shares`, keeping all state in `dir`.
///
/// With `own_rpc`, `smbd` does not start Samba's RPC server itself: the
/// engine runs it ([`SmbServer::start_rpc`]).
pub fn smb_conf(dir: &Path, user: &str, shares: &[Share], own_rpc: bool) -> String {
    let d = dir.display();
    let mut conf = format!(
        "# Written by Perpendiculars for one VM; rewritten at every start.
[global]
  workgroup = WORKGROUP
  netbios name = MAC
  server string = Perpendiculars
  server role = standalone server
  security = user
  map to guest = Never
  passdb backend = tdbsam:{d}/passdb.tdb
  private dir = {d}
  lock directory = {d}
  state directory = {d}
  cache directory = {d}
  pid directory = {d}
  ncalrpc dir = {d}/ncalrpc
  log file = {d}/smbd.log
  max log size = 1000
  log level = 1
  load printers = no
  printing = bsd
  printcap name = /dev/null
  disable spoolss = yes
  disable netbios = yes
  usershare max shares = 0
  registry shares = no
  include system krb5 conf = no
  server min protocol = SMB2_10
  server signing = mandatory
  unix extensions = no
  # Finder's metadata files stay out of Windows' way and vice versa.
  veto files = /.DS_Store/._*/.Trashes/.Spotlight-V100/.fseventsd/
  delete veto files = yes
"
    );
    if own_rpc {
        // The helpers also listen on TCP (135 and a dynamic port). Keep
        // that on loopback: Windows only reaches them through smbd's
        // pipes, and binding every interface also hangs where IPv6 is off.
        conf.push_str(
            "  rpc start on demand helpers = no\n  interfaces = 127.0.0.1\n  bind interfaces only = yes\n",
        );
    }
    for s in shares {
        conf.push_str(&format!(
            "[{}]\n  path = {}\n  read only = {}\n  force user = {user}\n  valid users = {user}\n  browseable = yes\n",
            s.name,
            s.path.display(),
            if s.read_only { "yes" } else { "no" },
        ));
    }
    conf
}

/// Writes the configuration, the account with a fresh password and the
/// launcher into `dir` (made empty, private to the user).
pub fn prepare(tools: &SmbTools, dir: &Path, shares: &[Share]) -> io::Result<SmbServer> {
    let user = current_user()?;
    for s in shares {
        if !s.path.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("shared folder {} is not a folder", s.path.display()),
            ));
        }
    }
    let _ = fs::remove_dir_all(dir);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

    // Samba expands %-variables in `path` and a line break would end it, so
    // the config names a link per share (names are validated: letters,
    // digits, spaces, '-', '_'), never the Mac's folder itself. Samba
    // resolves the link when Windows connects.
    let links = dir.join("shares");
    fs::create_dir(&links)?;
    let linked: Vec<Share> = shares
        .iter()
        .map(|s| {
            let link = links.join(&s.name);
            std::os::unix::fs::symlink(&s.path, &link)?;
            Ok(Share {
                path: link,
                ..s.clone()
            })
        })
        .collect::<io::Result<_>>()?;

    let conf_path = dir.join("smb.conf");
    fs::write(
        &conf_path,
        smb_conf(dir, &user, &linked, tools.rpc.is_some()),
    )?;

    let password = random_password();
    let mut child = Command::new(&tools.pdbedit)
        .arg("-s")
        .arg(&conf_path)
        .args(["-a", "-u", &user, "-t"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(format!("{password}\n{password}\n").as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "pdbedit could not create the file-sharing account: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    let launcher = dir.join("smbd.sh");
    fs::write(
        &launcher,
        format!(
            "#!/bin/sh\n# One SMB connection from the VM on stdin/stdout.\nexec {} -s {} 2>>{}\n",
            sh_quote(&tools.smbd.to_string_lossy()),
            sh_quote(&conf_path.to_string_lossy()),
            sh_quote(&dir.join("smbd.stderr").to_string_lossy()),
        ),
    )?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;

    Ok(SmbServer {
        user,
        password,
        dir: dir.to_path_buf(),
        launcher,
        conf: conf_path,
        rpc: tools.rpc.clone(),
    })
}

/// 32 random letters and digits (about 190 bits).
fn random_password() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut bytes = [0u8; 32];
    let mut f = fs::File::open("/dev/urandom").expect("/dev/urandom exists");
    io::Read::read_exact(&mut f, &mut bytes).expect("/dev/urandom reads");
    bytes
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect()
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shares(dir: &Path) -> Vec<Share> {
        vec![
            Share {
                name: "Home".into(),
                path: dir.join("home"),
                read_only: false,
            },
            Share {
                name: "Old Stuff".into(),
                path: dir.join("old"),
                read_only: true,
            },
        ]
    }

    #[test]
    fn finds_homebrews_renamed_samba() {
        assert!(SMBD_CANDIDATES.contains(&"/opt/homebrew/sbin/samba-dot-org-smbd"));
        let p = pdbedit_candidates(Path::new("/opt/homebrew/sbin/samba-dot-org-smbd"));
        assert!(p.contains(&PathBuf::from("/opt/homebrew/bin/pdbedit")));
        assert_eq!(p.last().unwrap(), Path::new("/usr/bin/pdbedit"));
    }

    #[test]
    fn writes_a_private_config() {
        let conf = smb_conf(
            Path::new("/run/perp/abc/smb"),
            "ada",
            &shares(Path::new("/Users/ada")),
            true,
        );
        assert!(conf.contains("rpc start on demand helpers = no"));
        assert!(conf.contains("interfaces = 127.0.0.1\n  bind interfaces only = yes"));
        assert!(conf.contains("passdb backend = tdbsam:/run/perp/abc/smb/passdb.tdb"));
        assert!(conf.contains("server signing = mandatory"));
        assert!(conf.contains("map to guest = Never"));
        assert!(conf.contains("[Home]\n  path = /Users/ada/home\n  read only = no\n"));
        assert!(conf.contains("[Old Stuff]\n  path = /Users/ada/old\n  read only = yes\n"));
        assert!(conf.contains("force user = ada"));
        // No listening socket, printers or NetBIOS.
        assert!(!conf.contains("smb ports"));
        assert!(conf.contains("disable netbios = yes"));
    }

    #[test]
    fn passwords_and_quoting() {
        let a = random_password();
        let b = random_password();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        let server = SmbServer {
            user: "ada".into(),
            password: a,
            dir: "/tmp/x".into(),
            launcher: "/tmp/a,b/smbd.sh".into(),
            conf: "/tmp/x/smb.conf".into(),
            rpc: None,
        };
        assert_eq!(server.guestfwd(), "tcp:10.0.2.4:445-cmd:/tmp/a,,b/smbd.sh");
        assert_eq!(SmbServer::unc("Home"), r"\\10.0.2.4\Home");
        assert!(!current_user().unwrap().is_empty());
    }

    /// A real smbd, started for one connection the way QEMU does it, with a
    /// client that insists on SMB 3 and signing as Windows 11 does.
    /// Skipped without Samba and smbclient.
    #[test]
    fn serves_a_folder_like_windows_expects() {
        let Some(tools) = SmbTools::discover() else {
            eprintln!("skipping: Samba (smbd, pdbedit) not found");
            return;
        };
        let smbclient = std::env::var("PERP_SMBCLIENT").ok();
        let smbclient = smbclient
            .as_deref()
            .into_iter()
            .chain(["/usr/bin/smbclient", "/opt/homebrew/bin/smbclient"])
            .find(|p| Path::new(p).is_file());
        let Some(smbclient) = smbclient else {
            eprintln!("skipping: smbclient not found");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let mut shares = shares(tmp.path());
        // Samba expands %-variables in `path`, so the config must not hold
        // the Mac's folder names (%D is the domain).
        shares[0].path = tmp.path().join("Q3 100%D plan");
        for s in &shares {
            fs::create_dir(&s.path).unwrap();
        }
        fs::write(shares[0].path.join("hello.txt"), "from the Mac").unwrap();
        let server = prepare(&tools, &tmp.path().join("smb"), &shares).unwrap();
        let mode = fs::metadata(&server.dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // As the engine does: Samba's RPC server for the run, if there is one.
        let rpc = server.start_rpc().unwrap();
        eprintln!(
            "RPC server: {}",
            tools
                .rpc
                .as_ref()
                .map_or("none".into(), |r| r.dcerpcd.display().to_string())
        );

        // Stand in for QEMU: each connection gets its own smbd.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let launcher = server.launcher.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { return };
                let out = conn.try_clone().unwrap();
                let mut cmd = Command::new(&launcher);
                // libslirp starts the command in its own session; smbd
                // signals its whole process group when it finishes.
                // SAFETY: setsid is async-signal-safe.
                unsafe {
                    std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
                        libc::setsid();
                        Ok(())
                    });
                }
                let _ = cmd
                    .stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(conn)))
                    .stdout(std::process::Stdio::from(std::os::fd::OwnedFd::from(out)))
                    .spawn();
            }
        });

        let client = |share: &str, password: &str, command: &str| {
            let out = Command::new(smbclient)
                .arg(format!("//127.0.0.1/{share}"))
                .args(["-p", &port.to_string()])
                .arg("-U")
                .arg(format!("{}%{password}", server.user))
                .args(["-m", "SMB3", "--client-protection=sign", "-c", command])
                .current_dir(tmp.path())
                .output()
                .unwrap();
            (
                out.status.success(),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            )
        };

        let (ok, text) = client(
            "Home",
            &server.password,
            "get hello.txt got.txt; put got.txt back.txt",
        );
        assert!(
            ok,
            "{text}\n{}",
            fs::read_to_string(server.dir.join("smbd.log")).unwrap_or_default()
        );
        assert_eq!(
            fs::read_to_string(tmp.path().join("got.txt")).unwrap(),
            "from the Mac"
        );
        assert_eq!(
            fs::read_to_string(shares[0].path.join("back.txt")).unwrap(),
            "from the Mac"
        );

        // Read-only shares refuse writes; wrong passwords are refused.
        let (ok, text) = client("Old Stuff", &server.password, "put got.txt nope.txt");
        assert!(
            !ok || text.contains("NT_STATUS_ACCESS_DENIED")
                || text.contains("NT_STATUS_MEDIA_WRITE_PROTECTED"),
            "{text}"
        );
        assert!(!shares[1].path.join("nope.txt").exists());
        let (ok, _) = client("Home", "wrong-password", "ls");
        assert!(!ok);

        // Listing the shares, as Explorer does for \\10.0.2.4: an RPC call.
        // samba-dcerpcd's pipe can exist a moment before its share service
        // answers with the shares (CI once got an empty list), so try for a
        // few seconds as Explorer would.
        let list = || {
            let out = Command::new(smbclient)
                .args(["-L", "//127.0.0.1", "-p", &port.to_string()])
                .arg("-U")
                .arg(format!("{}%{}", server.user, server.password))
                .args(["-m", "SMB3", "--client-protection=sign"])
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            (out, text)
        };
        // samba-dcerpcd starts its RPC workers on the first request, which
        // took over 5 s on a busy CI runner.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let (out, text) = loop {
            let (out, text) = list();
            let listed = text.contains("Home") && text.contains("Old Stuff");
            if listed || tools.rpc.is_none() || std::time::Instant::now() > deadline {
                break (out, text);
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        let logs = || {
            format!(
                "{}\n{}",
                fs::read_to_string(server.dir.join("smbd.log")).unwrap_or_default(),
                fs::read_to_string(server.dir.join("dcerpcd.stderr")).unwrap_or_default()
            )
        };
        if tools.rpc.is_some() {
            assert!(out.status.success(), "{text}\n{}", logs());
            assert!(
                text.contains("Home") && text.contains("Old Stuff"),
                "{text}\n{}",
                logs()
            );
        } else {
            eprintln!("not checking the share list: no samba-dcerpcd\n{text}");
        }
        drop(rpc);
        assert!(
            !server.dir.join("ncalrpc/np/srvsvc").exists()
                || std::os::unix::net::UnixStream::connect(server.dir.join("ncalrpc/np/srvsvc"))
                    .is_err(),
            "samba-dcerpcd still running"
        );

        // The engine deletes the folder after each run, and again before
        // the next: through the links, never the Mac's folders themselves.
        assert!(server.dir.join("shares/Home").is_symlink());
        fs::remove_dir_all(&server.dir).unwrap();
        assert_eq!(
            fs::read_to_string(shares[0].path.join("hello.txt")).unwrap(),
            "from the Mac"
        );
        prepare(&tools, &tmp.path().join("smb"), &shares).unwrap();
        prepare(&tools, &tmp.path().join("smb"), &shares).unwrap();
        assert!(shares[0].path.join("hello.txt").is_file());
    }
}
