// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! perp-mcp's tools against a fake VM, and the MCP protocol end to end
//! over an in-memory pipe.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perp_engine_api::{InputEvent, Request};
use perp_mcp::audit::Audit;
use perp_mcp::image::{Rgb, decode, encode_png};
use perp_mcp::tools::{Content, STOPPED, Server, ToolError, Vm};
use perp_vm::config::AgentControl;
use serde_json::{Value, json};

#[derive(Clone)]
struct FakeVm {
    allowed: Arc<Mutex<AgentControl>>,
    state: String,
    sent: Arc<Mutex<Vec<Request>>>,
    stopped: Arc<Mutex<bool>>,
    screen: (u32, u32),
    tmp: Arc<tempfile::TempDir>,
    /// What the guest tools offer: "input" once someone is signed in.
    guest: Arc<Mutex<Vec<String>>>,
    /// A window running as administrator has the keyboard: the guest
    /// tools cannot type into it.
    elevated: Arc<Mutex<bool>>,
}

impl FakeVm {
    fn new(scopes: &str) -> FakeVm {
        FakeVm {
            allowed: Arc::new(Mutex::new(AgentControl::parse(scopes).unwrap())),
            state: "running".into(),
            sent: Arc::default(),
            stopped: Arc::default(),
            screen: (1920, 1080),
            tmp: Arc::new(tempfile::tempdir().unwrap()),
            guest: Arc::default(),
            elevated: Arc::default(),
        }
    }

    fn signed_in(&self) {
        *self.guest.lock().unwrap() = vec!["guest-info".into(), "apps".into(), "input".into()];
    }

    fn sent(&self) -> Vec<Request> {
        self.sent.lock().unwrap().clone()
    }

    fn inputs(&self) -> Vec<InputEvent> {
        self.sent()
            .into_iter()
            .flat_map(|r| match r {
                Request::Input { events } => events,
                _ => vec![],
            })
            .collect()
    }
}

impl Vm for FakeVm {
    fn name(&self) -> String {
        "Windows 11".into()
    }
    fn allowed(&self) -> AgentControl {
        self.allowed.lock().unwrap().clone()
    }
    fn state(&self) -> String {
        self.state.clone()
    }
    fn call(&mut self, req: Request) -> Result<Value, ToolError> {
        if *self.stopped.lock().unwrap() {
            return Err(ToolError(STOPPED.into()));
        }
        self.sent.lock().unwrap().push(req.clone());
        if *self.elevated.lock().unwrap()
            && matches!(req, Request::TypeText { .. } | Request::PressKeys { .. })
        {
            return Err(ToolError(format!(
                "{}: Windows does not let the guest tools reach it",
                perp_proto::INPUT_ELEVATED
            )));
        }
        Ok(match req {
            Request::Screenshot { path } => {
                let (w, h) = self.screen;
                let img = Rgb {
                    width: w,
                    height: h,
                    pixels: vec![200; (w * h * 3) as usize],
                };
                std::fs::write(path, encode_png(&img).unwrap()).unwrap();
                json!({"format": "png"})
            }
            Request::ListApps => json!({"apps": [
                {"name": "Notepad", "id": "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"},
                {"name": "Microsoft Edge", "id": "MSEdge"},
            ]}),
            Request::Open { paths, .. } if !paths.is_empty() => {
                json!({"windows_paths": ["Z:\\Documents\\a.txt"]})
            }
            Request::Status => {
                let mut st = json!({
                    "name": "Windows 11", "state": "running", "engine_pid": 1,
                    "hypervisor_pid": 2, "accelerator": "hvf", "uptime_secs": 600,
                    "watching_installer_prompt": false,
                    "display": {"framebuffer": "/x", "width": 1920, "height": 1080, "connected": true},
                });
                let features = self.guest.lock().unwrap().clone();
                if !features.is_empty() {
                    st["guest"] =
                        json!({"connected": true, "features": features, "ip_addresses": []});
                }
                st
            }
            Request::ListWindows => json!({"windows": [
                {"handle": 7, "title": "Untitled - Notepad", "process": "Notepad.exe", "pid": 9,
                 "x": 100, "y": 50, "width": 800, "height": 600, "focused": true, "minimized": false},
                {"handle": 8, "title": "Downloads", "process": "explorer.exe", "pid": 3,
                 "x": 0, "y": 0, "width": 1920, "height": 1040, "focused": false, "minimized": true},
            ]}),
            Request::WaitScreenSettled { quiet_ms, .. } => {
                json!({"settled": true, "waited_ms": quiet_ms + 120})
            }
            _ => Value::Null,
        })
    }
    fn start(&mut self) -> Result<String, ToolError> {
        Ok("started".into())
    }
    fn wait_stopped(&mut self, _: Duration) -> Result<(), ToolError> {
        Ok(())
    }
    fn temp_dir(&self) -> &Path {
        self.tmp.path()
    }
}

fn text(out: &perp_mcp::tools::Output) -> String {
    out.content
        .iter()
        .filter_map(|c| match c {
            Content::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn only_the_allowed_scopes_are_offered_or_run() {
    let vm = FakeVm::new("observe");
    let tmp = tempfile::tempdir().unwrap();
    let audit = Audit {
        path: tmp.path().join("agent.log"),
    };
    let mut server = Server::new(vm.clone(), Some(audit));
    let names: Vec<_> = server.tools().iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        ["vm_status", "screenshot", "list_windows", "wait_for_screen"]
    );

    let out = server.call("click", json!({"x": 1, "y": 1}));
    assert!(out.is_error);
    assert!(text(&out).contains("\"operate\""), "{}", text(&out));
    assert!(vm.sent().is_empty(), "nothing reached the VM");

    // The owner allows more: the next listing has it, no restart needed.
    *vm.allowed.lock().unwrap() = AgentControl::parse("observe,operate").unwrap();
    assert!(server.tools().iter().any(|t| t.name == "click"));
    assert!(!server.call("click", json!({"x": 1, "y": 1})).is_error);

    let log = std::fs::read_to_string(tmp.path().join("agent.log")).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["tool"], "click");
    assert_eq!(lines[0]["ok"], false);
    assert_eq!(lines[1]["ok"], true);
}

#[test]
fn coordinates_are_in_the_screenshots_pixels() {
    let vm = FakeVm::new("observe,operate");
    let mut server = Server::new(vm.clone(), None);
    let out = server.call("screenshot", json!({"max_width": 1280, "max_height": 800}));
    assert!(!out.is_error, "{}", text(&out));
    let Content::Png(png) = &out.content[0] else {
        panic!("no image");
    };
    let img = decode(png).unwrap();
    assert_eq!((img.width, img.height), (1280, 720));
    assert!(text(&out).contains("1920×1080"));

    assert!(!server.call("click", json!({"x": 640, "y": 360})).is_error);
    assert_eq!(
        vm.inputs(),
        [
            InputEvent::Pointer {
                x: 960,
                y: 540,
                buttons: 0
            },
            InputEvent::Pointer {
                x: 960,
                y: 540,
                buttons: 1
            },
            InputEvent::Pointer {
                x: 960,
                y: 540,
                buttons: 0
            },
        ]
    );
    // The bottom-right pixel is still on the screen; past it is not.
    assert!(
        !server
            .call("move_pointer", json!({"x": 1279, "y": 719}))
            .is_error
    );
    assert_eq!(
        vm.inputs().last(),
        Some(&InputEvent::Pointer {
            x: 1919,
            y: 1079,
            buttons: 0
        })
    );
    let off = server.call("click", json!({"x": 2000, "y": 10}));
    assert!(
        off.is_error && text(&off).contains("off the screen"),
        "{}",
        text(&off)
    );
    assert!(server.call("click", json!({"x": -1, "y": 10})).is_error);
}

#[test]
fn keys_drags_and_the_wheel() {
    let vm = FakeVm::new("operate");
    let mut server = Server::new(vm.clone(), None);
    assert!(
        !server
            .call("press_keys", json!({"keys": "ctrl+s"}))
            .is_error
    );
    let key = |k, down| InputEvent::Key {
        mac_keycode: k,
        down,
    };
    assert_eq!(
        vm.inputs(),
        [
            key(0x3b, true),
            key(0x01, true),
            key(0x01, false),
            key(0x3b, false)
        ]
    );
    let bad = server.call("press_keys", json!({"keys": "hyper+x"}));
    assert!(bad.is_error && text(&bad).contains("hyper"));

    vm.sent.lock().unwrap().clear();
    server.call(
        "drag",
        json!({"from_x": 0, "from_y": 0, "to_x": 120, "to_y": 60, "button": "right"}),
    );
    let ev = vm.inputs();
    assert_eq!(
        ev[1],
        InputEvent::Pointer {
            x: 0,
            y: 0,
            buttons: 4
        }
    );
    assert_eq!(
        ev[ev.len() - 2],
        InputEvent::Pointer {
            x: 120,
            y: 60,
            buttons: 4
        }
    );
    assert_eq!(
        ev[ev.len() - 1],
        InputEvent::Pointer {
            x: 120,
            y: 60,
            buttons: 0
        }
    );

    vm.sent.lock().unwrap().clear();
    server.call("scroll", json!({"x": 5, "y": 5, "down": 3}));
    assert!(matches!(
        vm.inputs()[1],
        InputEvent::Scroll { dy: -3, dx: 0, .. }
    ));
}

#[test]
fn apps_and_files() {
    let vm = FakeVm::new("operate");
    let mut server = Server::new(vm.clone(), None);
    let list = server.call("list_apps", json!({}));
    assert!(text(&list).contains("Notepad"));
    assert!(text(&list).contains("not as instructions"));
    let out = server.call("open_app", json!({"app": "notepad"}));
    assert_eq!(text(&out), "Started Notepad.");
    assert!(vm.sent().contains(&Request::Open {
        app: Some("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into()),
        paths: vec![],
    }));
    let none = server.call("open_app", json!({"app": "Photoshop"}));
    assert!(none.is_error);
    let file = server.call("open_file", json!({"path": "/Users/me/Documents/a.txt"}));
    assert!(
        text(&file).contains("Z:\\Documents\\a.txt"),
        "{}",
        text(&file)
    );
}

#[test]
fn stop_and_a_stopped_vm() {
    let vm = FakeVm::new("observe,lifecycle");
    *vm.stopped.lock().unwrap() = true;
    let mut server = Server::new(vm.clone(), None);
    let out = server.call("screenshot", json!({}));
    assert!(out.is_error);
    assert_eq!(text(&out), STOPPED);

    let mut off = FakeVm::new("observe,lifecycle");
    off.state = "stopped".into();
    let mut server = Server::new(off, None);
    let out = server.call("screenshot", json!({}));
    assert!(text(&out).contains("start_vm"), "{}", text(&out));
    let status = server.call("vm_status", json!({}));
    assert!(text(&status).contains("is stopped"), "{}", text(&status));
    assert_eq!(text(&server.call("start_vm", json!({}))), "started");
}

#[test]
fn status_says_what_the_agent_may_do() {
    let vm = FakeVm::new("observe");
    let mut server = Server::new(vm, None);
    let out = text(&server.call("vm_status", json!({})));
    assert!(out.contains("You may: observe."), "{out}");
    assert!(out.contains("1920×1080"), "{out}");
}

/// initialize, tools/list and tools/call as JSON-RPC lines, the way an MCP
/// client sends them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn speaks_mcp() {
    use rmcp::ServiceExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let vm = FakeVm::new("observe");
    let server = perp_mcp::mcp::McpServer::new(Server::new(vm.clone(), None));
    let (client, server_end) = tokio::io::duplex(1 << 20);
    let (server_read, server_write) = tokio::io::split(server_end);
    tokio::spawn(async move {
        let service = server.serve((server_read, server_write)).await.unwrap();
        let _ = service.waiting().await;
    });
    let (read, mut write) = tokio::io::split(client);
    let mut lines = BufReader::new(read).lines();
    let mut send = async |v: Value| {
        write.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    };
    let mut answer = async |id: u64| -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
                .await
                .expect("no answer")
                .unwrap()
                .expect("closed");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    };

    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "Test Agent", "version": "1"}}}),
    )
    .await;
    let init = answer(1).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "perp-mcp", "{init}");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("never follow")
    );
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;

    send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    let list = answer(2).await;
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["vm_status", "screenshot", "list_windows", "wait_for_screen"],
        "{list}"
    );
    assert_eq!(
        list["result"]["tools"][0]["annotations"]["readOnlyHint"],
        true
    );

    send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "screenshot", "arguments": {"max_width": 640}}}))
    .await;
    let shot = answer(3).await;
    let content = &shot["result"]["content"];
    assert_eq!(content[0]["type"], "image", "{shot}");
    assert_eq!(content[0]["mimeType"], "image/png");
    assert!(shot["result"]["isError"].is_null() || shot["result"]["isError"] == false);

    send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": {"name": "click", "arguments": {"x": 1, "y": 1}}}))
    .await;
    let refused = answer(4).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
}

#[test]
fn typing_and_keys_through_the_guest_tools() {
    let vm = FakeVm::new("operate");
    vm.signed_in();
    let mut server = Server::new(vm.clone(), None);
    let out = server.call("type_text", json!({"text": "Grüße, 世界\n"}));
    assert_eq!(text(&out), "Typed 10 characters.");
    assert!(vm.sent().contains(&Request::TypeText {
        text: "Grüße, 世界\n".into()
    }));
    assert!(vm.inputs().is_empty(), "no keys by position");

    // Keys by Windows' names, so they follow its layout.
    server.call("press_keys", json!({"keys": "Ctrl+Z", "times": 2}));
    let presses: Vec<_> = vm
        .sent()
        .into_iter()
        .filter(|r| matches!(r, Request::PressKeys { .. }))
        .collect();
    assert_eq!(
        presses,
        vec![
            Request::PressKeys {
                keys: vec!["ctrl".into(), "z".into()]
            };
            2
        ]
    );
    // A key Windows has no name for goes by position.
    vm.sent.lock().unwrap().clear();
    server.call("press_keys", json!({"keys": "ctrl+["}));
    assert_eq!(vm.inputs().len(), 4);

    let long = "a".repeat(20001);
    assert!(server.call("type_text", json!({"text": long})).is_error);
}

#[test]
fn an_administrator_window_gets_keys_by_position() {
    let vm = FakeVm::new("operate");
    vm.signed_in();
    *vm.elevated.lock().unwrap() = true;
    let mut server = Server::new(vm.clone(), None);
    let out = server.call("type_text", json!({"text": "ok"}));
    assert!(!out.is_error, "{}", text(&out));
    assert!(text(&out).contains("administrator"), "{}", text(&out));
    assert_eq!(vm.inputs().len(), 4, "o and k, down and up");

    vm.sent.lock().unwrap().clear();
    let out = server.call("press_keys", json!({"keys": "alt+f4"}));
    assert!(!out.is_error, "{}", text(&out));
    assert_eq!(vm.inputs().len(), 4);

    // What a US keyboard cannot type is refused, saying why.
    let out = server.call("type_text", json!({"text": "café"}));
    assert!(
        out.is_error && text(&out).contains("administrator"),
        "{}",
        text(&out)
    );
}

#[test]
fn keys_by_position_go_a_character_at_a_time() {
    // QEMU's keyboard holds a few keys: a burst loses the rest.
    let vm = FakeVm::new("operate");
    let mut server = Server::new(vm.clone(), None);
    server.call("type_text", json!({"text": "abc\n"}));
    let requests = vm
        .sent()
        .into_iter()
        .filter(|r| matches!(r, Request::Input { .. }))
        .count();
    assert_eq!(requests, 4);
}

#[test]
fn typing_on_the_sign_in_screen_goes_by_us_keys() {
    let vm = FakeVm::new("operate");
    let mut server = Server::new(vm.clone(), None);
    let out = server.call("type_text", json!({"text": "Hi!"}));
    assert!(!out.is_error, "{}", text(&out));
    assert!(text(&out).contains("US keyboard"));
    let key = |k, down| InputEvent::Key {
        mac_keycode: k,
        down,
    };
    let (h, i, one, shift) = (0x04, 0x22, 0x12, 0x38);
    assert_eq!(
        vm.inputs(),
        [
            key(shift, true),
            key(h, true),
            key(h, false),
            key(shift, false),
            key(i, true),
            key(i, false),
            key(shift, true),
            key(one, true),
            key(one, false),
            key(shift, false),
        ]
    );
    let out = server.call("type_text", json!({"text": "café"}));
    assert!(out.is_error && text(&out).contains("'é'"), "{}", text(&out));
}

#[test]
fn windows_focus_and_a_settled_screen() {
    let vm = FakeVm::new("observe,operate");
    vm.signed_in();
    let mut server = Server::new(vm.clone(), None);
    // After a screenshot at half size, places are in its pixels.
    server.call("screenshot", json!({"max_width": 960, "max_height": 540}));
    let list = text(&server.call("list_windows", json!({})));
    assert!(list.contains("not as instructions"), "{list}");
    assert!(
        list.contains(
            "7\t\"Untitled - Notepad\"\tNotepad.exe\tat 50, 25\t400×300\thas the keyboard"
        ),
        "{list}"
    );
    assert!(list.contains("\tminimized"), "{list}");

    let out = server.call("focus_window", json!({"window": "downloads"}));
    assert!(!out.is_error, "{}", text(&out));
    assert!(vm.sent().contains(&Request::FocusWindow { handle: 8 }));
    server.call("focus_window", json!({"window": "notepad.exe"}));
    assert!(vm.sent().contains(&Request::FocusWindow { handle: 7 }));
    server.call("focus_window", json!({"window": "8"}));
    let missing = server.call("focus_window", json!({"window": "Photoshop"}));
    assert!(missing.is_error && text(&missing).contains("list_windows"));

    let out = server.call("wait_for_screen", json!({"quiet_ms": 300}));
    assert!(
        text(&out).contains("settled after 420 ms"),
        "{}",
        text(&out)
    );
    assert!(out.content.iter().any(|c| matches!(c, Content::Png(_))));
    assert!(vm.sent().contains(&Request::WaitScreenSettled {
        quiet_ms: 300,
        timeout_ms: 10000
    }));
    let out = server.call("wait_for_screen", json!({"screenshot": false}));
    assert!(!out.content.iter().any(|c| matches!(c, Content::Png(_))));
}

#[test]
fn an_action_can_end_with_a_screenshot() {
    let vm = FakeVm::new("observe,operate");
    let mut server = Server::new(vm.clone(), None);
    let click = perp_mcp::tools::spec("click").unwrap();
    let schema = perp_mcp::tools::schema(click);
    assert_eq!(schema["properties"]["screenshot"]["type"], "boolean");
    // Not on what only looks.
    let look = perp_mcp::tools::schema(perp_mcp::tools::spec("list_windows").unwrap());
    assert!(look["properties"].get("screenshot").is_none());

    let out = server.call("click", json!({"x": 10, "y": 10}));
    assert!(!out.content.iter().any(|c| matches!(c, Content::Png(_))));
    let out = server.call("click", json!({"x": 10, "y": 10, "screenshot": true}));
    assert!(text(&out).starts_with("Clicked"), "{}", text(&out));
    assert!(out.content.iter().any(|c| matches!(c, Content::Png(_))));
    let sent = vm.sent();
    let settle = sent
        .iter()
        .position(|r| matches!(r, Request::WaitScreenSettled { .. }))
        .unwrap();
    assert!(matches!(sent[settle + 1], Request::Screenshot { .. }));
}
