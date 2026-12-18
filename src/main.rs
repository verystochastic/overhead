use std::time::Duration;

use adsb::{Area, HttpSource, Provider, Source};
use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand};
use store::Store;
use track::Tracker;

mod agent;
mod serve;

#[derive(Parser)]
#[command(
    name = "overhead",
    about = "Log and analyse the aircraft flying over a location"
)]
struct Cli {
    #[command(flatten)]
    db: DbArgs,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
pub struct DbArgs {
    #[arg(
        long,
        env = "SURREAL_URL",
        default_value = "127.0.0.1:8001",
        global = true
    )]
    pub surreal_url: String,
    #[arg(long, env = "SURREAL_USER", default_value = "root", global = true)]
    pub surreal_user: String,
    #[arg(
        long,
        env = "SURREAL_PASS",
        default_value = "root",
        hide_env_values = true,
        global = true
    )]
    pub surreal_pass: String,
    #[arg(long, env = "SURREAL_NS", default_value = "overhead", global = true)]
    pub surreal_ns: String,
    #[arg(long, env = "SURREAL_DB", default_value = "home", global = true)]
    pub surreal_db: String,
}

#[derive(Subcommand)]
enum Command {
    /// Poll a provider and record every aircraft in range until stopped with Ctrl-C.
    Ingest(IngestArgs),
    /// Show how much data has been collected.
    Stats,
    /// List recent passes.
    Passes {
        /// How far back to look, in hours.
        #[arg(long, default_value_t = 1.0)]
        hours: f64,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only passes that came within this many nautical miles, e.g. 1.5.
        #[arg(long)]
        within_nm: Option<f64>,
    },
    /// Ask Claude about the traffic. Tools come from overhead-mcp; needs ANTHROPIC_API_KEY.
    Ask(agent::AskArgs),
    /// List the tools overhead-mcp offers, as the agent sees them.
    Tools(agent::McpArgs),
    /// Serve the JSON API (GET /v1/flights, /v1/flights/{icao_hex}) over live data.
    Serve(serve::ServeArgs),
}

#[derive(Args)]
struct IngestArgs {
    /// Centre latitude. Set it in the environment to keep your location out of shell history.
    #[arg(long, env = "OVERHEAD_LAT", allow_negative_numbers = true, hide_env_values = true)]
    lat: f64,
    /// Centre longitude.
    #[arg(long, env = "OVERHEAD_LON", allow_negative_numbers = true, hide_env_values = true)]
    lon: f64,
    /// Radius in nautical miles (1 nm = 1.852 km).
    #[arg(long, env = "OVERHEAD_RADIUS_NM", default_value_t = 25.0)]
    radius_nm: f64,
    /// adsb.fi (includes owner/operator) or adsb.lol.
    #[arg(long, env = "OVERHEAD_PROVIDER", default_value = "adsb.fi")]
    provider: Provider,
    /// Seconds between polls.
    #[arg(long, default_value_t = 10)]
    interval_secs: u64,
    /// Seconds of silence after which an aircraft's pass ends.
    #[arg(long, default_value_t = 300)]
    gap_secs: i64,
    /// Longer gap for aircraft last heard low or on the ground, and for light
    /// aircraft and helicopters, which drop out of coverage in the circuit.
    #[arg(long, default_value_t = 900)]
    low_gap_secs: i64,
    /// Altitude in feet below which an aircraft gets the low gap.
    #[arg(long, default_value_t = track::DEFAULT_LOW_ALT_FT)]
    low_alt_ft: i32,
    /// Stop after this many polls. Runs until Ctrl-C when omitted.
    #[arg(long)]
    polls: Option<u64>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rmcp=warn")),
        )
        .init();

    let cli = Cli::parse();
    // The agent commands reach the data through overhead-mcp, not the store.
    match cli.command {
        Command::Ask(args) => return agent::ask(&cli.db, args).await,
        Command::Tools(args) => return agent::tools(&cli.db, args).await,
        // The API reads the live feed, not the store, so it can answer for any area
        // without revealing where the receiver is.
        Command::Serve(args) => return serve::serve(args).await,
        _ => {}
    }
    let d = &cli.db;
    let store = Store::connect(
        &d.surreal_url,
        &d.surreal_user,
        &d.surreal_pass,
        &d.surreal_ns,
        &d.surreal_db,
    )
    .await?;

    match cli.command {
        Command::Ingest(args) => ingest(store, args).await,
        Command::Stats => {
            println!("{}", serde_json::to_string_pretty(&store.stats().await?)?);
            Ok(())
        }
        Command::Passes { hours, limit, within_nm } => {
            let since = chrono::Utc::now() - chrono::Duration::seconds((hours * 3600.0) as i64);
            for p in store.passes_since(since, within_nm, limit).await? {
                println!(
                    "{}  {:<8} {:<9} {:<5} {:>6} nm  {:>6}-{:<6} ft  {}{}{}",
                    &p.first_seen[11..19],
                    p.registration.as_deref().unwrap_or(&p.hex),
                    p.callsigns.first().map(String::as_str).unwrap_or("-"),
                    p.type_code.as_deref().unwrap_or("?"),
                    p.closest_nm.map_or("?".into(), |d| format!("{d:.1}")),
                    p.min_alt_ft.map_or("gnd".into(), |a| a.to_string()),
                    p.max_alt_ft.map_or("gnd".into(), |a| a.to_string()),
                    p.description.as_deref().unwrap_or(""),
                    if p.military { "  [military]" } else { "" },
                    if p.emergency { "  [EMERGENCY]" } else { "" },
                );
            }
            Ok(())
        }
        Command::Ask(_) | Command::Tools(_) | Command::Serve(_) => unreachable!("handled above"),
    }
}

async fn ingest(store: Store, args: IngestArgs) -> Result<()> {
    let area = Area::new(args.lat, args.lon, args.radius_nm)?;
    let source = HttpSource::new(args.provider)?;
    let interval = Duration::from_secs(args.interval_secs);
    if interval < source.min_interval() {
        bail!(
            "{} allows at most one request every {:?}",
            source.name(),
            source.min_interval()
        );
    }
    // Only the ingester applies the schema. Readers (stats, passes, overhead-mcp)
    // must not: concurrent DEFINE ... OVERWRITE transactions conflict, and
    // rebuilding the indexes is slow on a full database.
    store.setup().await?;
    let mut tracker = Tracker::with_low_gap(
        chrono::Duration::seconds(args.gap_secs),
        chrono::Duration::seconds(args.low_gap_secs),
        args.low_alt_ft,
    );
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Logged without the coordinates, so logs are safe to share.
    tracing::info!(
        provider = source.name(),
        radius_nm = area.radius_nm,
        interval_secs = args.interval_secs,
        "Ingesting. Data: {}; see their terms of use.",
        source.name()
    );

    let mut polls = 0u64;
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = tokio::signal::ctrl_c() => break,
        }

        match source.fetch(area).await {
            Ok(snap) => {
                failures = 0;
                let update = tracker.observe(&snap);
                if let Err(e) = store.record(&snap, &update).await {
                    tracing::error!(error = %format!("{e:#}"), "Failed to store snapshot");
                } else {
                    tracing::info!(
                        in_range = snap.aircraft.len(),
                        new_positions = update.positions.len(),
                        open_passes = tracker.open_passes(),
                        closed = update.closed.len(),
                        "Poll"
                    );
                }
            }
            Err(e) => {
                failures += 1;
                tracing::warn!(error = %format!("{e:#}"), failures, "Fetch failed");
                // Back off on repeated failures so we don't hammer a struggling free service.
                let backoff = Duration::from_secs(5 * 2u64.pow(failures.min(6)));
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = tokio::signal::ctrl_c() => break,
                }
            }
        }

        polls += 1;
        if args.polls.is_some_and(|max| polls >= max) {
            break;
        }
    }

    let open = tracker.flush();
    tracing::info!(passes = open.len(), "Stopping; closing open passes");
    store.close_passes(&open).await
}
