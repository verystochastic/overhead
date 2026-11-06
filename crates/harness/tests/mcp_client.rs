//! Runs the agent loop with a scripted model on tools served by a real MCP
//! server, connected through an in-memory transport.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use harness::harness::{Agent, Config, Outcome, ScriptedLlm};
use harness::llm::Response;
use harness::mcp::McpClient;
use harness::tool::{DenyApprover, Policy, Risk, ToolRegistry};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone)]
struct TestServer {
    saves: Arc<AtomicUsize>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LookArgs {
    hex: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Sighting {
    hex: String,
    passes: u32,
}

#[tool_router]
impl TestServer {
    /// Look up an aircraft.
    #[tool(annotations(read_only_hint = true))]
    async fn look(&self, Parameters(args): Parameters<LookArgs>) -> Result<Json<Sighting>, CallToolResult> {
        if args.hex == "bad" {
            return Err(CallToolResult::error(vec![ContentBlock::text("no such aircraft")]));
        }
        Ok(Json(Sighting { hex: args.hex, passes: 3 }))
    }

    /// Save something. No read-only annotation, so the harness must treat it as a write.
    #[tool]
    async fn save(&self) -> String {
        self.saves.fetch_add(1, Ordering::SeqCst);
        "saved".into()
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for TestServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Test server instructions.")
    }
}

async fn connect(saves: Arc<AtomicUsize>) -> McpClient {
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let server = TestServer { saves, tool_router: TestServer::tool_router() }
            .serve(server_io)
            .await
            .unwrap();
        let _ = server.waiting().await;
    });
    McpClient::connect(client_io).await.unwrap()
}

fn tool_call(id: &str, name: &str, input: Value) -> Response {
    serde_json::from_value(json!({
        "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }],
        "stop_reason": "tool_use"
    }))
    .unwrap()
}

fn answer(text: &str) -> Response {
    serde_json::from_value(json!({
        "content": [{ "type": "text", "text": text }],
        "stop_reason": "end_turn"
    }))
    .unwrap()
}

/// The tool_result block the model was sent before its `n`th response.
fn result_sent(llm: &ScriptedLlm, n: usize) -> Value {
    llm.requests.lock().unwrap()[n].messages.last().unwrap().content[0].clone()
}

#[tokio::test]
async fn tools_are_discovered_with_safe_risk_levels() {
    let client = connect(Arc::new(AtomicUsize::new(0))).await;
    assert_eq!(client.instructions().as_deref(), Some("Test server instructions."));

    let mut tools = ToolRegistry::default();
    client.register_tools(&mut tools);
    assert_eq!(tools.names(), ["look", "save"]);
    assert_eq!(tools.get("look").unwrap().risk(), Risk::Read);
    assert_eq!(tools.get("save").unwrap().risk(), Risk::Write, "unannotated tools are writes");

    let schema = tools.get("look").unwrap().input_schema();
    assert_eq!(schema["required"], json!(["hex"]));
}

#[tokio::test]
async fn agent_loop_runs_mcp_tools() {
    let saves = Arc::new(AtomicUsize::new(0));
    let client = connect(saves.clone()).await;
    let mut tools = ToolRegistry::default();
    client.register_tools(&mut tools);

    let llm = Arc::new(ScriptedLlm::new(vec![
        tool_call("t1", "look", json!({ "hex": "a1b2c3" })),
        tool_call("t2", "look", json!({ "hex": "bad" })),
        tool_call("t3", "save", json!({})),
        answer("all done"),
    ]));
    // Writes need approval and the approver refuses, so `save` must never reach the server.
    let mut agent = Agent::new(
        llm.clone(),
        tools,
        Arc::new(DenyApprover),
        Config {
            model: "test".into(),
            max_tokens: 100,
            max_turns: 10,
            system: "sys".into(),
            policy: Policy { auto_approve_writes: false },
        },
    );

    let reply = agent.send("go").await.unwrap();
    assert_eq!(reply.outcome, Outcome::Done);
    assert_eq!(reply.text, "all done");

    // Structured content reaches the model as JSON.
    let ok = result_sent(&llm, 1);
    assert_eq!(ok["is_error"], false);
    let body: Value = serde_json::from_str(ok["content"].as_str().unwrap()).unwrap();
    assert_eq!(body, json!({ "hex": "a1b2c3", "passes": 3 }));

    // A server-side tool error comes back as an error result with its message.
    let err = result_sent(&llm, 2);
    assert_eq!(err["is_error"], true);
    assert!(err["content"].as_str().unwrap().contains("no such aircraft"));

    // The declined write never ran.
    let declined = result_sent(&llm, 3);
    assert_eq!(declined["is_error"], true);
    assert!(declined["content"].as_str().unwrap().contains("declined"));
    assert_eq!(saves.load(Ordering::SeqCst), 0);

    drop(agent);
    client.close().await.unwrap();
}
