// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Growing C: into space added on the Mac (`perpctl set --disk 256G`).
//!
//! Perpendiculars installs Windows with C: as the last partition (the
//! recovery tools live inside it), so new space at the end of the disk can
//! always be added to C:. The service does that once each time it starts,
//! when at least [`MIN_GROWTH`] is free after C:.

/// Smaller gaps are left alone (partition alignment leaves a little).
pub const MIN_GROWTH: u64 = 1 << 30;

/// The PowerShell that extends C:. It prints one line saying what it did.
pub fn extend_script() -> String {
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         Update-HostStorageCache\n\
         $part = Get-Partition -DriveLetter C\n\
         $max = (Get-PartitionSupportedSize -DriveLetter C).SizeMax\n\
         if ($max -gt $part.Size + {MIN_GROWTH}) {{\n\
         \x20 Resize-Partition -DriveLetter C -Size $max\n\
         \x20 \"extended C: from $($part.Size) to $max bytes\"\n\
         }} else {{\n\
         \x20 \"C: fills its disk\"\n\
         }}\n"
    )
}

/// Runs [`extend_script`]; returns its output or why it failed.
#[cfg(windows)]
pub fn extend_system_drive() -> Result<String, String> {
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
            "-Command",
            &extend_script(),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("cannot run PowerShell: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(format!("{stdout} {}", stderr.trim()).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_extends_c_only_past_the_threshold() {
        let s = extend_script();
        assert!(s.contains("Resize-Partition -DriveLetter C -Size $max"));
        assert!(s.contains("$part.Size + 1073741824"));
        assert!(s.starts_with("$ErrorActionPreference = 'Stop'\n"));
        // Balanced braces, so PowerShell parses it.
        assert_eq!(s.matches('{').count(), s.matches('}').count());
        assert!(s.lines().all(|l| !l.ends_with(' ')));
    }

    /// PowerShell's own parser accepts the script (it is not run).
    #[cfg(windows)]
    #[test]
    fn powershell_parses_the_script() {
        let check = format!(
            "$errors = $null; \
             [void][System.Management.Automation.Language.Parser]::ParseInput(@'\n{}'@, [ref]$null, [ref]$errors); \
             if ($errors.Count) {{ $errors | ForEach-Object {{ $_.Message }}; exit 1 }}",
            extend_script()
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &check])
            .output()
            .expect("PowerShell runs");
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
