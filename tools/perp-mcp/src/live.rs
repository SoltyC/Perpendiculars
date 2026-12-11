// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The real VM: one agent session with its engine (`AgentBegin`), kept
//! while it lasts and begun again after the VM restarts.

use std::path::Path;
use std::time::{Duration, Instant};

use perp_engine_api::{ClientError, EngineClient, Request};
use perp_vm::VmBundle;
use perp_vm::config::AgentControl;
use serde_json::Value;

use crate::tools::{STOPPED, ToolError, Vm};

pub struct LiveVm {
    name: String,
    /// The MCP client's name, given to the engine when a session begins.
    pub client: String,
    session: Option<EngineClient>,
    tmp: tempfile::TempDir,
}

impl LiveVm {
    pub fn new(name: &str) -> anyhow::Result<Self> {
        perp_client::find(name)?;
        Ok(LiveVm {
            name: name.into(),
            client: "an AI agent".into(),
            session: None,
            tmp: tempfile::Builder::new().prefix("perp-mcp").tempdir()?,
        })
    }

    fn bundle(&self) -> Result<VmBundle, ToolError> {
        Ok(perp_client::find(&self.name)?)
    }

    fn session(&mut self) -> Result<&mut EngineClient, ToolError> {
        if self.session.is_none() {
            let bundle = self.bundle()?;
            let mut client = perp_client::connect(&bundle)?;
            client
                .call(&Request::AgentBegin {
                    client: self.client.clone(),
                })
                .map_err(explain)?;
            self.session = Some(client);
        }
        Ok(self.session.as_mut().unwrap())
    }
}

/// Engine errors in words for the agent.
fn explain(e: ClientError) -> ToolError {
    match e {
        ClientError::Api(e) if e.code == "agent_stopped" => ToolError(STOPPED.into()),
        ClientError::Api(e) => ToolError(e.message),
        e => ToolError(e.to_string()),
    }
}

impl Vm for LiveVm {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn allowed(&self) -> AgentControl {
        self.bundle()
            .map(|b| b.config().agent_control.clone())
            .unwrap_or_default()
    }

    fn state(&self) -> String {
        match self.bundle() {
            Ok(b) if b.is_running() => "running",
            Ok(b) if b.is_suspended() => "suspended",
            _ => "stopped",
        }
        .into()
    }

    fn call(&mut self, req: Request) -> Result<Value, ToolError> {
        // A session from an earlier run of the VM fails once with a broken
        // connection: begin a new one and try again.
        for attempt in 0..2 {
            let result = self.session()?.call(&req);
            match result {
                Ok(v) => return Ok(v),
                Err(ClientError::Io(_) | ClientError::Protocol(_)) if attempt == 0 => {
                    self.session = None;
                }
                Err(e) => {
                    if matches!(&e, ClientError::Api(a) if a.code == "agent_stopped") {
                        self.session = None;
                    }
                    return Err(explain(e));
                }
            }
        }
        Err(ToolError("the VM's engine stopped answering".into()))
    }

    fn start(&mut self) -> Result<String, ToolError> {
        let bundle = self.bundle()?;
        let resuming = bundle.is_suspended();
        self.session = None;
        Ok(match perp_client::start(&bundle)? {
            perp_client::Started::AlreadyRunning => "The VM is already running.".into(),
            perp_client::Started::Started(_) if resuming => {
                "The VM is running again where it left off.".into()
            }
            perp_client::Started::Started(_) => {
                "The VM is starting; Windows takes a minute or so to boot. Take a screenshot \
                 to see where it is."
                    .into()
            }
        })
    }

    fn wait_stopped(&mut self, timeout: Duration) -> Result<(), ToolError> {
        self.session = None;
        let bundle = self.bundle()?;
        let deadline = Instant::now() + timeout;
        while bundle.is_running() {
            if Instant::now() >= deadline {
                return Err(ToolError(format!(
                    "The VM is still running after {} s.",
                    timeout.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    }

    fn temp_dir(&self) -> &Path {
        self.tmp.path()
    }

    fn set_client(&mut self, name: &str) {
        if self.client != name {
            self.client = name.into();
            self.session = None;
        }
    }
}
