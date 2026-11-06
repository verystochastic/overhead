//! Domain-agnostic agent harness, carried over from hk-pipeline.
//!
//! - [`llm`]: Messages API client with retries and prompt caching
//! - [`tool`]: `Tool` trait, risk levels and approval policy
//! - [`harness`]: the agent loop, result truncation and JSONL transcripts

pub mod harness;
pub mod llm;
pub mod tool;
