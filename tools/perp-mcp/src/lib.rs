// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-mcp`: an MCP server that lets an AI agent use one Perpendiculars
//! VM, within the scopes its owner allowed
//! (docs/decisions/0006-agent-control-over-mcp.md).
//!
//! ```text
//! claude mcp add windows -- perp-mcp --vm "Windows 11"
//! ```
//!
//! It speaks MCP on stdin and stdout and opens no network listener. Each
//! tool call is checked against the VM's `agent_control` scopes (read
//! afresh each time), goes to the engine on an agent session the engine
//! checks again and the app shows, and is written to the VM's audit log.

pub mod audit;
pub mod image;
pub mod keys;
pub mod live;
pub mod mcp;
pub mod tools;
