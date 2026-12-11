// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Windows' apps for the Mac: the Start menu's list, and opening an app or
//! a file for the signed-in user.
//!
//! The list comes from `Get-StartApps`, which Windows keeps for the Start
//! menu: desktop programs and Store apps alike, each with an application
//! ID that `shell:AppsFolder\<id>` starts. It runs in `perp-agent`, in the
//! user's session, so it is that user's Start menu and the apps open on
//! their desktop.
//!
//! Only running the script and opening are Windows-specific; the rest is
//! tested on any OS.

use perp_proto::{OpenTarget, WindowsApp};

/// Prints the Start menu's apps as a JSON array of `{Name, AppID}`, in
/// UTF-8 (PowerShell's pipe would use the OEM code page otherwise).
pub const START_APPS_SCRIPT: &str = "$ErrorActionPreference = 'Stop'\n\
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false\n\
ConvertTo-Json -Compress -InputObject @(Get-StartApps | Select-Object Name, AppID)\n";

/// The longest application ID or path accepted.
const MAX_TARGET: usize = 2048;

#[derive(serde::Deserialize)]
struct StartApp {
    #[serde(rename = "Name", default)]
    name: Option<String>,
    #[serde(rename = "AppID", default)]
    app_id: Option<String>,
}

/// Uninstallers and similar entries nobody opens from the Mac.
fn worth_listing(name: &str) -> bool {
    let lower = name.to_lowercase();
    !["uninstall", "deinstall", "désinstaller", "deinstallieren"]
        .iter()
        .any(|w| lower.contains(w))
}

/// The apps in [`START_APPS_SCRIPT`]'s output: named, without
/// uninstallers or repeats, sorted by name.
pub fn parse_start_apps(json: &str) -> Result<Vec<WindowsApp>, String> {
    let json = json.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return Ok(Vec::new());
    }
    // One app may come as an object rather than a list.
    let raw: Vec<StartApp> = match serde_json::from_str::<serde_json::Value>(json) {
        Ok(v @ serde_json::Value::Array(_)) => serde_json::from_value(v),
        Ok(v) => serde_json::from_value(v).map(|one| vec![one]),
        Err(e) => Err(e),
    }
    .map_err(|e| format!("the Start menu's list was unreadable: {e}"))?;
    let mut apps: Vec<WindowsApp> = raw
        .into_iter()
        .filter_map(|a| {
            let name = a.name?.trim().to_string();
            let id = a.app_id?.trim().to_string();
            (!name.is_empty() && check_text(&id).is_ok() && worth_listing(&name))
                .then_some(WindowsApp { name, id })
        })
        .collect();
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    apps.dedup();
    Ok(apps)
}

fn check_text(s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err("nothing to open".into());
    }
    if s.len() > MAX_TARGET {
        return Err("the name is too long".into());
    }
    if s.chars().any(char::is_control) {
        return Err("the name has control characters".into());
    }
    Ok(())
}

/// A Windows path an app can open: `X:\...` or `\\server\share\...`.
fn check_path(path: &str) -> Result<(), String> {
    check_text(path)?;
    let b = path.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let unc = path.starts_with(r"\\")
        && path[2..]
            .split('\\')
            .take(2)
            .filter(|p| !p.is_empty())
            .count()
            == 2;
    if !drive && !unc {
        return Err(format!("{path} is not a full Windows path"));
    }
    // Past "\\?\"-style prefixes, these never appear in a Windows path.
    if path[2..].contains(['"', '<', '>', '|', '?', '*']) || path[2..].contains(':') {
        return Err(format!("{path} is not a valid Windows path"));
    }
    Ok(())
}

/// What to hand the shell for `target`: `shell:AppsFolder\<id>` for an app,
/// the path for a file.
pub fn shell_target(target: &OpenTarget) -> Result<String, String> {
    match target {
        OpenTarget::App { id } => {
            check_text(id)?;
            Ok(format!(r"shell:AppsFolder\{id}"))
        }
        OpenTarget::Path { path } => {
            check_path(path)?;
            Ok(path.clone())
        }
    }
}

/// Runs [`START_APPS_SCRIPT`] and reads its list.
#[cfg(windows)]
pub fn start_apps() -> Result<Vec<WindowsApp>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let powershell = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let out = std::process::Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &crate::disk::encoded_command(START_APPS_SCRIPT),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("cannot run PowerShell: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Get-StartApps failed: {}",
            stderr.lines().next().unwrap_or("").trim()
        ));
    }
    parse_start_apps(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, id: &str) -> WindowsApp {
        WindowsApp {
            name: name.into(),
            id: id.into(),
        }
    }

    #[test]
    fn reads_the_start_menu() {
        // As Windows 11 prints it (with the BOM some hosts add).
        let json = "\u{feff}[{\"Name\":\"Word\",\"AppID\":\"{6D809377-6AF0-444B-8957-A3773F02200E}\\\\Microsoft Office\\\\root\\\\Office16\\\\WINWORD.EXE\"},\
            {\"Name\":\"Microsoft Edge\",\"AppID\":\"MSEdge\"},\
            {\"Name\":\"Uninstall Foo\",\"AppID\":\"{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}\\\\Foo\\\\unins000.exe\"},\
            {\"Name\":\"calculator\",\"AppID\":\"Microsoft.WindowsCalculator_8wekyb3d8bbwe!App\"},\
            {\"Name\":\"Microsoft Edge\",\"AppID\":\"MSEdge\"},\
            {\"Name\":\"\",\"AppID\":\"x\"},\
            {\"Name\":\"No id\"},\
            {\"Name\":\"Éditeur\",\"AppID\":\"Editor!App\"}]\r\n";
        assert_eq!(
            parse_start_apps(json).unwrap(),
            [
                app(
                    "calculator",
                    "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
                ),
                app("Microsoft Edge", "MSEdge"),
                app(
                    "Word",
                    r"{6D809377-6AF0-444B-8957-A3773F02200E}\Microsoft Office\root\Office16\WINWORD.EXE"
                ),
                app("Éditeur", "Editor!App"),
            ]
        );
        // One app comes as an object; none as nothing or [].
        assert_eq!(
            parse_start_apps("{\"Name\":\"Paint\",\"AppID\":\"Paint!App\"}").unwrap(),
            [app("Paint", "Paint!App")]
        );
        assert!(parse_start_apps("").unwrap().is_empty());
        assert!(parse_start_apps("[]").unwrap().is_empty());
        assert!(parse_start_apps("Get-StartApps : not found").is_err());
    }

    #[test]
    fn the_script_asks_for_utf8_json() {
        assert!(START_APPS_SCRIPT.contains("Get-StartApps"));
        assert!(START_APPS_SCRIPT.contains("UTF8Encoding $false"));
        assert!(START_APPS_SCRIPT.contains("-InputObject @("));
    }

    #[test]
    fn opens_apps_and_full_paths_only() {
        let open = |t: OpenTarget| shell_target(&t);
        assert_eq!(
            open(OpenTarget::App {
                id: "MSEdge".into()
            })
            .unwrap(),
            r"shell:AppsFolder\MSEdge"
        );
        for good in [
            r"Z:\Documents\Q3 plan.docx",
            r"z:\",
            r"\\10.0.2.4\Home\a b\c.txt",
            r"\\10.0.2.4\Home",
        ] {
            assert_eq!(
                open(OpenTarget::Path { path: good.into() }).unwrap(),
                good,
                "{good}"
            );
        }
        for bad in [
            "",
            "Documents\\a.txt",
            "Z:a.txt",
            "/Users/ada/a.txt",
            r"\\server",
            r"\\server\",
            r"Z:\a\b:c",
            r"Z:\a?.txt",
            "Z:\\a\nb",
            r#"Z:\a" /evil"#,
        ] {
            assert!(
                open(OpenTarget::Path { path: bad.into() }).is_err(),
                "{bad:?}"
            );
        }
        assert!(open(OpenTarget::App { id: String::new() }).is_err());
        assert!(open(OpenTarget::App { id: "a\0b".into() }).is_err());
        assert!(
            open(OpenTarget::App {
                id: "x".repeat(MAX_TARGET + 1)
            })
            .is_err()
        );
    }
}
