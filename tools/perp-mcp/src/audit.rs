// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The audit log: every tool call an agent makes, one JSON object a line,
//! in the VM's `logs/agent.log` (`perpctl agent NAME --log`).

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Argument names whose values are not written down, only their length.
const SECRET_ARGS: &[&str] = &["text", "password", "value", "secret"];

pub struct Audit {
    pub path: PathBuf,
}

impl Audit {
    /// Appends one call. Errors writing the log are reported on stderr (the
    /// MCP client's log) and do not fail the call.
    pub fn record(
        &self,
        client: &str,
        tool: &str,
        args: &Value,
        error: Option<&str>,
        took: Duration,
    ) {
        let line = entry(now(), client, tool, args, error, took);
        let written = (|| -> std::io::Result<()> {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            writeln!(f, "{line}")
        })();
        if let Err(e) = written {
            eprintln!("perp-mcp: writing {}: {e}", self.path.display());
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn entry(
    secs: u64,
    client: &str,
    tool: &str,
    args: &Value,
    error: Option<&str>,
    took: Duration,
) -> String {
    let mut e = json!({
        "time": perp_vm::snapshot::format_utc(secs),
        "client": client,
        "tool": tool,
        "args": redact(args),
        "ok": error.is_none(),
        "ms": took.as_millis() as u64,
    });
    if let Some(err) = error {
        e["error"] = err.into();
    }
    e.to_string()
}

/// `args` with the values of secret-looking arguments replaced by their
/// length.
pub fn redact(args: &Value) -> Value {
    match args {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if SECRET_ARGS.contains(&k.as_str()) {
                        let n = v.as_str().map(|s| s.chars().count()).unwrap_or(0);
                        Value::String(format!("[{n} characters]"))
                    } else {
                        redact(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_one_line_per_call_and_hides_typed_text() {
        let line = entry(
            1_796_866_020,
            "Claude",
            "type_text",
            &json!({"text": "hunter2", "x": 3}),
            None,
            Duration::from_millis(12),
        );
        assert!(!line.contains("hunter2"), "{line}");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["args"]["text"], "[7 characters]");
        assert_eq!(v["args"]["x"], 3);
        assert_eq!(v["ok"], true);
        assert_eq!(v["ms"], 12);
        assert!(v.get("error").is_none());
        assert!(v["time"].as_str().unwrap().starts_with("2026-"));

        let failed = entry(0, "c", "click", &json!({}), Some("no"), Duration::ZERO);
        let v: Value = serde_json::from_str(&failed).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "no");
    }

    #[test]
    fn appends_to_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let audit = Audit {
            path: tmp.path().join("logs/agent.log"),
        };
        audit.record("c", "a", &json!({}), None, Duration::ZERO);
        audit.record("c", "b", &json!({}), Some("x"), Duration::ZERO);
        let text = std::fs::read_to_string(&audit.path).unwrap();
        assert_eq!(text.lines().count(), 2);
    }
}
