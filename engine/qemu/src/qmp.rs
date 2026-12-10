// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! A small synchronous QMP (QEMU Machine Protocol) client.
//!
//! QMP is line-delimited JSON over a Unix socket. Replies and asynchronous
//! events share the connection; events that arrive while waiting for a reply
//! are queued and handed out by [`Qmp::next_event`].

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
pub enum QmpError {
    #[error("QMP I/O: {0}")]
    Io(#[from] io::Error),
    #[error("QMP connection closed")]
    Closed,
    #[error("QMP sent invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("QEMU refused {command}: {class}: {desc}")]
    Command {
        command: String,
        class: String,
        desc: String,
    },
    #[error("timed out waiting for QMP")]
    Timeout,
}

/// A QMP event, e.g. `SHUTDOWN`, `STOP`, `RESUME`, `POWERDOWN`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: Value,
}

pub struct Qmp {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    partial: String,
    events: VecDeque<Event>,
    next_id: u64,
}

impl Qmp {
    /// Connects, retrying until `timeout` (QEMU creates the socket shortly
    /// after it starts), then negotiates capabilities.
    pub fn connect(path: &Path, timeout: Duration) -> Result<Self, QmpError> {
        let deadline = Instant::now() + timeout;
        let stream = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e)
                    if Instant::now() < deadline
                        && matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) if Instant::now() >= deadline => {
                    return Err(if e.kind() == io::ErrorKind::NotFound {
                        QmpError::Timeout
                    } else {
                        e.into()
                    });
                }
                Err(e) => return Err(e.into()),
            }
        };
        let mut qmp = Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            partial: String::new(),
            events: VecDeque::new(),
            next_id: 1,
        };
        // Greeting: {"QMP": {"version": ..., "capabilities": [...]}}
        let greeting = qmp
            .read_message(Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_secs(1)),
            ))?
            .ok_or(QmpError::Timeout)?;
        if greeting.get("QMP").is_none() {
            return Err(QmpError::Command {
                command: "greeting".into(),
                class: "Protocol".into(),
                desc: format!("unexpected greeting {greeting}"),
            });
        }
        qmp.execute("qmp_capabilities", None)?;
        Ok(qmp)
    }

    /// Runs a command and returns its `return` value.
    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> Result<Value, QmpError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({ "execute": command, "id": id });
        if let Some(args) = arguments {
            msg["arguments"] = args;
        }
        let mut line = serde_json::to_string(&msg)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;

        loop {
            let reply = self
                .read_message(Some(Duration::from_secs(30)))?
                .ok_or(QmpError::Timeout)?;
            if reply.get("event").is_some() {
                self.queue_event(reply);
                continue;
            }
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // a reply to a command we gave up on
            }
            if let Some(err) = reply.get("error") {
                return Err(QmpError::Command {
                    command: command.to_string(),
                    class: err["class"].as_str().unwrap_or("Error").to_string(),
                    desc: err["desc"].as_str().unwrap_or("").to_string(),
                });
            }
            return Ok(reply.get("return").cloned().unwrap_or(Value::Null));
        }
    }

    /// Next event: a queued one, or one read within `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, QmpError> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.read_message(Some(left))? {
                Some(msg) if msg.get("event").is_some() => {
                    self.queue_event(msg);
                    return Ok(self.events.pop_front());
                }
                Some(_) => continue,
                None => return Ok(None),
            }
        }
    }

    fn queue_event(&mut self, msg: Value) {
        self.events.push_back(Event {
            name: msg["event"].as_str().unwrap_or_default().to_string(),
            data: msg.get("data").cloned().unwrap_or(Value::Null),
        });
    }

    /// Reads one JSON line. `Ok(None)` on timeout; a partial line is kept for
    /// the next call.
    fn read_message(&mut self, timeout: Option<Duration>) -> Result<Option<Value>, QmpError> {
        if let Err(e) = self
            .reader
            .get_ref()
            .set_read_timeout(timeout.map(|t| t.max(Duration::from_millis(1))))
        {
            // macOS refuses socket options (EINVAL) once the peer has hung up.
            return Err(if e.kind() == io::ErrorKind::InvalidInput {
                QmpError::Closed
            } else {
                e.into()
            });
        }
        loop {
            match self.reader.read_line(&mut self.partial) {
                Ok(0) => return Err(QmpError::Closed),
                Ok(_) if self.partial.ends_with('\n') => {
                    let line = std::mem::take(&mut self.partial);
                    if line.trim().is_empty() {
                        continue;
                    }
                    return Ok(Some(serde_json::from_str(&line)?));
                }
                Ok(_) => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // macOS reports a peer hanging up as a reset; it is still a hang-up.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
                    ) =>
                {
                    return Err(QmpError::Closed);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// A fake QEMU that answers a scripted conversation.
    fn fake_qemu(
        path: &Path,
        script: Vec<(&'static str, Vec<String>)>,
    ) -> std::thread::JoinHandle<()> {
        let listener = UnixListener::bind(path).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut w = stream.try_clone().unwrap();
            let mut r = BufReader::new(stream);
            writeln!(w, r#"{{"QMP": {{"version": {{}}, "capabilities": []}}}}"#).unwrap();
            for (expect, replies) in script {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let msg: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(msg["execute"], expect);
                let id = msg["id"].clone();
                for reply in replies {
                    writeln!(w, "{}", reply.replace("$ID", &id.to_string())).unwrap();
                }
            }
        })
    }

    #[test]
    fn commands_events_and_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("qmp.sock");
        let server = fake_qemu(
            &sock,
            vec![
                ("qmp_capabilities", vec![r#"{"return": {}, "id": $ID}"#.into()]),
                (
                    "query-status",
                    vec![
                        r#"{"event": "STOP", "data": {}, "timestamp": {"seconds": 1, "microseconds": 0}}"#.into(),
                        r#"{"return": {"status": "paused", "running": false}, "id": $ID}"#.into(),
                    ],
                ),
                (
                    "bogus",
                    vec![r#"{"error": {"class": "CommandNotFound", "desc": "The command bogus has not been found"}, "id": $ID}"#.into()],
                ),
            ],
        );
        let mut qmp = Qmp::connect(&sock, Duration::from_secs(5)).unwrap();
        let status = qmp.execute("query-status", None).unwrap();
        assert_eq!(status["status"], "paused");
        let ev = qmp.next_event(Duration::from_millis(10)).unwrap().unwrap();
        assert_eq!(ev.name, "STOP");
        match qmp.execute("bogus", None) {
            Err(QmpError::Command { class, .. }) => assert_eq!(class, "CommandNotFound"),
            other => panic!("expected error, got {other:?}"),
        }
        // The fake QEMU hangs up after its script, which must surface as Closed.
        server.join().unwrap();
        let end = qmp.next_event(Duration::from_millis(500));
        assert!(matches!(end, Err(QmpError::Closed)), "got {end:?}");
    }

    #[test]
    fn connect_times_out_without_server() {
        let tmp = tempfile::tempdir().unwrap();
        let err = Qmp::connect(&tmp.path().join("none.sock"), Duration::from_millis(200))
            .err()
            .unwrap();
        assert!(matches!(err, QmpError::Timeout), "{err:?}");
    }
}
