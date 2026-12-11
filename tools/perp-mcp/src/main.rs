// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-mcp --vm NAME`: see the library's documentation.

use anyhow::Context;
use clap::Parser;
use perp_mcp::audit::Audit;
use perp_mcp::live::LiveVm;
use perp_mcp::mcp::McpServer;
use perp_mcp::tools::Server;
use rmcp::ServiceExt;

/// MCP server for AI agents to use a Perpendiculars VM, within what its
/// owner allows (perpctl agent NAME --allow observe,operate).
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The VM to use.
    #[arg(long)]
    vm: String,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let vm = LiveVm::new(&cli.vm).with_context(|| format!("no VM called \"{}\"", cli.vm))?;
    let bundle = perp_client::find(&cli.vm)?;
    if bundle.config().agent_control.is_off() {
        // Still serve: the owner may allow agents while the client runs.
        eprintln!(
            "perp-mcp: the owner allows AI agents nothing on \"{}\" yet: perpctl agent \"{}\" --allow observe,operate",
            cli.vm, cli.vm
        );
    }
    let audit = Audit {
        path: bundle.logs_dir().join("agent.log"),
    };
    let server = McpServer::new(Server::new(vm, Some(audit)));
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let service = server.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        anyhow::Ok(())
    })
}
