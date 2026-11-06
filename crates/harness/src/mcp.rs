//! Makes the tools of any MCP server available to the agent loop.
//!
//! [`McpClient`] connects to a server, either by spawning it as a child
//! process over stdio or over any transport `rmcp` accepts, and lists its
//! tools. Each one is wrapped as an [`McpTool`] that implements the harness
//! [`Tool`] trait, so the loop, the approval policy and the transcripts work
//! the same whether a tool is local or remote.
//!
//! Risk comes from the server's annotations and fails safe: only a tool that
//! declares `readOnlyHint: true` counts as [`Risk::Read`]; anything else is
//! [`Risk::Write`] and goes through the approval policy.

use std::sync::Arc;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use rmcp::model::{CallToolRequestParams, ContentBlock, Tool as McpToolSpec};
use rmcp::service::RunningService;
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;

use crate::tool::{Risk, Tool, ToolRegistry};

type Session = RunningService<RoleClient, ()>;

/// A live connection to one MCP server.
pub struct McpClient {
    session: Arc<Session>,
    tools: Vec<McpToolSpec>,
}

impl McpClient {
    /// Spawns `program` with `args` and talks MCP over its stdin and stdout.
    /// The child's stderr is inherited, so its startup errors stay visible.
    pub async fn spawn(program: &str, args: &[String], env: &[(String, String)]) -> Result<Self> {
        let command = tokio::process::Command::new(program).configure(|c| {
            c.args(args);
            c.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        });
        let transport = TokioChildProcess::new(command)
            .with_context(|| format!("could not start MCP server '{program}'"))?;
        Self::connect(transport)
            .await
            .with_context(|| format!("MCP server '{program}' did not start a session"))
    }

    /// Runs the MCP handshake over an existing transport and lists the server's tools.
    pub async fn connect<T, E, A>(transport: T) -> Result<Self>
    where
        T: rmcp::transport::IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let session = ().serve(transport).await.context("MCP initialization failed")?;
        let tools = session.list_all_tools().await.context("tools/list failed")?;
        Ok(Self { session: Arc::new(session), tools })
    }

    /// The server's name, as reported during initialization.
    pub fn server_name(&self) -> Option<String> {
        self.session
            .peer_info()
            .and_then(|i| i.server_info.as_ref().map(|s| s.name.clone()))
    }

    /// Usage guidance the server sent during initialization, if any.
    pub fn instructions(&self) -> Option<String> {
        self.session.peer_info().and_then(|i| i.instructions.clone())
    }

    /// Wraps every server tool and adds it to `registry`.
    pub fn register_tools(&self, registry: &mut ToolRegistry) {
        for spec in &self.tools {
            registry.register(McpTool::new(self.session.clone(), spec));
        }
    }

    /// Closes the session and, for a spawned server, ends the child process.
    pub async fn close(self) -> Result<()> {
        if let Ok(session) = Arc::try_unwrap(self.session) {
            session.cancel().await?;
        }
        Ok(())
    }
}

/// One tool on an MCP server, adapted to the harness [`Tool`] trait.
pub struct McpTool {
    session: Arc<Session>,
    name: String,
    description: String,
    input_schema: Value,
    risk: Risk,
}

impl McpTool {
    fn new(session: Arc<Session>, spec: &McpToolSpec) -> Self {
        Self {
            session,
            name: spec.name.to_string(),
            description: spec.description.as_deref().unwrap_or_default().to_string(),
            input_schema: Value::Object((*spec.input_schema).clone()),
            risk: risk_of(spec),
        }
    }
}

/// Only an explicit read-only annotation earns `Risk::Read`.
pub fn risk_of(spec: &McpToolSpec) -> Risk {
    match spec.annotations.as_ref().and_then(|a| a.read_only_hint) {
        Some(true) => Risk::Read,
        _ => Risk::Write,
    }
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn input_schema(&self) -> Value {
        self.input_schema.clone()
    }
    fn risk(&self) -> Risk {
        self.risk
    }

    async fn call(&self, input: Value) -> Result<Value> {
        let mut params = CallToolRequestParams::new(self.name.clone());
        match input {
            Value::Object(map) => params = params.with_arguments(map),
            Value::Null => {}
            other => bail!("tool input must be a JSON object, got {other}"),
        }
        let result = self
            .session
            .call_tool(params)
            .await
            .with_context(|| format!("MCP call to '{}' failed", self.name))?;

        let text = result
            .content
            .iter()
            .filter_map(ContentBlock::as_text)
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if result.is_error == Some(true) {
            bail!("{}", if text.is_empty() { "tool reported an error" } else { &text });
        }
        // Prefer structured content; fall back to the text blocks.
        Ok(result.structured_content.unwrap_or(Value::String(text)))
    }
}
