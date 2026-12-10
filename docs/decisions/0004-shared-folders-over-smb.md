# ADR 0004: Shared folders over SMB first

- Status: Proposed
- Date: 2026-12-10

## Context

Shared folders (a Mac folder appearing as a drive in Windows) are one of the
features people use most. The architecture planned two versions
(ARCHITECTURE §7):

1. a WinFsp file system in the guest talking to a file server in the host
   over the agent channel, then
2. virtio-fs in the native engine.

Both need a file system driver in Windows (WinFsp) and a file server written
by us. With the QEMU engine on macOS there is no virtio-fs daemon:
`virtiofsd` is Linux-only.

Windows has an SMB client built in. QEMU's user-mode network can already
run an SMB server *inside the VM's private network*: for each connection
the guest makes to a chosen address, QEMU starts a program with the
connection as its stdin and stdout (`guestfwd=...-cmd:`). QEMU's own `smb=`
option uses this with Samba's `smbd`.

## Decision

Ship shared folders first over **SMB, served by Samba**:

- The engine writes a private Samba configuration for the VM's folders and
  adds `guestfwd=tcp:10.0.2.4:445-cmd:<launcher>` to QEMU's user network.
  Nothing listens on the Mac's network; only the VM can reach the server.
- `smbd` runs as the Mac user, so Windows reaches only what the user can,
  and read-only folders are enforced by Samba.
- Windows 11 (24H2 and later) refuses guest logons and unsigned SMB by
  default, and it should. So every start creates a Samba account for the
  Mac user with a new random password (32 characters). Signing is
  mandatory. The engine sends the logon to the guest tools over the agent
  channel. The per-user `perp-agent` maps each folder as a drive, labelled
  "Mac <name>". The account is deleted when the VM stops.
- Samba is a separate program (GPLv3) that users install (`brew install
  samba`). Bundling it in the app later means shipping its source as the
  GPL requires.

The WinFsp/agent-channel design is no longer planned. virtio-fs stays the
goal for the native engine.

## Consequences

- Works now, with no driver in Windows and no file server of our own to
  write.
- Needs Samba on the Mac until we bundle it.
- SMB over QEMU's user network is slower than virtio-fs would be. It's fine
  for documents, and less so for big builds.
- macOS privacy prompts (Desktop, Documents, Downloads) apply to `smbd` and
  are attributed to the app that started the VM.
