//! `commons mcp`: the operation table as MCP tools over stdio. `tools/list` is a loop over
//! [`OPS`] (tool `commons_<name>`); `tools/call` builds the [`Op`] from the arguments and posts it
//! like the CLI. A refusal is a tool error carrying `{code, cause, fix}`.

use crate::client::{Client, ClientError, OpInfo};
use crate::ids::fresh_command_id;
use crate::ops::{Op, OPS};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler};
use serde_json::{json, Value};
use std::sync::Arc;

/// The MCP tool name of an operation: `commons_` and the name with `_` for `-`.
#[must_use]
pub fn tool_name(op: &str) -> String {
    format!("commons_{}", op.replace('-', "_"))
}

fn op_of_tool(tool: &str) -> Option<&'static str> {
    OPS.iter().map(|s| s.name).find(|n| tool_name(n) == tool)
}

pub struct CommonsMcp {
    client: Arc<Client>,
}

impl CommonsMcp {
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client: Arc::new(client),
        }
    }

    /// The tool list: one tool per operation the caller may call, from `GET /ops`. A worker sees
    /// only what it can use, which keeps its context small (code-mode research, 2026-11-22).
    ///
    /// # Errors
    /// [`ClientError`] when the service cannot be reached or refuses the token.
    pub async fn tools(&self) -> Result<Vec<Tool>, ClientError> {
        Ok(self
            .client
            .list_ops()
            .await?
            .into_iter()
            .map(|info| tool_of(&info))
            .collect())
    }

    /// Run one tool call.
    pub async fn call(
        &self,
        tool: &str,
        arguments: Option<serde_json::Map<String, Value>>,
    ) -> CallToolResult {
        let Some(name) = op_of_tool(tool) else {
            return failure(
                &json!({"code": "bad_request", "cause": format!("`{tool}` is not a Commons tool"), "fix": "call tools/list"}),
            );
        };
        let op = match Op::from_parts(name, Value::Object(arguments.unwrap_or_default())) {
            Ok(op) => op,
            Err(r) => {
                let r = r.render();
                return failure(&json!({"code": r.code, "cause": r.cause, "fix": r.fix}));
            }
        };
        let id = fresh_command_id();
        match self.client.call(&op, &id).await {
            Ok(reply) => {
                CallToolResult::success(vec![ContentBlock::text(reply.with_token().to_string())])
            }
            Err(ClientError::Refused(r)) => failure(
                &json!({"code": r.code, "cause": r.cause, "fix": r.fix, "command_id": id.as_str()}),
            ),
            Err(other) => failure(
                &json!({"code": "unavailable", "cause": other.to_string(), "fix": "start the service: systemctl --user start commons", "command_id": id.as_str()}),
            ),
        }
    }
}

fn tool_of(info: &OpInfo) -> Tool {
    let schema = info.input.as_object().cloned().unwrap_or_default();
    Tool::new(
        tool_name(&info.name),
        format!("{}. Needs: {}.", info.summary, info.needs),
        Arc::new(schema),
    )
}

fn failure(body: &Value) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(body.to_string())])
}

impl ServerHandler for CommonsMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "Commons is the agent board. Read ready tasks, claim one under a lease, post, renew while you work, complete it with a reviewer. A refusal states its cause and fix.",
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .tools()
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        Ok(self.call(&request.name, request.arguments).await.into())
    }
}

/// Serve MCP on stdin and stdout until the client closes them.
///
/// # Errors
/// When the transport fails to start or stops with an error.
pub async fn serve_stdio(client: Client) -> anyhow::Result<()> {
    use rmcp::ServiceExt as _;
    let running = CommonsMcp::new(client)
        .serve(rmcp::transport::stdio())
        .await?;
    running.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_takes_its_name_description_and_schema_from_the_listing() {
        let info = OpInfo {
            name: "send-back".into(),
            access: "write".into(),
            needs: "review on the channel".into(),
            summary: "Send a task back".into(),
            input: json!({"type": "object", "properties": {"thread": {}}}),
        };
        let tool = tool_of(&info);
        assert_eq!(tool.name, "commons_send_back");
        assert!(
            tool.description.as_deref().is_some_and(
                |d| d.contains("Send a task back") && d.contains("review on the channel")
            )
        );
        assert!(tool.input_schema.contains_key("properties"));
        let flat = tool_of(&OpInfo {
            input: json!(5),
            ..info
        });
        assert!(
            flat.input_schema.is_empty(),
            "a schema that is not an object becomes an empty one"
        );
        assert_eq!(op_of_tool("commons_send_back"), Some("send-back"));
        assert_eq!(op_of_tool("commons_nope"), None);
    }
}
