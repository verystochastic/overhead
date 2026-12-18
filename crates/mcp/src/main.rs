//! `overhead-mcp`: serves overhead's aircraft data to an MCP host over stdio.
//!
//!   claude mcp add overhead -- /path/to/target/release/overhead-mcp

use anyhow::Result;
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
    let store = Store::connect(&cli.surreal_url, &cli.surreal_user, &cli.surreal_pass, &cli.surreal_ns, &cli.surreal_db).await?;
    // No `store.setup()` here: this server is read-only and the ingester owns
    // the schema. Re-running it rebuilds every index (DEFINE INDEX OVERWRITE),
    // which took ~45s on a few days of data and blew the host's 30s startup timeout.

    tracing::info!("overhead-mcp ready");
    let service = OverheadServer::new(store).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
