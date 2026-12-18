//! Claude classification of one aircraft: a category and a one- or two-sentence summary.
//!
//! The classifier sees only identity facts (callsign, registration, type, operator,
//! flags), never position, so an answer stays valid while the aircraft moves and can be
//! cached by ICAO hex.

use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use harness::llm::{LlmClient, Message, Request, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::category::Category;

/// What the classifier is told about an aircraft.
#[derive(Debug, Clone, Serialize)]
pub struct Facts {
    pub icao_hex: String,
    pub callsign: Option<String>,
    pub registration: Option<String>,
    pub type_code: Option<String>,
    pub type_description: Option<String>,
    pub operator: Option<String>,
    /// ADS-B emitter category, e.g. A3 (large) or A7 (rotorcraft).
    pub emitter_category: Option<String>,
    /// The feed database's military flag. It is sometimes wrong.
    pub military_flag: bool,
    /// The category the deterministic rules chose.
    pub rules_category: Category,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Verdict {
    pub category: Category,
    pub summary: String,
}

#[async_trait]
pub trait Classifier: Send + Sync {
    async fn classify(&self, facts: &Facts) -> Result<Verdict>;
}

const TOOL_NAME: &str = "record_classification";

const SYSTEM: &str = "You classify one aircraft seen on ADS-B for a flight data API. \
You are given identity facts only. Choose a category: commercial (scheduled or charter \
passenger airline, business aviation operators flying for hire), cargo (freight \
operators), military (armed forces, including transports and tankers), \
general_aviation (private, training, medical, police and other non-airline flying), or \
unknown when the facts do not support a choice. The military_flag comes from a \
community database and is sometimes wrong, for example on manufacturer test \
registrations; weigh it against the callsign and operator. Write a summary of one or two \
plain sentences, at most 40 words, saying what the aircraft is and who likely operates \
it. Use only the facts given: do not invent routes, destinations or owners, and say \
'likely' when you infer. If operator is null, do not try to identify the owner. \
Always answer by calling record_classification exactly once.";

pub struct ClaudeClassifier {
    llm: Arc<dyn LlmClient>,
    model: String,
}

impl ClaudeClassifier {
    pub fn new(llm: Arc<dyn LlmClient>, model: impl Into<String>) -> Self {
        Self {
            llm,
            model: model.into(),
        }
    }

    fn tool() -> ToolSpec {
        ToolSpec {
            name: TOOL_NAME.into(),
            description: "Record the category and summary for the aircraft.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "category": { "type": "string", "enum": Category::ALL },
                    "summary": { "type": "string", "description": "One or two sentences, at most 40 words." }
                },
                "required": ["category", "summary"],
                "additionalProperties": false
            }),
        }
    }
}

/// Reads the verdict from the tool call, or from a JSON object in the text as a fallback.
pub fn parse_verdict(content: &[Value], text: &str) -> Result<Verdict> {
    let input = content
        .iter()
        .find(|b| {
            b.get("type").and_then(Value::as_str) == Some("tool_use")
                && b.get("name").and_then(Value::as_str) == Some(TOOL_NAME)
        })
        .and_then(|b| b.get("input").cloned())
        .or_else(|| {
            let start = text.find('{')?;
            let end = text.rfind('}')?;
            serde_json::from_str(&text[start..=end]).ok()
        })
        .ok_or_else(|| anyhow!("model did not return a classification"))?;

    let category = input
        .get("category")
        .and_then(Value::as_str)
        .and_then(Category::parse)
        .ok_or_else(|| anyhow!("model returned an invalid category: {input}"))?;
    let summary = input
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if summary.is_empty() {
        bail!("model returned an empty summary");
    }
    let summary: String = summary.chars().take(400).collect();
    Ok(Verdict { category, summary })
}

#[async_trait]
impl Classifier for ClaudeClassifier {
    async fn classify(&self, facts: &Facts) -> Result<Verdict> {
        let request = Request {
            model: self.model.clone(),
            max_tokens: 300,
            system: SYSTEM.into(),
            tools: vec![Self::tool()],
            messages: vec![Message::user_text(serde_json::to_string_pretty(facts)?)],
        };
        let response = self.llm.complete(&request).await?;
        parse_verdict(&response.content, &response.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tool_call() {
        let content = vec![json!({
            "type": "tool_use", "id": "t1", "name": TOOL_NAME,
            "input": { "category": "cargo", "summary": "A FedEx Boeing 767 freighter." }
        })];
        let v = parse_verdict(&content, "").unwrap();
        assert_eq!(v.category, Category::Cargo);
        assert_eq!(v.summary, "A FedEx Boeing 767 freighter.");
    }

    #[test]
    fn falls_back_to_json_text() {
        let text = "Here: {\"category\": \"military\", \"summary\": \"A C-17.\"}";
        let v = parse_verdict(&[], text).unwrap();
        assert_eq!(v.category, Category::Military);
    }

    #[test]
    fn rejects_bad_answers() {
        assert!(parse_verdict(&[], "no json here").is_err());
        let bad = vec![json!({"type": "tool_use", "name": TOOL_NAME,
            "input": {"category": "spaceship", "summary": "x"}})];
        assert!(parse_verdict(&bad, "").is_err());
        let empty = vec![json!({"type": "tool_use", "name": TOOL_NAME,
            "input": {"category": "cargo", "summary": "  "}})];
        assert!(parse_verdict(&empty, "").is_err());
    }
}
