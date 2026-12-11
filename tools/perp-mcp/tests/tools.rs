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
        }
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
            Request::Status => json!({
                "name": "Windows 11", "state": "running", "engine_pid": 1,
                "hypervisor_pid": 2, "accelerator": "hvf", "uptime_secs": 600,
                "watching_installer_prompt": false,
                "display": {"framebuffer": "/x", "width": 1920, "height": 1080, "connected": true},
            }),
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
    assert_eq!(names, ["vm_status", "screenshot"]);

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
    assert_eq!(names, ["vm_status", "screenshot"], "{list}");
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
