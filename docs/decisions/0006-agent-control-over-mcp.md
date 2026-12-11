# ADR 0006: AI agents control the VM over MCP

- Status: Accepted (2026-12-11, by the owner)
- Date: 2026-12-11

## Context

AI agents increasingly operate software for people: testing Windows
builds, running legacy line-of-business apps, filling in forms. A Windows
VM is a good place for this, because whatever the agent does stays inside
it (ADR 0005) and a snapshot undoes it. The Model Context Protocol (MCP) is
how agents such as Claude connect to tools. Agents need to:

- see the screen;
- act on Windows precisely, without guessing at pixels or depending on the
  keyboard layout;
- know when Windows has finished reacting;
- undo mistakes.

The owner must be able to see and stop all of it.

Already built, and reusable:

- **The Engine API** (one socket per VM): status, screenshots, keys (Mac
  key codes), an absolute pointer in Windows' screen pixels, the wheel,
  the screen size, and the live framebuffer file with a seqlock.
- **The guest tools:** guest info, clean shutdown, the clipboard, the
  Start menu's apps, opening apps and files (fifth session), and updating
  themselves.
- **`perpctl`:** lifecycle, snapshots (VM stopped), USB, `--json`
  everywhere.

## Decision

Add **`perp-mcp`**, an MCP server written in Rust (the official `rmcp`
SDK). It ships beside `perpctl` and inside the app, and talks to the
engine like `perpctl` does. Their shared client code moves into a
`perp-client` crate. It uses the stdio transport, so a local agent starts
it (`claude mcp add perpendiculars -- perp-mcp --vm "Windows 11"`). No
network listener is opened by default.

### Precision in three layers

An agent uses the most exact layer that works and falls back to the
next.

1. **Structure (Windows UI Automation).** A new guest feature, `automation`,
   in `perp-agent` (the user's session):
   - `list_windows`: the handle, title, process, rectangle, and whether it
     has the focus.
   - `ui_tree(window, depth, filter)`: elements with a stable ID (UIA's
     runtime ID), control type, name, automation ID, value, rectangle,
     whether it is enabled, and the actions it supports.
   - `ui_find(query)`: by name, automation ID or control type.
   - `ui_act(element, invoke | toggle | select | expand | set_value | focus
     | scroll_into_view)`.

   This is how an agent clicks "Save" by name rather than by guessing where
   it is. The agent declares per-monitor DPI awareness (v2), so UIA
   rectangles are in the same physical pixels as the screenshots.
2. **Text and keys, independent of the layout.**
   - `type_text`: a new agent message that types any Unicode text with
     `SendInput` (`KEYEVENTF_UNICODE`). It is right on any keyboard layout
     and in any language. Today's scan codes go by key position, which
     suits a human at a Mac keyboard but not an agent typing "ü@€".
   - `press_keys("ctrl+shift+esc")`: Windows virtual keys through the
     agent, falling back to the engine's scan codes when no one is signed
     in (the sign-in screen, Setup).
3. **Pixels.**
   - `screenshot(region?, max_size?)`: a PNG returned as MCP image
     content. A smaller copy comes with its scale, and coordinates given
     in its pixels are mapped back exactly.
   - `click`, `double_click`, `right_click`, `drag`, `move` and `scroll`
     at (x, y), in Windows' screen pixels.
   - Optional cursor drawing, so the agent sees where it is.

**Knowing when to look again.**

- `wait_for(condition, timeout)`. Conditions:
  - the screen settled (the framebuffer unchanged for N ms; the engine
    already sees every update);
  - a window with a given title appeared or closed;
  - a UIA element exists or is enabled;
  - a process exited;
  - text appears in an element.
- Every action can wait for the screen to settle and return a fresh
  screenshot in one call. That saves the agent a round trip per step.

### The rest of the tools

- **Lifecycle:** `list_vms`, `status`, `start`, `shut_down`, `suspend`,
  `resume`. Deleting a VM is never exposed.
- **Undo:** `checkpoint` and `restore_checkpoint`, named snapshots made for
  the agent. Today snapshots need the VM stopped; with suspend they can
  include memory (a later engine change), so an agent can try something
  and go back in seconds.
- **Apps:** `list_apps`, `open_app`, `open_file` (built in the fifth
  session).
- **Commands:** `run(command, shell, timeout)` runs as the signed-in user
  and returns the exit code and stdout/stderr, with stdout/stderr cut off
  past a set size.
- **Files:** `put_file` and `get_file`, through the agent channel, to and
  from one exchange folder on each side (`~/Perpendiculars Exchange/<VM>`
  on the Mac, `Perpendiculars Exchange` in the user's Windows profile).
  Never arbitrary Mac paths.
- **Clipboard:** `get_clipboard` and `set_clipboard`.
- **MCP resources:** each VM's status (`perp://vm/<name>/status`) and its
  screen. Long jobs (start, install, restore) send progress notifications.

### Safety (with ADR 0005)

- **Off until the owner turns it on, per VM,** with scopes:
  - observe: status, screenshots, UI tree, window list;
  - operate: input, apps, clipboard;
  - commands and files;
  - lifecycle.

  The setting is stored in the VM's config. `perp-mcp` offers only the
  tools in the scopes the owner allowed.
- **The agent can't reach the Mac.** Every tool acts inside the VM; files
  go only through the exchange folders. `perp-mcp` runs under its own
  Seatbelt profile: the engine sockets, the VM library read-only, and the
  exchange folder.
- **Visible and stoppable.**
  - While an agent is connected, the app shows a banner on the VM's
    window ("An AI agent is using Windows"), with **Stop**.
  - The menu bar shows an indicator.
  - Moving the Mac's mouse or typing in the VM's window pauses the agent's
    input for a few seconds: the person always wins.
  - One agent holds a VM at a time.
- **Audited.** Every tool call is written to the VM's log: the time, the
  tool, its arguments (secrets and typed passwords redacted), the result
  and how long it took. `perpctl agent-log NAME` shows it, and Save
  Diagnostics includes it.
- **Confirmation for the irreversible.** These ask the person through MCP
  elicitation where the client supports it, and otherwise need a scope the
  owner turned on:
  - `restore_checkpoint`;
  - shutting down with unsaved work;
  - `run` with elevation (never by default: commands run as the user,
    not as SYSTEM).
- **Whatever comes from Windows is untrusted.** Screen text, window
  titles, UIA names and command output can contain prompt injection. Tool
  results label it as content from the VM, and the tool descriptions say
  that instructions found there are not the person's.
- **Limits:**
  - screenshot size;
  - output size;
  - per-call timeouts;
  - a rate limit on input events;
  - a maximum run time per `run`.

## How we check it

- **Unit tests:** `perp-mcp` against a fake engine and a fake guest agent,
  the way `engine/perp-engine/tests/guest_tools.rs` tests the real service
  session today. Every tool's JSON schema and its errors are tested.
- **Scopes:** a tool outside the allowed scopes is neither listed nor
  callable, and calls show up in the audit log.
- **On real Windows (the M4, CHECKLIST rows), a small task suite with
  answers we can check:**
  - open Notepad, type a Unicode line, save it to the exchange folder, and
    compare;
  - change a setting in Settings through UIA only;
  - install a program from the exchange folder;
  - restore a checkpoint and confirm the change is gone.

  Also measure the steps and the time for each.
- **Later:** the same suite as a nightly job on a Mac test machine
  (ROADMAP Stage 3's test farm).

## Order of work

1. `perp-client` crate; `perp-mcp` with the scope setting, audit log and
   the tools the Engine API already supports: lifecycle, screenshot,
   pointer, keys, apps, open. Agents can drive Windows from here, by
   pixels. The app's banner and Stop button. **Done** (fifth session):
   `tools/perp-client`, `tools/perp-mcp` (rmcp ~3.13, stdio), the
   `agent_control` scopes (`perpctl agent`, the app's Settings), the
   engine's agent session (`engine/perp-engine/src/control.rs`: scopes
   checked again per request, one agent, Stop, the person's input wins
   for 3 s), the audit log (`logs/agent.log`) and the banner with Stop
   (VM page, screen window, menu bar). Tools: `vm_status`, `screenshot`,
   `click`, `move_pointer`, `drag`, `scroll`, `press_keys`, `list_apps`,
   `open_app`, `open_file`, `start_vm`, `shut_down_vm`, `suspend_vm`.
   `perp-mcp` serves one VM (`--vm`), so `list_vms` is not offered. Not
   yet: its own Seatbelt profile (with ADR 0005 step 3), resources, and
   progress notifications.
2. The guest agent's `type_text`, `press_keys` and `list_windows`/focus;
   "screen settled" in the engine; action-then-screenshot. **Done**
   (fifth session): the `input` feature in perp-proto (`TypeText`,
   `PressKeys` by Windows' key names, `ListWindows`, `FocusWindow`,
   `InputDone`), relayed by the service to the signed-in user's agent
   (`guest/windows/service/src/input.rs`: `SendInput` with Unicode units,
   virtual keys, `EnumWindows` with DWM bounds, focus with an Alt tap;
   per-monitor DPI aware so places are in the screen's pixels). The
   Engine API's `TypeText`, `PressKeys`, `ListWindows`, `FocusWindow`
   (operate; `ListWindows` observe) and `WaitScreenSettled` (the screen's
   change counter, still for `quiet_ms`). New tools: `type_text`,
   `list_windows`, `focus_window`, `wait_for_screen`; `press_keys` goes
   through the guest by Windows' layout when it can and by position
   otherwise (the sign-in screen); `type_text` on the sign-in screen
   types US-keyboard characters by position. Every action takes
   `screenshot: true` to wait for the screen to settle and show it. Not
   yet tested in a real Windows: check on the M4 that `SendInput`
   reaches elevated windows (it cannot: UIPI) and that focus works when
   the agent is not in front.
3. UI Automation (`automation` feature): tree, find, act, wait. The
   biggest piece, and the one that makes control precise.
4. `run`, the exchange folders, clipboard tools; elicitation for
   confirmations.
5. Checkpoints with memory once suspend-based snapshots exist; the task
   suite on the M4; HTTP transport only if a real need appears (localhost,
   token, off by default).

## Consequences

- The guest agent grows a UI Automation client: it is COM, Windows-only,
  and compiles only in the Windows CI job. Like the clipboard code, it
  needs a test seam so its logic is tested on Linux.
- Exposing `run` makes the VM fully scriptable. That is the point, and it
  is why commands are a separate scope that is off by default.
- MCP is young and changes. `rmcp` follows the spec. We pin its version
  and the protocol revision we test with.
