//! ADS-B data sources.
//!
//! [`Source`] is the seam for swapping where data comes from. Today it is backed by free
//! community aggregators over HTTP; a local RTL-SDR decoder can implement the same trait.

mod model;

use std::fmt;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;

pub use model::{Aircraft, Altitude, Flags, Snapshot};

/// A circle on the map to watch.
#[derive(Debug, Clone, Copy)]
pub struct Area {
    pub lat: f64,
    pub lon: f64,
    /// Radius in nautical miles. The aggregators cap this at 250.
    pub radius_nm: f64,
}

impl Area {
    pub fn new(lat: f64, lon: f64, radius_nm: f64) -> Result<Self> {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            bail!("invalid coordinates {lat}, {lon}");
        }
        if !(radius_nm > 0.0 && radius_nm <= 250.0) {
            bail!("radius must be between 0 and 250 nm, got {radius_nm}");
        }
        Ok(Self {
            lat,
            lon,
            radius_nm,
        })
    }
}

#[async_trait]
pub trait Source: Send + Sync {
    /// Every aircraft currently inside `area`.
    async fn fetch(&self, area: Area) -> Result<Snapshot>;
    /// The aircraft with this ICAO hex, wherever it is. The snapshot is empty when the
    /// network is not hearing it.
    async fn fetch_hex(&self, hex: &str) -> Result<Snapshot> {
        bail!("{} cannot look aircraft up by hex ({hex})", self.name())
    }
    /// Short name for logs and attribution.
    fn name(&self) -> &'static str;
    /// The fastest polling interval the provider's terms allow.
    fn min_interval(&self) -> Duration;
}

/// Free aggregators that serve the readsb JSON format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// <https://adsb.fi> open data. Personal, non-commercial use, with attribution;
    /// 1 request per second. Includes owner/operator, type description and year.
    AdsbFi,
    /// <https://adsb.lol>, open data under ODbL. Registration and type, no owner.
    AdsbLol,
}

impl Provider {
    fn url(self, a: Area) -> String {
        match self {
            Provider::AdsbFi => format!(
                "https://opendata.adsb.fi/api/v3/lat/{}/lon/{}/dist/{}",
                a.lat, a.lon, a.radius_nm
            ),
            Provider::AdsbLol => {
                format!(
                    "https://api.adsb.lol/v2/point/{}/{}/{}",
                    a.lat, a.lon, a.radius_nm
                )
            }
        }
    }
}

impl Provider {
    fn hex_url(self, hex: &str) -> String {
        match self {
            Provider::AdsbFi => format!("https://opendata.adsb.fi/api/v2/hex/{hex}"),
            Provider::AdsbLol => format!("https://api.adsb.lol/v2/hex/{hex}"),
        }
    }

    /// Whether the provider's terms allow commercial reuse of its data.
    /// adsb.fi open data is personal and non-commercial only; adsb.lol is ODbL, which
    /// allows it with attribution (and share-alike for derived databases).
    pub fn allows_commercial_use(self) -> bool {
        matches!(self, Provider::AdsbLol)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::AdsbFi => "adsb.fi",
            Provider::AdsbLol => "adsb.lol",
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Provider {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "adsb.fi" | "adsbfi" => Ok(Provider::AdsbFi),
            "adsb.lol" | "adsblol" => Ok(Provider::AdsbLol),
            other => bail!("unknown provider {other:?}; use adsb.fi or adsb.lol"),
        }
    }
}

pub struct HttpSource {
    provider: Provider,
    http: reqwest::Client,
}

impl HttpSource {
    pub fn new(provider: Provider) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("overhead/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { provider, http })
    }
}

impl HttpSource {
    async fn get(&self, url: String) -> Result<Snapshot> {
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        let body = resp.bytes().await?;
        if !status.is_success() {
            bail!(
                "{} returned {status}: {}",
                self.provider,
                String::from_utf8_lossy(&body)
                    .chars()
                    .take(200)
                    .collect::<String>()
            );
        }
        serde_json::from_slice(&body).with_context(|| format!("parsing {} response", self.provider))
    }
}

#[async_trait]
impl Source for HttpSource {
    async fn fetch(&self, area: Area) -> Result<Snapshot> {
        self.get(self.provider.url(area)).await
    }

    async fn fetch_hex(&self, hex: &str) -> Result<Snapshot> {
        self.get(self.provider.hex_url(hex)).await
    }

    fn name(&self) -> &'static str {
        self.provider.as_str()
    }

    fn min_interval(&self) -> Duration {
        Duration::from_secs(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_rejects_bad_input() {
        assert!(Area::new(91.0, 0.0, 10.0).is_err());
        assert!(Area::new(0.0, 0.0, 0.0).is_err());
        assert!(Area::new(0.0, 0.0, 251.0).is_err());
        assert!(Area::new(47.45, -122.31, 25.0).is_ok());
    }

    #[test]
    fn provider_urls() {
        let a = Area::new(47.45, -122.31, 25.0).unwrap();
        assert_eq!(
            Provider::AdsbFi.url(a),
            "https://opendata.adsb.fi/api/v3/lat/47.45/lon/-122.31/dist/25"
        );
        assert_eq!(
            Provider::AdsbLol.url(a),
            "https://api.adsb.lol/v2/point/47.45/-122.31/25"
        );
        assert_eq!(
            Provider::AdsbLol.hex_url("a30460"),
            "https://api.adsb.lol/v2/hex/a30460"
        );
        assert_eq!(
            Provider::AdsbFi.hex_url("a30460"),
            "https://opendata.adsb.fi/api/v2/hex/a30460"
        );
    }
}
