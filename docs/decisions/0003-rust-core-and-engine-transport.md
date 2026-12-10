# ADR 0003: Rust core, Rust CLI, and the Engine API transport

- Status: Accepted
- Date: 2026-12-10

## Context

ARCHITECTURE.md first proposed XPC for the Engine API and a Swift `perpctl`.
Two things changed that:

1. A lot of logic is shared by the app, the CLI and the engines: VM bundles
   and config, unattended-setup generation, the guest agent protocol. Writing
   it twice (Swift and Rust) invites drift.
2. Most of that logic can be built and tested on any machine, including in CI
   with a real QEMU, long before the Swift app exists. XPC cannot be tested
   outside macOS.

## Decision

- Shared logic lives in Rust crates under `core/` (`perp-vm`,
  `perp-unattend`, `perp-proto`) and `engine/` (`perp-engine-api`,
  `perp-qemu`, `perp-engine`). The Swift app will call them through a small
  C ABI where it needs them in-process.
- `perpctl` is written in Rust and is the first user interface. It ships next
  to `perp-engine`, and inside the app bundle later.
- The Engine API is **newline-delimited JSON over a Unix socket**, one socket
  per running VM in a short per-user runtime folder (Unix socket paths are
  limited to 104 bytes on macOS). Swift speaks it with Network.framework or a
  FileHandle; a shell speaks it with `socat`.
- The display is not part of this socket: frames will travel through shared
  IOSurfaces, as planned.

## Consequences

- The app gets crash isolation from the per-VM engine process, as before.
- XPC's built-in code-signing checks are not used; the socket lives in a
  0700 folder owned by the user, which limits access to the user's own
  processes. The app can still use XPC to launch the engine later if that
  helps sandboxing.
- Everything except Hypervisor.framework and the GUI is covered by CI on
  Linux with QEMU's software emulation.
