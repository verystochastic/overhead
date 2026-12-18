//! Classifications cached by ICAO hex, so each aircraft goes to Claude once.
//!
//! An answer is reused until it is older than the TTL (6 hours by default) or the
//! aircraft starts broadcasting a different callsign, which usually means a new flight.
//! Concurrent requests for the same aircraft share one in-flight call. A failed call is
//! not cached, so the next request tries again.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use tokio::sync::OnceCell;

use crate::category::Category;
use crate::classify::Verdict;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Classification {
    pub category: Category,
    pub summary: String,
    pub classified_at: DateTime<Utc>,
    /// The callsign the aircraft had when it was classified.
    pub callsign: Option<String>,
}

struct Entry {
    callsign: Option<String>,
    cell: Arc<OnceCell<Classification>>,
}

impl Entry {
    /// Usable for this callsign at this time: same callsign, and either still being
    /// classified or classified within the TTL.
    fn usable(&self, callsign: Option<&str>, now: DateTime<Utc>, ttl: Duration) -> bool {
        self.callsign.as_deref() == callsign
            && self.cell.get().is_none_or(|c| now - c.classified_at < ttl)
    }
}

/// Above this many entries, expired ones are dropped on the next insert.
const PRUNE_ABOVE: usize = 50_000;

pub struct ClassificationCache {
    ttl: Duration,
    entries: Mutex<HashMap<String, Entry>>,
}

impl ClassificationCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// A finished, still-valid classification, without classifying.
    pub fn peek(
        &self,
        hex: &str,
        callsign: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<Classification> {
        let entries = self.entries.lock().unwrap();
        let entry = entries.get(hex)?;
        if !entry.usable(callsign, now, self.ttl) {
            return None;
        }
        entry.cell.get().cloned()
    }

    /// The cached classification, or the result of `classify` if there is none.
    pub async fn get_or_classify<F, Fut>(
        &self,
        hex: &str,
        callsign: Option<&str>,
        now: DateTime<Utc>,
        classify: F,
    ) -> Result<Classification>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Verdict>>,
    {
        let cell = {
            let mut entries = self.entries.lock().unwrap();
            let reuse = entries
                .get(hex)
                .filter(|e| e.usable(callsign, now, self.ttl));
            match reuse {
                Some(e) => e.cell.clone(),
                None => {
                    if entries.len() >= PRUNE_ABOVE {
                        let ttl = self.ttl;
                        entries.retain(|_, e| {
                            e.cell.get().is_none_or(|c| now - c.classified_at < ttl)
                        });
                    }
                    let cell = Arc::new(OnceCell::new());
                    entries.insert(
                        hex.to_string(),
                        Entry {
                            callsign: callsign.map(str::to_string),
                            cell: cell.clone(),
                        },
                    );
                    cell
                }
            }
        };
        let classification = cell
            .get_or_try_init(|| async {
                let verdict = classify().await?;
                anyhow::Ok(Classification {
                    category: verdict.category,
                    summary: verdict.summary,
                    classified_at: now,
                    callsign: callsign.map(str::to_string),
                })
            })
            .await?;
        Ok(classification.clone())
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
