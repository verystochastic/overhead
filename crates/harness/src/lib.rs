//! Domain-agnostic agent harness, carried over from hk-pipeline.
//!
//! - [`llm`]: Messages API client with retries and prompt caching
//! - [`tool`]: `Tool` trait, risk levels and approval policy
//! - [`harness`]: the agent loop, result truncation and JSONL transcripts
//! - [`mcp`]: MCP client that exposes a server's tools to the loop

pub mod harness;
pub mod llm;
pub mod mcp;
pub mod tool;
