use std::collections::HashMap;
use std::future::Future;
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
use crate::config::{ArgType, McpSettings, McpTool, ParamKind, Settings, Unset};
use crate::host::{HostExecutable, HostOutput, ScriptOutput};

pub async fn serve(_sandbox: Box<dyn Backend>, settings: Settings) -> anyhow::Result<()> {
    let service = Server::new(settings.into_mcp())?.serve(stdio()).await?;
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

fn tool_output(tool: &McpTool, result: &HostOutput, limit: usize) -> CallToolResult {
    let text = output_text(result, limit);
    if tool.ok_exit_codes.contains(&result.exit_code) {
        success(text)
    } else {
        tool_error(text)
    }
}

pub struct Server {
    instructions: Option<String>,
    max_output_bytes: usize,
    tool_router: ToolRouter<Self>,
}

type CallFuture<'a> = Pin<Box<dyn Future<Output = CallToolResult> + Send + 'a>>;

trait ToolDef: Send + Sync {
    fn name(&self) -> &McpToolName;
    fn description(&self) -> Option<&str>;
    fn input_schema(&self) -> Arc<JsonObject>;
    fn call<'a>(&'a self, server: &'a Server, arguments: JsonObject) -> CallFuture<'a>;
}

#[derive(Clone)]
struct Def(Arc<dyn ToolDef>);

impl Def {
    fn new(def: impl ToolDef + 'static) -> Self {
        Self(Arc::new(def))
    }

    /// The route `tools/list` and `tools/call` reach this tool by, under its name.
    fn route(self) -> ToolRoute<Server> {
        let attr = Tool::new(
            self.0.name().as_ref().to_owned(),
            self.0.description().unwrap_or_default().to_owned(),
            self.0.input_schema(),
        );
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

/// An MCP tool's name, as the MCP spec's rule for tool names allows it.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String", extend("pattern" = "^[A-Za-z0-9_.-]{1,128}$"))]
pub struct McpToolName(String);

impl TryFrom<String> for McpToolName {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        if rmcp::handler::server::tool_name_validation::validate_and_warn_tool_name(&name) {
            Ok(Self(name))
        } else {
            Err(format!(
                "{name}: an MCP tool name holds 1 to 128 of A-Z, a-z, 0-9, _, - and ."
            ))
        }
    }
}

impl AsRef<str> for McpToolName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<McpToolName> for String {
    fn from(name: McpToolName) -> Self {
        name.0
    }
}

/// The JSON Schema of a `{{ value }}`: its `type`, and an `enum` whose every element is of the `type`.
#[derive(Clone)]
pub struct ValueSpec {
    schema: Value,
}

impl ValueSpec {
    /// `string` when no `type` is stated.
    pub fn new(r#type: Option<ArgType>, r#enum: Option<Vec<Value>>) -> anyhow::Result<Self> {
        let mut schema = json!({"type": r#type.unwrap_or(ArgType::String)});
        match r#enum {
            None => {}
            Some(elements) if elements.is_empty() => anyhow::bail!("enum is empty"),
            Some(elements) => {
                let of_type = jsonschema::draft202012::new(&schema)
                    .map_err(|error| anyhow::anyhow!("type: {error}"))?;
                for element in &elements {
                    of_type
                        .validate(element)
                        .map_err(|error| anyhow::anyhow!("enum: {error}"))?;
                }
                schema["enum"] = Value::Array(elements);
            }
        }
        Ok(Self { schema })
    }
}

/// A config-defined tool: its definition, and the `inputSchema` built from it.
struct Invocation {
    tool: McpTool,
    /// The `inputSchema` as `tools/list` advertises it: hidden args left out.
    input_schema: Arc<JsonObject>,
    /// The `inputSchema` every `tools/call` is held to: hidden args included.
    validator: jsonschema::Validator,
}

impl Invocation {
    fn new(tool: McpTool) -> anyhow::Result<Self> {
        let mut properties = serde_json::Map::new();
        let mut required: Vec<&str> = Vec::new();
        let mut hidden: Vec<&str> = Vec::new();
        if let Some(stdin) = &tool.stdin {
            let mut property = json!({"type": "string"});
            if let Some(text) = &stdin.description {
                property["description"] = json!(text);
            }
            properties.insert(String::from("stdin"), property);
            if stdin.required {
                required.push("stdin");
            }
        }
        for param in &tool.params {
            let mut property = match &param.kind {
                ParamKind::Flag { .. } => json!({"type": "boolean", "default": false}),
                ParamKind::Value { value, .. } => value.schema.clone(),
            };
            if let Some(text) = &param.description {
                property["description"] = json!(text);
            }
            properties.insert(param.name.clone(), property);
            match &param.kind {
                ParamKind::Flag { required: true, .. }
                | ParamKind::Value {
                    unset: Unset::Required,
                    ..
                } => required.push(&param.name),
                ParamKind::Flag {
                    required: false, ..
                }
                | ParamKind::Value {
                    unset: Unset::Default(_),
                    ..
                } => {}
            }
            if param.hidden {
                hidden.push(&param.name);
            }
        }
        if let Some(remainder) = &tool.remainder {
            let mut property = json!({"type": "array", "items": {"type": "string"}});
            if let Some(text) = &remainder.description {
                property["description"] = json!(text);
            }
            properties.insert(String::from("args"), property);
        }
        let validator = jsonschema::draft202012::new(&json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }))
        .map_err(|error| anyhow::anyhow!("tool {}: inputSchema: {error}", tool.name.as_ref()))?;
        properties.retain(|name, _| !hidden.contains(&name.as_str()));
        required.retain(|name| !hidden.contains(name));
        let mut input_schema = serde_json::Map::new();
        input_schema.insert(String::from("type"), json!("object"));
        input_schema.insert(String::from("required"), json!(required));
        input_schema.insert(String::from("properties"), Value::Object(properties));
        input_schema.insert(String::from("additionalProperties"), json!(false));
        Ok(Self {
            input_schema: Arc::new(input_schema),
            validator,
            tool,
        })
    }

    /// The `arguments` of a `tools/call`, when they are valid against the `inputSchema`.
    fn arguments(&self, arguments: JsonObject) -> Result<Arguments, String> {
        let arguments = Value::Object(arguments);
        let invalid: Vec<String> = self
            .validator
            .iter_errors(&arguments)
            .map(|error| format!("arguments{}: {error}", error.instance_path()))
            .collect();
        if !invalid.is_empty() {
            return Err(invalid.join("\n"));
        }
        serde_json::from_value(arguments).map_err(|error| format!("arguments: {error}"))
    }
}

impl ToolDef for Invocation {
    fn name(&self) -> &McpToolName {
        &self.tool.name
    }

    fn description(&self) -> Option<&str> {
        self.tool.description.as_deref()
    }

    fn input_schema(&self) -> Arc<JsonObject> {
        Arc::clone(&self.input_schema)
    }

    fn call<'a>(&'a self, server: &'a Server, arguments: JsonObject) -> CallFuture<'a> {
        Box::pin(async move {
            let limit = server.max_output_bytes;
            let call = self
                .arguments(arguments)
                .and_then(|arguments| Call::new(&self.tool, arguments));
            let result = match call {
                Ok(call) => call.execute(limit).await,
                Err(message) => Err(message),
            };
            match result {
                Ok(output) => tool_output(&self.tool, &output, limit),
                Err(message) => tool_error(message),
            }
        })
    }
}

/// The `arguments` of one `tools/call`, valid against the tool's `inputSchema`.
#[derive(serde::Deserialize)]
struct Arguments {
    stdin: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(flatten)]
    arg: HashMap<String, Value>,
}

struct Call<'a> {
    target: &'a HostExecutable,
    argv: Vec<String>,
    stdin: Option<Vec<u8>>,
}

impl<'a> Call<'a> {
    fn new(tool: &'a McpTool, mut arguments: Arguments) -> Result<Self, String> {
        let mut argv: Vec<String> = Vec::new();
        for param in &tool.params {
            let invalid = |reason: String| format!("arguments/{}: {reason}", param.name);
            argv.extend(match (&param.kind, arguments.arg.remove(&param.name)) {
                (ParamKind::Flag { on, .. }, Some(Value::Bool(true))) => on.clone(),
                (ParamKind::Flag { off, .. }, _) => off.clone(),
                (
                    ParamKind::Value {
                        unset: Unset::Default(argv),
                        ..
                    },
                    None,
                ) => argv.clone(),
                (
                    ParamKind::Value {
                        unset: Unset::Required,
                        ..
                    },
                    None,
                ) => return Err(invalid(String::from("a required property"))),
                (ParamKind::Value { args, .. }, Some(argument)) => args
                    .fill(&argument)
                    .map_err(|error| invalid(format!("{error:#}")))?,
            });
        }
        if let Some(remainder) = &tool.remainder
            && !arguments.args.is_empty()
        {
            argv.extend(remainder.prefix.iter().cloned());
            argv.extend(arguments.args);
        }
        Ok(Self {
            target: &tool.target,
            argv,
            stdin: arguments.stdin.map(String::into_bytes),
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
    /// Every tool the server serves is defined here, once, before it serves.
    fn new(settings: McpSettings) -> anyhow::Result<Self> {
        let mut tool_router = ToolRouter::new();
        for tool in settings.tools {
            tool_router.add_route(Def::new(Invocation::new(tool)?).route());
        }
        Ok(Self {
            instructions: settings.instructions,
            max_output_bytes: settings.max_output_bytes,
            tool_router,
        })
    }
}

#[tool_handler(router = self.tool_router)]
#[expect(
    clippy::unused_async_trait_impl,
    reason = "rmcp's tool_handler generates async trait methods that need no await"
)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(crate::APP_NAME, crate::APP_VERSION));
        if let Some(instructions) = self.instructions.as_deref() {
            info = info.with_instructions(instructions);
        }
        info
    }
}
