# ADR 0001: Hypervisor backend

- Status: Proposed
- Date: 2026-12-09

## Context

Perpendiculars has to boot Windows 11 ARM64 on Apple silicon. macOS offers
two Apple APIs for virtualization:

1. **Virtualization.framework (VZ)**: a high-level API that provides a
   complete virtual machine with virtio devices. Apple supports only macOS and
   Linux guests on it. It has no TPM device (Windows 11 requires TPM 2.0), its
   device set is fixed, and Windows has no drivers for several of its devices.
   It is not a viable base for Windows.
2. **Hypervisor.framework (HVF)**: a low-level API that gives us vCPUs, guest
   memory mapping and (on macOS 15+) an in-kernel GICv3 interrupt controller.
   Everything else (firmware, devices, display) is ours to provide. This is
   what Parallels Desktop and VMware Fusion build on.

On top of HVF we can either use **QEMU** (which already boots Windows 11
ARM64 with its `hvf` accelerator, as UTM shows) or write **our own virtual
machine monitor (VMM)**.

## Decision

Build on **Hypervisor.framework**, behind a backend-neutral **Engine API**,
with two engines delivered in sequence:

1. **QEMU engine** (Stages 1 to 4): QEMU with `-accel hvf`, run as a separate
   process, controlled over QMP. It gets us to a working, installable product
   fast and lets us build the app, guest tools and integration features
   against a proven device model.
2. **Native engine** (Stage 5 onwards, started in parallel): a VMM written in
   Rust on Hypervisor.framework, reusing rust-vmm crates where they fit. It
   replaces QEMU once it reaches parity, and is where most performance work
   happens (in-kernel GIC, fewer VM exits, virtio-fs, nested virtualization).

Both engines satisfy the same contracts (Engine API, display surface, input,
agent channel), so the app and guest tools do not change when the engine does.

## Consequences

- QEMU is GPLv2. It runs as a separate executable, so our own code can keep
  its own licence, but we must publish the exact QEMU source and patches we
  ship.
- We maintain a small QEMU patch set (display backend to IOSurface, input,
  build tweaks) until the native engine replaces it.
- The native engine is a large project. Building it second means we only take
  that on once the rest of the product is proven.
