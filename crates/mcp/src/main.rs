//! `overhead-mcp`: serves overhead's aircraft data to an MCP host over stdio.
//!
//!   claude mcp add overhead -- /path/to/target/release/overhead-mcp
//!
//! The live tools need nothing else. The history tools also need SurrealDB filled by
//! `overhead ingest`; without it the server still starts and those tools explain how
//! to set it up.

use std::sync::Arc;
use std::time::Duration;

use adsb::{HttpSource, Provider};
use anyhow::Result;
use api::{Config, FlightService};
use clap::Parser;
use overhead_mcp::OverheadServer;
use rmcp::ServiceExt;
use store::Store;

#[derive(Parser)]
#[command(name = "overhead-mcp", about = "MCP server exposing overhead's aircraft data over stdio")]
struct Cli {
    #[arg(long, env = "SURREAL_URL", default_value = "127.0.0.1:8001")]
    surreal_url: String,
    #[arg(long, env = "SURREAL_USER", default_value = "root")]
    surreal_user: String,
    #[arg(long, env = "SURREAL_PASS", default_value = "root", hide_env_values = true)]
    surreal_pass: String,
    #[arg(long, env = "SURREAL_NS", default_value = "overhead")]
    surreal_ns: String,
    #[arg(long, env = "SURREAL_DB", default_value = "home")]
    surreal_db: String,
    /// Feed for the live tools: adsb.lol (ODbL) or adsb.fi (personal, non-commercial).
    #[arg(long, env = "OVERHEAD_LIVE_PROVIDER", default_value = "adsb.lol")]
    live_provider: Provider,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Stdout is the protocol channel, so logs must go to stderr.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,overhead_mcp=info")),
        )
        .init();

    let cli = Cli::parse();
    // The history database is optional. Don't let a missing one block startup: MCP
    // hosts give a server only a few seconds to come up.
    let connect = Store::connect(&cli.surreal_url, &cli.surreal_user, &cli.surreal_pass, &cli.surreal_ns, &cli.surreal_db);
    let store = match tokio::time::timeout(Duration::from_secs(3), connect).await {
        Ok(Ok(store)) => Some(store),
        Ok(Err(e)) => {
            tracing::warn!("no history database ({e:#}); live tools only");
            None
        }
        Err(_) => {
            tracing::warn!("history database at {} did not answer; live tools only", cli.surreal_url);
            None
        }
    };
    // No classifier: the MCP host is already a model and describes flights itself.
    let live = Arc::new(FlightService::new(Arc::new(HttpSource::new(cli.live_provider)?), None, Config::default()));
    // No `store.setup()` here: this server is read-only and the ingester owns
    // the schema. Re-running it rebuilds every index (DEFINE INDEX OVERWRITE),
    // which took ~45s on a few days of data and blew the host's 30s startup timeout.

    tracing::info!(history = store.is_some(), live = %cli.live_provider, "overhead-mcp ready");
    let service = OverheadServer::new(store, live).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
