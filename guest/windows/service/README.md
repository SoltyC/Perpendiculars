# Perpendiculars guest tools for Windows

Two programs, built from this crate:

- `perp-service.exe` runs as the `PerpService` service (LocalSystem,
  starts at boot). It opens the VirtIO serial port
  `\\.\Global\org.perpendiculars.agent.0` and talks to the engine on the
  Mac using the protocol in [`core/proto`](../../../core/proto).
- `perp-agent.exe` runs in each user's session (started at logon from the
  `Run` key that `perp-service install` sets). The clipboard belongs to the
  user's desktop, which a service cannot reach, so the agent connects to
  the service over the pipe `\\.\pipe\perpendiculars-agent` and the service
  passes its messages on. Only SYSTEM, administrators and logged-on users
  can open the pipe.

What it does today:

| Feature | What happens |
| --- | --- |
| Guest info | Reports the Windows edition, version, build, computer name and IP address. `perpctl status` shows them. |
| Clean shutdown | `perpctl stop` and `perpctl restart` ask Windows to shut down or restart, as the Start menu would. Without the service, `stop` falls back to the virtual power button. |
| Clock sync | After the Mac wakes from sleep, or the VM is resumed, the engine sends the time and the service sets the Windows clock (when it is off by a second or more). |
| Shared folders (agent) | Mac folders appear as drives ("Mac Home" as Z:, and so on), mapped for the logged-on user with a logon the Mac sends each time the VM starts. A folder keeps its drive letter. |
| Bigger disk | After `perpctl set --disk 256G` (or Settings in the app), the service extends C: into the new space when it starts, if at least 1 GiB is free after C:. Perpendiculars' install puts C: last on the disk, so this always works for VMs it installed. |
| Clipboard (agent) | Copy on one side, paste on the other: text, HTML, RTF and images. Images copied in Windows as bitmaps (Paint, Snipping Tool) become PNG on the Mac; images from the Mac are offered to Windows as PNG and as a bitmap. Up to 32 MiB. |

Display resizing and the rest of Stage 2 come next.

## Getting the binary

**From CI (easiest).** Each push builds them. Open the repository's
**Actions** tab and pick a green run. Download `perpendiculars-preview`:
it has `perpctl`, `perp-engine`, `perp-service.exe` and `perp-agent.exe`
side by side. `perp-service-windows-arm64` has just the two `.exe` files.

**On a Mac.** Cross-build it with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin), which downloads
Microsoft's CRT and Windows SDK, so you accept their licence:

```bash
brew install llvm
```

```bash
rustup target add aarch64-pc-windows-msvc && cargo install cargo-xwin
```

```bash
PATH="$(brew --prefix llvm)/bin:$PATH" cargo xwin build --release -p perp-service --target aarch64-pc-windows-msvc
```

The results are `perp-service.exe` and `perp-agent.exe` in
`target/aarch64-pc-windows-msvc/release/`.

**On Windows (ARM64 or x64 with the ARM64 build tools).**

```powershell
cargo build --release -p perp-service --target aarch64-pc-windows-msvc
```

## Installing it

`perpctl create` puts them on the setup disc when it finds them. It looks,
in order, at `--guest-tools` (the folder, or `perp-service.exe` with
`perp-agent.exe` beside it), then `$PERP_GUEST_TOOLS`, then the folder
`perpctl` is in. The first-logon script copies them to
`C:\Program Files\Perpendiculars\`, runs `perp-service install` and starts
the agent.

By hand, put both files in one folder and, in an administrator terminal
inside Windows:

```powershell
perp-service.exe install
```

Other commands: `uninstall`, `run` (in the console, for debugging), `info`
(prints what it would report), `version`.

Logs: `C:\ProgramData\Perpendiculars\perp-service.log` (service) and
`%LOCALAPPDATA%\Perpendiculars\perp-agent.log` (agent).

## Layout

| File | |
| --- | --- |
| `src/session.rs` | The protocol conversation, independent of Windows (tested on any OS). |
| `src/relay.rs` | Passing messages between the engine and the agent (tested on any OS). |
| `src/formats.rs` | `CF_HTML` and bitmap ⇄ PNG conversion (tested on any OS). |
| `src/win.rs` | Overlapped I/O on the port and pipe, registry and system queries, clock, shutdown, service registration. |
| `src/agent.rs` | The agent: Win32 clipboard, message-only window, pipe client. |
| `src/log.rs` | Log file with a size cap. |
| `src/main.rs` | Command line. |

`engine/perp-engine/tests/guest_tools.rs` runs the engine's side against
this session code, so the two stay compatible. The clipboard sync itself
is shared by both sides ([`core/clipboard`](../../../core/clipboard)).
