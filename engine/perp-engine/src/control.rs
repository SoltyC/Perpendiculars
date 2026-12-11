// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! AI agents' sessions (docs/decisions/0006-agent-control-over-mcp.md).
//!
//! `perp-mcp` makes its connection an agent's with `AgentBegin`. From then
//! on each request on that connection is checked here: within the scopes
//! the owner allowed (read from the VM's config when the session begins),
//! and not after the person pressed Stop. One agent at a time. When the
//! person uses the keyboard or pointer, the agent's input waits a moment:
//! the person always wins.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use perp_engine_api::{AgentSession, ApiError, Request};
use perp_vm::config::{AgentControl, AgentScope};

/// How long the agent's input waits after the person's.
pub const PERSON_WINS_FOR: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Control {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    holder: Option<Holder>,
    stopped: bool,
    next_id: u64,
    person_input: Option<Instant>,
}

struct Holder {
    id: u64,
    client: String,
    scopes: AgentControl,
    since: Instant,
}

/// The scope a request needs from an agent, or None when agents may not
/// send it at all.
pub fn scope_for(req: &Request) -> Option<AgentScope> {
    Some(match req {
        Request::Hello
        | Request::Status
        | Request::Screenshot { .. }
        | Request::ListWindows
        | Request::WaitScreenSettled { .. } => AgentScope::Observe,
        Request::Input { .. }
        | Request::SendKey { .. }
        | Request::TypeText { .. }
        | Request::PressKeys { .. }
        | Request::FocusWindow { .. }
        | Request::ListApps
        | Request::Open { .. }
        | Request::SetDisplaySize { .. } => AgentScope::Operate,
        Request::Shutdown { .. }
        | Request::Suspend
        | Request::Pause
        | Request::Resume
        | Request::PowerButton => AgentScope::Lifecycle,
        // Pulling the plug, the Mac's USB devices, the guest tools
        // themselves, and the person's controls are never the agent's.
        Request::Reset
        | Request::ForceStop
        | Request::UsbDevices
        | Request::UsbAttach { .. }
        | Request::UsbDetach { .. }
        | Request::UpdateGuestTools { .. }
        | Request::AgentBegin { .. }
        | Request::AgentStop
        | Request::AgentAllow => return None,
    })
}

fn is_input(req: &Request) -> bool {
    matches!(
        req,
        Request::Input { .. }
            | Request::SendKey { .. }
            | Request::TypeText { .. }
            | Request::PressKeys { .. }
            | Request::FocusWindow { .. }
    )
}

impl Control {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts an agent's session with what the VM's config allows now.
    pub fn begin(&self, client: &str, allowed: AgentControl) -> Result<u64, ApiError> {
        let mut st = self.state();
        if allowed.is_off() {
            return Err(ApiError::new(
                "agent_off",
                "the owner has not allowed AI agents to use this VM \
                 (perpctl agent NAME --allow observe,operate, or the app's Settings)",
            ));
        }
        if st.stopped {
            return Err(ApiError::new(
                "agent_stopped",
                "the person stopped AI agents for this VM",
            ));
        }
        if let Some(h) = &st.holder {
            return Err(ApiError::new(
                "agent_busy",
                format!("another AI agent ({}) is using this VM", h.client),
            ));
        }
        st.next_id += 1;
        let id = st.next_id;
        let client: String = client
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        crate::log(format!(
            "AI agent \"{client}\" began (may: {})",
            allowed.describe()
        ));
        st.holder = Some(Holder {
            id,
            client,
            scopes: allowed,
            since: Instant::now(),
        });
        Ok(id)
    }

    /// The connection of session `id` closed.
    pub fn end(&self, id: u64) {
        let mut st = self.state();
        if st.holder.as_ref().is_some_and(|h| h.id == id) {
            let h = st.holder.take().unwrap();
            crate::log(format!(
                "AI agent \"{}\" ended after {} s",
                h.client,
                h.since.elapsed().as_secs()
            ));
        }
    }

    /// Whether session `id` may send `req` now.
    pub fn check(&self, id: u64, req: &Request) -> Result<(), ApiError> {
        let st = self.state();
        let Some(h) = st.holder.as_ref().filter(|h| h.id == id) else {
            return Err(ApiError::new(
                "agent_stopped",
                "the person stopped this AI agent",
            ));
        };
        let Some(scope) = scope_for(req) else {
            return Err(ApiError::new("not_allowed", "AI agents may not do this"));
        };
        if !h.scopes.allows(scope) {
            return Err(ApiError::new(
                "not_allowed",
                format!(
                    "the owner has not allowed AI agents to {} (scope \"{}\")",
                    match scope {
                        AgentScope::Observe => "see this VM",
                        AgentScope::Operate => "use Windows",
                        AgentScope::Lifecycle => "start or stop this VM",
                    },
                    scope.as_str()
                ),
            ));
        }
        if is_input(req)
            && st
                .person_input
                .is_some_and(|t| t.elapsed() < PERSON_WINS_FOR)
        {
            return Err(ApiError::new(
                "person_active",
                "the person is using Windows; try again in a few seconds",
            ));
        }
        Ok(())
    }

    /// Input from the person (any connection that is not an agent's).
    pub fn person_used(&self, req: &Request) {
        if is_input(req) {
            self.state().person_input = Some(Instant::now());
        }
    }

    /// The person pressed Stop.
    pub fn stop(&self) {
        let mut st = self.state();
        st.stopped = true;
        if let Some(h) = st.holder.take() {
            crate::log(format!("the person stopped AI agent \"{}\"", h.client));
        } else {
            crate::log("the person stopped AI agents");
        }
    }

    pub fn allow(&self) {
        let mut st = self.state();
        if st.stopped {
            st.stopped = false;
            crate::log("the person allows AI agents again");
        }
    }

    pub fn session(&self) -> Option<AgentSession> {
        self.state().holder.as_ref().map(|h| AgentSession {
            client: h.client.clone(),
            secs: h.since.elapsed().as_secs(),
            scopes: h.scopes.scopes.iter().map(|s| s.as_str().into()).collect(),
        })
    }

    pub fn stopped(&self) -> bool {
        self.state().stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perp_engine_api::InputEvent;

    fn allow(text: &str) -> AgentControl {
        AgentControl::parse(text).unwrap()
    }

    fn click() -> Request {
        Request::Input {
            events: vec![InputEvent::Pointer {
                x: 1,
                y: 1,
                buttons: 1,
            }],
        }
    }

    #[test]
    fn one_agent_within_its_scopes() {
        let c = Control::default();
        assert_eq!(c.begin("a", allow("off")).unwrap_err().code, "agent_off");
        let id = c.begin("Claude", allow("observe")).unwrap();
        assert_eq!(
            c.begin("b", allow("observe")).unwrap_err().code,
            "agent_busy"
        );
        assert!(c.check(id, &Request::Status).is_ok());
        assert_eq!(c.check(id, &click()).unwrap_err().code, "not_allowed");
        assert_eq!(
            c.check(id, &Request::ForceStop).unwrap_err().code,
            "not_allowed"
        );
        assert_eq!(c.session().unwrap().client, "Claude");
        assert_eq!(c.session().unwrap().scopes, ["observe"]);
        c.end(id);
        assert!(c.session().is_none());
        let again = c.begin("b", allow("observe,operate")).unwrap();
        assert!(c.check(again, &click()).is_ok());
        // An old session's id is no longer good.
        assert_eq!(
            c.check(id, &Request::Status).unwrap_err().code,
            "agent_stopped"
        );
    }

    #[test]
    fn stop_ends_the_session_until_allowed() {
        let c = Control::default();
        let id = c.begin("a", allow("observe")).unwrap();
        c.stop();
        assert!(c.stopped());
        assert!(c.session().is_none());
        assert_eq!(
            c.check(id, &Request::Status).unwrap_err().code,
            "agent_stopped"
        );
        assert_eq!(
            c.begin("a", allow("observe")).unwrap_err().code,
            "agent_stopped"
        );
        c.allow();
        assert!(c.begin("a", allow("observe")).is_ok());
    }

    #[test]
    fn the_person_wins() {
        let c = Control::default();
        let id = c.begin("a", allow("operate")).unwrap();
        c.person_used(&Request::Status);
        assert!(c.check(id, &click()).is_ok());
        c.person_used(&click());
        assert_eq!(c.check(id, &click()).unwrap_err().code, "person_active");
        // Only input waits.
        assert!(c.check(id, &Request::ListApps).is_ok());
    }

    #[test]
    fn agents_never_get_the_persons_controls() {
        for req in [
            Request::AgentStop,
            Request::AgentAllow,
            Request::UsbDevices,
            Request::UpdateGuestTools { dir: "/x".into() },
        ] {
            assert_eq!(scope_for(&req), None, "{req:?}");
        }
    }
}
