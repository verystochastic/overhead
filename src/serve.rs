//! `overhead serve`: the JSON API over live ADS-B data.

use std::sync::Arc;

use adsb::{HttpSource, Provider};
use anyhow::{bail, Context, Result};
use api::classify::{Classifier, ClaudeClassifier};
use api::{Config, FlightService};
use clap::Args;
use harness::llm::AnthropicClient;

#[derive(Args)]
pub struct ServeArgs {
    /// Address to listen on.
    #[arg(long, env = "OVERHEAD_API_BIND", default_value = "127.0.0.1:8080")]
    bind: String,
    /// Live feed. adsb.lol (ODbL) allows commercial reuse with attribution; adsb.fi
    /// open data is personal and non-commercial only.
    #[arg(long, env = "OVERHEAD_API_PROVIDER", default_value = "adsb.lol")]
    provider: Provider,
    /// Confirm this deployment is personal and non-commercial, which adsb.fi requires.
    #[arg(long)]
    non_commercial: bool,
    /// For Claude summaries. Without it the API still runs, with null summaries.
    #[arg(long, env = "ANTHROPIC_API_KEY", hide_env_values = true)]
    api_key: Option<String>,
    /// Model used to classify aircraft.
    #[arg(
        long,
        env = "OVERHEAD_CLASSIFY_MODEL",
        default_value = "claude-haiku-5-5"
    )]
    classify_model: String,
}

pub async fn serve(args: ServeArgs) -> Result<()> {
    if !args.provider.allows_commercial_use() && !args.non_commercial {
        bail!(
            "{} data is licensed for personal, non-commercial use only. Use --provider adsb.lol, \
             or pass --non-commercial if this deployment is not commercial.",
            args.provider
        );
    }
    let source = Arc::new(HttpSource::new(args.provider)?);
    let classifier: Option<Arc<dyn Classifier>> = match args.api_key {
        Some(key) if !key.trim().is_empty() => Some(Arc::new(ClaudeClassifier::new(
            Arc::new(AnthropicClient::new(key)?),
            args.classify_model.clone(),
        ))),
        _ => {
            tracing::warn!("ANTHROPIC_API_KEY not set: summaries will be null");
            None
        }
    };
    let svc = Arc::new(FlightService::new(source, classifier, Config::default()));
    let app = api::router(svc);

    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    tracing::info!(
        "overhead API on http://{} (feed {}, model {})",
        listener.local_addr()?,
        args.provider,
        args.classify_model
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
