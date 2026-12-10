// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Growing C: into space added on the Mac (`perpctl set --disk 256G`).
//!
//! The answer file makes C: the last partition, but Windows Setup (seen
//! with build 26300) then shrinks C: to put its Recovery partition after it,
//! which would stop C: from growing. So when the new space lies past a
//! Recovery partition that directly follows C:, the service moves Windows
//! RE into C: (`reagentc /disable` copies it to
//! `C:\Windows\System32\Recovery`), deletes that partition, grows C: and
//! turns Windows RE back on, now kept on C:. This is Microsoft's own
//! procedure for resizing around Windows RE. The service checks once each
//! time it starts, and does nothing unless at least [`MIN_GROWTH`] would be
//! gained.

/// Smaller gaps are left alone (partition alignment leaves a little).
pub const MIN_GROWTH: u64 = 1 << 30;

/// The GPT type of a Windows Recovery partition.
pub const RECOVERY_GPT_TYPE: &str = "{de94bba4-06d1-4d40-a16a-bfd50179d6ac}";

/// The PowerShell that extends C:. It prints one line saying what it did.
pub fn extend_script() -> String {
    r#"$ErrorActionPreference = 'Stop'
Update-HostStorageCache
$part = Get-Partition -DriveLetter C
$max = (Get-PartitionSupportedSize -DriveLetter C).SizeMax
$moved = ''
if ($max -le $part.Size + MIN) {
  # Space past a Recovery partition right after C: (Windows Setup puts one there).
  $disk = Get-Disk -Number $part.DiskNumber
  $next = Get-Partition -DiskNumber $part.DiskNumber | Where-Object { $_.Offset -gt $part.Offset } | Sort-Object Offset | Select-Object -First 1
  if ($next -and $next.GptType -eq 'RECOVERY' -and $next.Offset -le $part.Offset + $part.Size + MIN -and $disk.Size - ($next.Offset + $next.Size) -gt MIN) {
    # Through cmd: PowerShell 5 stops on a program's stderr under 'Stop'.
    $out = cmd.exe /c 'reagentc.exe /disable 2>&1'
    if ($LASTEXITCODE -ne 0) { throw "reagentc /disable: $out" }
    try {
      Remove-Partition -DiskNumber $part.DiskNumber -PartitionNumber $next.PartitionNumber -Confirm:$false
    } catch {
      cmd.exe /c 'reagentc.exe /enable 2>&1' | Out-Null
      throw
    }
    Update-HostStorageCache
    $max = (Get-PartitionSupportedSize -DriveLetter C).SizeMax
    $out = cmd.exe /c 'reagentc.exe /enable 2>&1'
    $moved = if ($LASTEXITCODE -eq 0) { 'moved Windows RE into C:, ' } else { "moved Windows RE into C: (reagentc /enable: $out), " }
  }
}
if ($max -gt $part.Size + MIN) {
  Resize-Partition -DriveLetter C -Size $max
  "${moved}extended C: from $($part.Size) to $max bytes"
} else {
  'C: fills its disk'
}
"#
    .replace("MIN", &MIN_GROWTH.to_string())
    .replace("RECOVERY", RECOVERY_GPT_TYPE)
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
        assert!(!s.contains("MIN") && !s.contains("'RECOVERY'"));
        assert!(s.starts_with("$ErrorActionPreference = 'Stop'\n"));
        // Balanced braces, so PowerShell parses it.
        assert_eq!(s.matches('{').count(), s.matches('}').count());
        assert!(s.lines().all(|l| !l.ends_with(' ')));
    }

    #[test]
    fn moves_windows_re_only_from_right_after_c() {
        let s = extend_script();
        assert!(s.contains("$next.GptType -eq '{de94bba4-06d1-4d40-a16a-bfd50179d6ac}'"));
        // WinRE goes into C: before its partition is deleted, and the
        // deletion stops the script if reagentc fails.
        let disable = s.find("'reagentc.exe /disable 2>&1'").unwrap();
        let throw = s.find("throw \"reagentc /disable").unwrap();
        let remove = s.find("Remove-Partition").unwrap();
        let enable = s.rfind("'reagentc.exe /enable 2>&1'").unwrap();
        assert!(disable < throw && throw < remove && remove < enable);
        assert!(!s.contains("& reagentc"));
        assert!(s.contains("-Confirm:$false"));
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
