# perp-service: Perpendiculars guest tools for Windows

`perp-service.exe` runs inside Windows as the `PerpService` service
(LocalSystem, starts at boot). It opens the VirtIO serial port
`\\.\Global\org.perpendiculars.agent.0` and talks to the engine on the Mac
using the protocol in [`core/proto`](../../../core/proto).

What it does today:

| Feature | What happens |
| --- | --- |
| Guest info | Reports the Windows edition, version, build, computer name and IP address. `perpctl status` shows them. |
| Clean shutdown | `perpctl stop` and `perpctl restart` ask Windows to shut down or restart, as the Start menu would. Without the service, `stop` falls back to the virtual power button. |
| Clock sync | After the Mac wakes from sleep, or the VM is resumed, the engine sends the time and the service sets the Windows clock (when it is off by a second or more). |

Clipboard, display resizing and the rest of Stage 2 come with the per-user
`perp-agent`. That agent will reach the Mac through this service, because
only one process can hold the port.

## Getting the binary

**From CI (easiest).** Each push builds it. Open the repository's
**Actions** tab and pick a green run. Download `perpendiculars-preview`:
it has `perpctl`, `perp-engine` and `perp-service.exe` side by side.
`perp-service-windows-arm64` has just the `.exe`.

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

The result is `target/aarch64-pc-windows-msvc/release/perp-service.exe`.

**On Windows (ARM64 or x64 with the ARM64 build tools).**

```powershell
cargo build --release -p perp-service --target aarch64-pc-windows-msvc
```

## Installing it

`perpctl create` puts it on the setup disc when it finds it. It looks, in
order, at `--guest-tools PATH`, then `$PERP_GUEST_TOOLS`, then
`perp-service.exe` beside `perpctl`. The first-logon script copies it to
`C:\Program Files\Perpendiculars\` and runs `perp-service install`.

By hand, in an administrator terminal inside Windows:

```powershell
perp-service.exe install
```

Other commands: `uninstall`, `run` (in the console, for debugging), `info`
(prints what it would report), `version`.

The log is at `C:\ProgramData\Perpendiculars\perp-service.log`.

## Layout

| File | |
| --- | --- |
| `src/session.rs` | The protocol conversation, independent of Windows (tested on any OS). |
| `src/win.rs` | Overlapped I/O on the port, registry and system queries, clock, shutdown, service registration. |
| `src/log.rs` | Log file with a size cap. |
| `src/main.rs` | Command line. |

`engine/perp-engine/tests/guest_tools.rs` runs the engine's side against
this session code, so the two stay compatible.
