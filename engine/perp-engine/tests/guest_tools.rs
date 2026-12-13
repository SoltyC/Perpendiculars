// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine's agent link against the real guest tools session, over a
//! Unix socket standing in for QEMU's virtio-serial chardev.

use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use perp_engine::agent::{AgentLink, AgentOptions};
use perp_proto::{
    Channel, Hello, Incoming, Message, PROTOCOL_VERSION, Role, ShutdownMode, feature,
};
use perp_service::relay::Relay;
use perp_service::session::{self, Guest, GuestInfo, ShutdownError, Timing};

#[derive(Default)]
struct FakeWindows {
    times: Mutex<Vec<i64>>,
    shutdowns: Mutex<Vec<ShutdownMode>>,
    /// Someone is signed in: Windows refuses the service's shutdown.
    someone_signed_in: bool,
}

impl Guest for FakeWindows {
    fn info(&self) -> GuestInfo {
        GuestInfo {
            os_name: "Windows 11 Pro".into(),
            os_version: "24H2".into(),
            os_build: "26100.2605".into(),
            hostname: "PERP-E2E".into(),
            ip_addresses: vec!["10.0.2.15".into()],
            boot_drivers: vec!["viostor".into()],
            tools_digest: None,
        }
    }
    fn set_time(&self, unix_ms: i64) -> Result<(), String> {
        self.times.lock().unwrap().push(unix_ms);
        Ok(())
    }
    fn shutdown(&self, mode: ShutdownMode) -> Result<(), ShutdownError> {
        self.shutdowns.lock().unwrap().push(mode);
        if self.someone_signed_in {
            return Err(ShutdownError::SomeoneSignedIn);
        }
        Ok(())
    }
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn quiet(_: String) {}

#[test]
fn engine_and_guest_tools_agree() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start(socket, quiet);
    let windows = Arc::new(FakeWindows::default());

    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    let guest = windows.clone();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let reader = stream.try_clone().unwrap();
        let _ = session::run(reader, stream, guest, &timing, None);
    });

    wait_for("the handshake and guest info", || {
        let s = link.state();
        s.connected && s.hostname.is_some()
    });
    let s = link.state();
    assert!(
        s.software
            .unwrap()
            .starts_with("Perpendiculars Guest Tools")
    );
    assert_eq!(s.os_name.as_deref(), Some("Windows 11 Pro"));
    assert_eq!(s.os_build.as_deref(), Some("26100.2605"));
    assert_eq!(s.ip_addresses, vec!["10.0.2.15".to_string()]);
    assert_eq!(s.boot_drivers, vec!["viostor".to_string()]);
    for f in [feature::GUEST_INFO, feature::TIME_SYNC, feature::SHUTDOWN] {
        assert!(link.has(f), "{f} not agreed");
    }

    link.send(&Message::TimeSync {
        unix_ms: 1_800_000_000_000,
    })
    .unwrap();
    wait_for("the clock to be set", || {
        windows.times.lock().unwrap().as_slice() == [1_800_000_000_000]
    });

    link.send(&Message::Shutdown {
        mode: ShutdownMode::PowerOff,
    })
    .unwrap();
    wait_for("the shutdown request", || {
        windows.shutdowns.lock().unwrap().as_slice() == [ShutdownMode::PowerOff]
    });
    link.stop();
}

/// The resizable display end to end: the engine offers the feature, the
/// service passes it on for its per-user agent, and `SetDisplay` reaches
/// the agent. Each side's own tests use a peer offering every feature, so
/// only this test sees what the real engine offers.
#[test]
fn display_requests_reach_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start_with(
        socket,
        quiet,
        AgentOptions {
            display: true,
            ..AgentOptions::default()
        },
    );
    let relay = Arc::new(Relay::new());
    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    {
        let relay = relay.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = stream.try_clone().unwrap();
            let guest = Arc::new(FakeWindows::default());
            let _ = session::run(reader, stream, guest, &timing, Some(relay));
        });
    }
    wait_for("the handshake", || link.state().connected);
    assert!(
        !link.has(feature::DISPLAY),
        "no agent yet, so no display feature"
    );

    // The per-user agent connects to the service over its pipe.
    let (service_end, agent_end) = std::os::unix::net::UnixStream::pair().unwrap();
    {
        let relay = relay.clone();
        let writer = service_end.try_clone().unwrap();
        std::thread::spawn(move || relay.serve_agent(service_end, Box::new(writer)));
    }
    let mut agent = Channel::new(agent_end);
    agent
        .send(
            &Message::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "Perpendiculars Agent test".into(),
                features: vec![feature::DISPLAY.into()],
            }),
            &[],
        )
        .unwrap();
    wait_for("the display feature", || link.has(feature::DISPLAY));

    // A Retina window: its pixels, and the scaling, reach the agent.
    link.send(&Message::SetDisplay {
        width: 3024,
        height: 1888,
        scale_percent: 200,
    })
    .unwrap();
    loop {
        match agent.recv().unwrap().message {
            Incoming::Known(Message::SetDisplay {
                width,
                height,
                scale_percent,
            }) => {
                assert_eq!((width, height, scale_percent), (3024, 1888, 200));
                break;
            }
            Incoming::Known(other) => panic!("the agent got {other:?}"),
            Incoming::Unknown { .. } => {}
        }
    }
    link.stop();
}

/// With someone signed in, Windows refuses the service's shutdown (to the
/// service, that is another user): the agent, in their session, starts it
/// and the engine hears that it has.
#[test]
fn shuts_down_through_the_agent_when_someone_is_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start(socket, quiet);
    let relay = Arc::new(Relay::new());
    let windows = Arc::new(FakeWindows {
        someone_signed_in: true,
        ..FakeWindows::default()
    });
    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    {
        let (relay, guest) = (relay.clone(), windows.clone());
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = stream.try_clone().unwrap();
            let _ = session::run(reader, stream, guest, &timing, Some(relay));
        });
    }
    wait_for("the handshake", || link.state().connected);
    let (service_end, agent_end) = std::os::unix::net::UnixStream::pair().unwrap();
    {
        let relay = relay.clone();
        let writer = service_end.try_clone().unwrap();
        std::thread::spawn(move || relay.serve_agent(service_end, Box::new(writer)));
    }
    let mut agent = Channel::new(agent_end);
    agent
        .send(
            &Message::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "Perpendiculars Agent test".into(),
                features: vec![feature::INPUT.into()],
            }),
            &[],
        )
        .unwrap();
    wait_for("the agent", || link.has(feature::INPUT));

    link.request_shutdown(ShutdownMode::PowerOff).unwrap();
    loop {
        match agent.recv().unwrap().message {
            Incoming::Known(Message::Shutdown { mode }) => {
                assert_eq!(mode, ShutdownMode::PowerOff);
                break;
            }
            Incoming::Known(other) => panic!("the agent got {other:?}"),
            Incoming::Unknown { .. } => {}
        }
    }
    assert_eq!(*windows.shutdowns.lock().unwrap(), [ShutdownMode::PowerOff]);
    assert!(!link.state().shutdown_started, "not until Windows says so");
    agent.send(&Message::ShutdownStarted, &[]).unwrap();
    wait_for("Windows to say it is shutting down", || {
        link.state().shutdown_started
    });
    link.stop();
}

/// Guest tools that install updates into a folder, as Windows does.
struct UpdatableWindows {
    dir: std::path::PathBuf,
    restarts: Mutex<u32>,
}

impl Guest for UpdatableWindows {
    fn info(&self) -> GuestInfo {
        GuestInfo {
            tools_digest: Some(perp_service::update::installed_digest(&self.dir)),
            ..FakeWindows::default().info()
        }
    }
    fn set_time(&self, _: i64) -> Result<(), String> {
        Ok(())
    }
    fn shutdown(&self, _: ShutdownMode) -> Result<(), ShutdownError> {
        Ok(())
    }
    fn update_tools(&self, files: &[(String, Vec<u8>)]) -> Result<(), String> {
        perp_service::update::install(&self.dir, files)
    }
    fn restart_tools(&self) {
        *self.restarts.lock().unwrap() += 1;
    }
}

/// New guest tools from the Mac end up installed in "Windows".
#[test]
fn updates_the_guest_tools() {
    let dir = tempfile::tempdir().unwrap();
    let installed = dir.path().join("Program Files");
    std::fs::create_dir(&installed).unwrap();
    for name in perp_proto::TOOLS_FILES {
        std::fs::write(installed.join(name), format!("old {name}")).unwrap();
    }
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start(socket, quiet);
    let windows = Arc::new(UpdatableWindows {
        dir: installed.clone(),
        restarts: Mutex::new(0),
    });
    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    {
        let guest = windows.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = stream.try_clone().unwrap();
            let _ = session::run(reader, stream, guest, &timing, None);
        });
    }
    wait_for("guest info", || link.state().tools_digest.is_some());
    assert!(link.has(feature::TOOLS_UPDATE));
    let before = link.state().tools_digest.unwrap();

    // Large enough to take several reads on each side.
    let files: Vec<(String, Vec<u8>)> = perp_proto::TOOLS_FILES
        .iter()
        .enumerate()
        .map(|(i, name)| (name.to_string(), vec![i as u8 + 1; 3 << 20]))
        .collect();
    link.update_tools(&files, "9.9.9", Duration::from_secs(10))
        .unwrap();
    for (name, data) in &files {
        assert_eq!(&std::fs::read(installed.join(name)).unwrap(), data);
    }
    assert_eq!(*windows.restarts.lock().unwrap(), 1);
    let after = perp_service::update::installed_digest(&installed);
    assert_ne!(after, before);
    assert_eq!(
        after,
        perp_proto::tools_digest(|n| files.iter().find(|f| f.0 == n).map(|f| f.1.clone()))
    );
    link.stop();
}

/// The Mac lists Windows' apps and opens one, and a Mac file, through the
/// real service and relay; a stand-in for the user's agent answers.
#[test]
fn opens_apps_and_mac_files_in_windows() {
    use perp_engine::agent::SharedFolders;
    use perp_engine::apps::ShareLocation;
    use perp_proto::{MappedFolder, OpenTarget, SharedFolder, WindowsApp};

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("ada");
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/notes.txt"), "hi").unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = Arc::new(AgentLink::start_with(
        socket,
        quiet,
        AgentOptions {
            shared_folders: Some(SharedFolders {
                server: "10.0.2.4".into(),
                user: "perp".into(),
                password: "pw".into(),
                folders: vec![SharedFolder {
                    share: "Home".into(),
                    label: "Mac Home".into(),
                    read_only: false,
                }],
                locations: vec![ShareLocation {
                    share: "Home".into(),
                    folder: std::fs::canonicalize(&home).unwrap(),
                }],
            }),
            ..AgentOptions::default()
        },
    ));
    let relay = Arc::new(Relay::new());
    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    {
        let relay = relay.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = stream.try_clone().unwrap();
            let guest = Arc::new(FakeWindows::default());
            let _ = session::run(reader, stream, guest, &timing, Some(relay));
        });
    }
    wait_for("the handshake", || link.state().connected);
    assert_eq!(
        link.list_apps(Duration::from_secs(5)),
        Err(perp_engine::agent::AppsError::Unsupported(
            perp_proto::feature::APPS
        )),
        "no one signed in"
    );

    // Someone signs in: their agent connects and answers like Windows.
    let (service_end, agent_end) = std::os::unix::net::UnixStream::pair().unwrap();
    {
        let relay = relay.clone();
        let writer = service_end.try_clone().unwrap();
        std::thread::spawn(move || relay.serve_agent(service_end, Box::new(writer)));
    }
    let opened = Arc::new(Mutex::new(Vec::new()));
    {
        let opened = opened.clone();
        std::thread::spawn(move || {
            let mut agent = Channel::new(agent_end);
            agent
                .send(
                    &Message::Hello(Hello {
                        protocol_version: PROTOCOL_VERSION,
                        role: Role::Guest,
                        software: "Perpendiculars Agent test".into(),
                        features: vec![feature::APPS.into(), feature::SHARED_FOLDERS.into()],
                    }),
                    &[],
                )
                .unwrap();
            while let Ok(frame) = agent.recv() {
                let answer = match frame.message {
                    Incoming::Known(Message::SharedFolders { .. }) => {
                        Message::SharedFoldersMapped {
                            results: vec![MappedFolder {
                                share: "Home".into(),
                                drive: Some("Y:".into()),
                                error: None,
                            }],
                        }
                    }
                    Incoming::Known(Message::ListApps { request }) => Message::Apps {
                        request,
                        apps: vec![WindowsApp {
                            name: "Notepad".into(),
                            id: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into(),
                        }],
                        error: String::new(),
                    },
                    Incoming::Known(Message::Open { request, target }) => {
                        opened.lock().unwrap().push(target);
                        Message::Opened {
                            request,
                            ok: true,
                            detail: String::new(),
                        }
                    }
                    _ => continue,
                };
                agent.send(&answer, &[]).unwrap();
            }
        });
    }
    wait_for("the apps feature", || link.has(feature::APPS));
    wait_for("the drive", || {
        link.state()
            .shared_folders
            .first()
            .is_some_and(|m| m.drive.is_some())
    });

    let apps = link.list_apps(Duration::from_secs(5)).unwrap();
    assert_eq!(apps[0].name, "Notepad");
    link.open(
        OpenTarget::App {
            id: apps[0].id.clone(),
        },
        Duration::from_secs(5),
    )
    .unwrap();
    let path = link
        .windows_path(&home.join("Documents/notes.txt"))
        .unwrap();
    assert_eq!(path, r"Y:\Documents\notes.txt");
    link.open(OpenTarget::Path { path }, Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        *opened.lock().unwrap(),
        vec![
            OpenTarget::App {
                id: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into()
            },
            OpenTarget::Path {
                path: r"Y:\Documents\notes.txt".into()
            },
        ]
    );
    link.stop();
}
