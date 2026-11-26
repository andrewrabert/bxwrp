use std::borrow::Borrow;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;

use rmcp::handler::server::router::tool::{ToolRoute, ToolRouter};
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, JsonObject, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::transport::stdio;
use rmcp::{ServerHandler, ServiceExt, tool_handler};
use serde_json::{Value, json};

use crate::backend::Backend;
use crate::config::{McpTool, ParamSpec, RemainderSpec, Settings};
use crate::host_tool::HostExecutable;
use crate::host_tool::HostOutput;
use crate::host_tool::ScriptOutput;

pub async fn serve(_sandbox: Box<dyn Backend>, settings: Settings) -> anyhow::Result<()> {
    let service = Server::new(settings).serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

fn output_text(result: &HostOutput, limit: usize) -> String {
    let mut parts = Vec::new();
    if !result.stdout.is_empty() {
        parts.push(String::from_utf8_lossy(&result.stdout).into_owned());
    }
    if result.stdout_truncated {
        parts.push(format!("(stdout truncated to {limit} bytes)"));
    }
    if !result.stderr.is_empty() {
        parts.push(String::from_utf8_lossy(&result.stderr).into_owned());
    }
    if result.stderr_truncated {
        parts.push(format!("(stderr truncated to {limit} bytes)"));
    }
    if result.exit_code != 0 {
        parts.push(format!("(exit code {})", result.exit_code));
    }
    parts.join("\n")
}

fn success(message: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(message.into())])
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

fn tool_output(result: &HostOutput, limit: usize) -> CallToolResult {
    let text = output_text(result, limit);
    match result.exit_code {
        0 => success(text),
        _ => tool_error(text),
    }
}

pub struct Server {
    settings: Settings,
    tool_router: ToolRouter<Self>,
}

type CallFuture<'a> = Pin<Box<dyn Future<Output = CallToolResult> + Send + 'a>>;

pub trait ToolDef: Send + Sync {
    fn name(&self) -> &str;
    fn attr(&self) -> Tool;
    fn call<'a>(&'a self, server: &'a Server, arguments: JsonObject) -> CallFuture<'a>;
}

#[derive(Clone)]
pub struct Def(Arc<dyn ToolDef>);

impl Def {
    pub fn new(def: impl ToolDef + 'static) -> Self {
        Self(Arc::new(def))
    }

    #[must_use]
    pub fn name(&self) -> &str {
        self.0.name()
    }

    fn route(self) -> ToolRoute<Server> {
        let attr = self.0.attr();
        ToolRoute::new_dyn(attr, move |context: ToolCallContext<'_, Server>| {
            let def = self.clone();
            let ct = context.request_context.ct.clone();
            Box::pin(async move {
                let arguments = context.arguments.clone().unwrap_or_default();
                let result = tokio::select! {
                    biased;
                    () = ct.cancelled() => tool_error("The tool call was cancelled."),
                    result = def.0.call(context.service, arguments) => result,
                };
                Ok(result.into())
            })
        })
    }
}

impl PartialEq for Def {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name()
    }
}

impl Eq for Def {}

impl Hash for Def {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name().hash(state);
    }
}

impl Borrow<str> for Def {
    fn borrow(&self) -> &str {
        self.name()
    }
}

pub struct Invocation(McpTool);

impl Invocation {
    #[must_use]
    pub fn new(tool: McpTool) -> Self {
        Self(tool)
    }
}

impl ToolDef for Invocation {
    fn name(&self) -> &str {
        self.0.name.as_ref()
    }

    fn attr(&self) -> Tool {
        Tool::new(
            self.name().to_owned(),
            self.0.description.clone().unwrap_or_default(),
            Arc::new(tool_schema(&self.0)),
        )
    }

    fn call<'a>(&'a self, server: &'a Server, arguments: JsonObject) -> CallFuture<'a> {
        Box::pin(async move {
            let limit = server.settings.max_output_bytes();
            let result = match Call::parse(&self.0, &arguments) {
                Ok(call) => call.execute(limit).await,
                Err(message) => Err(message),
            };
            match result {
                Ok(output) => tool_output(&output, limit),
                Err(message) => tool_error(message),
            }
        })
    }
}

fn tool_schema(tool: &McpTool) -> JsonObject {
    let mut properties = serde_json::Map::new();
    let mut required: Vec<String> = Vec::new();
    let with_description = |mut property: Value, description: &Option<String>| {
        if let (Some(text), Some(object)) = (description, property.as_object_mut()) {
            object.insert(String::from("description"), json!(text));
        }
        property
    };
    if let Some(stdin) = &tool.stdin {
        properties.insert(
            String::from("stdin"),
            with_description(json!({"type": "string"}), &stdin.description),
        );
        if stdin.required {
            required.push(String::from("stdin"));
        }
    }
    for param in tool.params.iter().filter(|param| !param.hidden) {
        let property = if param.args.takes_value() {
            json!({"type": "string"})
        } else {
            json!({"type": "boolean", "default": false})
        };
        properties.insert(
            param.name.clone(),
            with_description(property, &param.description),
        );
    }
    if let Some(remainder) = &tool.remainder {
        properties.insert(
            String::from("args"),
            with_description(
                json!({"type": "array", "items": {"type": "string"}}),
                &remainder.description,
            ),
        );
    }
    let mut schema = serde_json::Map::new();
    schema.insert(String::from("type"), json!("object"));
    schema.insert(String::from("properties"), Value::Object(properties));
    schema.insert(String::from("required"), json!(required));
    schema.insert(String::from("additionalProperties"), json!(false));
    schema
}

fn scalar(name: &str, value: &Value) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        other => Err(format!("{name}: expected a string, got {other}")),
    }
}

fn present<'a>(arguments: &'a JsonObject, name: &str) -> Option<&'a Value> {
    arguments.get(name).filter(|value| !value.is_null())
}

fn param_argv(param: &ParamSpec, value: Option<&Value>) -> Result<Vec<String>, String> {
    if param.args.takes_value() {
        return match value {
            None => Ok(param.default.elements().to_vec()),
            Some(value) => param
                .args
                .fill(&scalar(&param.name, value)?)
                .map_err(|error| format!("{error:#}")),
        };
    }
    let enabled = match value {
        None => false,
        Some(Value::Bool(enabled)) => *enabled,
        Some(other) => {
            return Err(format!("{}: expected a boolean, got {other}", param.name));
        }
    };
    let fragment = if enabled { &param.args } else { &param.default };
    Ok(fragment.elements().to_vec())
}

fn remainder_argv(spec: &RemainderSpec, value: Option<&Value>) -> Result<Vec<String>, String> {
    let items = match value {
        None => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(other) => return Err(format!("args: expected an array, got {other}")),
    };
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut argv = spec.prefix.clone();
    for item in items {
        argv.push(scalar("args", item)?);
    }
    Ok(argv)
}

struct Call<'a> {
    target: &'a HostExecutable,
    argv: Vec<String>,
    stdin: Option<Vec<u8>>,
}

impl<'a> Call<'a> {
    fn parse(tool: &'a McpTool, arguments: &JsonObject) -> Result<Self, String> {
        let mut argv: Vec<String> = Vec::new();
        for param in &tool.params {
            argv.extend(param_argv(param, present(arguments, &param.name))?);
        }
        if let Some(spec) = &tool.remainder {
            argv.extend(remainder_argv(spec, present(arguments, "args"))?);
        }
        let stdin = match (&tool.stdin, present(arguments, "stdin")) {
            (Some(spec), None) if spec.required => return Err(String::from("stdin is required")),
            (Some(_), Some(value)) => Some(scalar("stdin", value)?.into_bytes()),
            _ => None,
        };
        Ok(Self {
            target: &tool.target,
            argv,
            stdin,
        })
    }

    async fn execute(self, limit: usize) -> Result<HostOutput, String> {
        self.target
            .execute(self.argv, self.stdin, ScriptOutput::Capture(limit))
            .await
            .map_err(|error| error.to_string())
    }
}

impl Server {
    fn new(mut settings: Settings) -> Self {
        let mut tool_router = ToolRouter::new();
        for def in settings.take_mcp_tools() {
            tool_router.add_route(def.route());
        }
        Self {
            settings,
            tool_router,
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(crate::APP_NAME, crate::APP_VERSION));
        if let Some(instructions) = self.settings.instructions() {
            info = info.with_instructions(instructions);
        }
        info
    }
}
