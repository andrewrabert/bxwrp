use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;

use crate::filter::PathFilter;
use crate::host::HostExecutable;
use crate::mcp::{McpToolName, ValueSpec};
use crate::template::{ArgsTemplate, RunInfo, ValueTemplate};

pub(crate) const GLOBAL_CONFIG_FILE_NAME: &str = "config.yaml";

/// bxwrp's directory in the user's configuration directory, where its global config file is.
#[must_use]
pub(crate) fn global_config_dir() -> Option<PathBuf> {
    use etcetera::BaseStrategy as _;

    etcetera::choose_base_strategy()
        .ok()
        .map(|strategy| strategy.config_dir().join("bxwrp"))
}

pub(crate) const LOCAL_CONFIG_FILE_NAME: &str = ".bxwrp.yaml";

/// Names the one config file a run reads when no --config is given.
pub(crate) const CONFIG_ENV: &str = "BXWRP_CONFIG";

pub struct Host {
    cwd: PathBuf,
    paths: Vec<PathBuf>,
    config: Config,
}

impl Host {
    pub fn load(cli_paths: &[PathBuf]) -> anyhow::Result<Self> {
        let cwd = std::env::current_dir().context("the directory bxwrp runs in is unreadable")?;
        let paths: Vec<PathBuf> = if cli_paths.is_empty() {
            match std::env::var_os(CONFIG_ENV) {
                Some(value) if !value.is_empty() => vec![PathBuf::from(value)],
                Some(_) => Vec::new(),
                None => global_config_dir()
                    .map(|dir| dir.join(GLOBAL_CONFIG_FILE_NAME))
                    .filter(|path| path.is_file())
                    .into_iter()
                    .chain(
                        cwd.ancestors()
                            .map(|dir| dir.join(LOCAL_CONFIG_FILE_NAME))
                            .find(|path| path.is_file()),
                    )
                    .collect(),
            }
        } else {
            cli_paths
                .iter()
                .filter(|path| !path.as_os_str().is_empty())
                .cloned()
                .collect()
        };
        let mut config = Config::default();
        for path in &paths {
            config = config.merge(Config::load(path)?);
        }
        Ok(Self { cwd, paths, config })
    }

    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    #[must_use]
    pub fn merge(self, overlay: Config) -> Config {
        self.config.merge(overlay)
    }

    pub fn resolve(self, overlay: Config) -> anyhow::Result<Settings> {
        let Self { cwd, config, .. } = self;
        Settings::resolve(config.merge(overlay), &cwd)
    }
}

pub const SANDBOX_USERNAME: &str = "sandbox";

pub const SANDBOX_HOSTNAME: &str = "sandbox";

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(from = "String", into = "String")]
#[schemars(with = "String")]
pub enum ToolPath {
    Program(String),
    Path(PathBuf),
}

impl From<String> for ToolPath {
    fn from(value: String) -> Self {
        if value.contains('/') {
            Self::Path(PathBuf::from(value))
        } else {
            Self::Program(value)
        }
    }
}

impl From<ToolPath> for String {
    fn from(path: ToolPath) -> Self {
        match path {
            ToolPath::Program(program) => program,
            ToolPath::Path(path) => path.display().to_string(),
        }
    }
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Config files merged under this one, in order, each relative to this file's directory; this file is merged over them
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,

    /// Backend that runs the sandbox; see `bxwrp docs backends`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::backend::Kind>,

    /// Working directory inside the sandbox; a relative path is from the directory bxwrp runs in
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,

    /// User name inside the sandbox; bashkit only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,

    /// Host name inside the sandbox; bashkit and bwrap only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,

    /// What a command that is not found prints after bash's own message: a minijinja template of the merged `config`; bashkit only; see `bxwrp docs tools`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_not_found: Option<String>,

    /// Environment variables of the sandbox, its only ones
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<EnvConfig>,

    /// Network access from the sandbox; see `bxwrp docs backends`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpConfig>,

    /// Size limits
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsConfig>,

    /// The sandbox's file system: its mount layers and filters; see `bxwrp docs mounts`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<PathsConfig>,

    /// Host programs the sandbox runs as commands, by command name; see `bxwrp docs tools`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<BTreeMap<ToolName, ToolConfig>>,

    /// What `bxwrp mcp` serves; see `bxwrp docs mcp`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpConfig>,
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathsConfig {
    /// What to hide from the whole view, in gitignore syntax rooted at /; a hidden directory hides everything under it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,

    /// When given, the only files of the whole view to show, in gitignore syntax rooted at /; directories stay
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,

    /// Layers, applied in order, each replacing everything under its target
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mounts: Option<Vec<MountConfig>>,
}

#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    /// The server's instructions to its client
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,

    /// The only tools to serve; every tool when unset
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<Vec<McpToolName>>,

    /// Tools by name, each running a host program; a name holds 1 to 128 of A-Z, a-z, 0-9, _, - and .
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<BTreeMap<McpToolName, McpToolConfig>>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpToolConfig {
    /// The program: a name looked up on the host's PATH, or a path holding /; or a list, the program then the arguments every call starts with
    pub path: McpToolPath,

    /// Host directory the program runs in; the directory bxwrp runs in when unset
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,

    /// Variables added to bxwrp's own environment for the program
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<EnvConfig>,

    /// The tool's description, as the client sees it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Give the tool a `stdin` string input, written to the program's stdin
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<StdinConfig>,

    /// Inputs by name, each adding argv elements, in this order; see `bxwrp docs mcp`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arg: Option<indexmap::IndexMap<ToolName, ArgConfig>>,

    /// Give the tool an `args` input, a list of strings added to the argv last
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<RemainderConfig>,

    /// Exit codes that are a normal result rather than a tool error; `[0]` when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok_exit_codes: Option<Vec<i32>>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum McpToolPath {
    Program(ToolPath),
    Argv(Vec<String>),
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StdinConfig {
    /// The input's description, as the client sees it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// The caller must supply it
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArgConfig {
    /// The input's description, as the client sees it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// The argv elements the input adds: a boolean input that adds them when true, unless one names `{{ value }}`, which makes it an input of `type` they are rendered with
    pub args: Vec<String>,

    /// The argv elements added when the input is false or left out; none names `{{ value }}`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Vec<String>>,

    /// Leave the input out of the inputSchema the client sees; a call may still give it
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,

    /// The caller must supply this arg.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,

    /// The JSON Schema `type` of `{{ value }}`; `string` when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<ArgType>,

    /// The JSON Schema `enum` of `{{ value }}`: the only values it may be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#enum: Option<Vec<serde_json::Value>>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ArgType {
    String,
    Integer,
    Number,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemainderConfig {
    /// The input's description, as the client sees it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// The argv elements before the caller's args, added only when it gives some
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<Vec<String>>,
}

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
#[schemars(with = "String", extend("pattern" = "^[^/]+$"))]
pub struct ToolName(String);

impl TryFrom<String> for ToolName {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        if name.is_empty() {
            return Err(String::from("a tool name is empty"));
        }
        if name.contains('/') {
            return Err(format!("{name}: a tool name holds no /"));
        }
        Ok(Self(name))
    }
}

impl AsRef<str> for ToolName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ToolName> for String {
    fn from(name: ToolName) -> Self {
        name.0
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct EnvConfig(BTreeMap<String, String>);

impl<'de> serde::Deserialize<'de> for EnvConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Names;

        impl<'de> serde::de::Visitor<'de> for Names {
            type Value = EnvConfig;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object of environment names to string values")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<EnvConfig, M::Error> {
                let mut names = BTreeMap::new();
                while let Some(name) = map.next_key::<String>()? {
                    let value = map.next_value::<serde_json::Value>()?;
                    match value {
                        serde_json::Value::String(value) => {
                            names.insert(name, value);
                        }
                        other => {
                            return Err(serde::de::Error::custom(format!(
                                "{name}: expected a string, found {other}"
                            )));
                        }
                    }
                }
                Ok(EnvConfig(names))
            }
        }

        deserializer.deserialize_map(Names)
    }
}

impl EnvConfig {
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }
}

impl IntoIterator for EnvConfig {
    type Item = (String, String);
    type IntoIter = std::collections::btree_map::IntoIter<String, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl FromIterator<(String, String)> for EnvConfig {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(pairs: I) -> Self {
        Self(pairs.into_iter().collect())
    }
}

#[derive(Debug, Clone, Copy, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// true: the sandbox reaches public hosts; false: no network at all; see `bxwrp docs backends`
    pub enabled: bool,
}

pub const DEFAULT_MAX_INPUT_BYTES: u64 = u64::MAX;

pub(crate) const DEFAULT_MAX_OUTPUT_BYTES: u64 = 10 * 1024 * 1024;

pub const DEFAULT_COMMAND_NOT_FOUND: &str = "{% if config.tools is defined %}\
{% for name, tool in config.tools | items %}\
{{ name }}{% if tool.description is defined %}: {{ tool.description }}{% endif %}\n\
{% endfor %}{% endif %}\
help: list builtin commands";

#[derive(Debug, Clone, Copy, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    /// Most bytes of input a bashkit run reads in all; bashkit only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input_bytes: Option<u64>,

    /// Most bytes kept of each of a command's stdout and stderr
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<u64>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MountConfig {
    /// The host file or directory to mount; when unset, an empty scratch directory, discarded when bxwrp exits, or with rm nothing
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<PathBuf>,

    /// Where it appears in the sandbox; host when unset; a relative path is from the directory bxwrp runs in
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vfs: Option<PathBuf>,

    /// ro: read-only; rw: read-write, so writes reach the host; rm: vfs and everything under it are removed from the view
    pub mode: MountModeConfig,

    /// As paths.exclude, rooted at the mount; a host directory only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,

    /// As paths.include, rooted at the mount; a host directory only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
pub enum MountModeConfig {
    #[serde(rename = "ro")]
    ReadOnly,

    #[serde(rename = "rw")]
    ReadWrite,

    #[serde(rename = "rm")]
    Remove,
}

impl std::str::FromStr for MountModeConfig {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        use serde::de::IntoDeserializer as _;

        let deserializer: serde::de::value::StrDeserializer<serde::de::value::Error> =
            text.into_deserializer();
        serde::Deserialize::deserialize(deserializer).map_err(|error| error.to_string())
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    /// The program: a name looked up on the host's PATH, or a path holding /
    pub path: ToolPath,

    /// What the tool does; the default command_not_found lists it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Arguments before the command's own
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,

    /// Host directory the program runs in; the directory bxwrp runs in when unset
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,

    /// Variables added to bxwrp's own environment for the program
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<EnvConfig>,
}

fn merge_env(base: Option<EnvConfig>, overlay: Option<EnvConfig>) -> Option<EnvConfig> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(base), Some(overlay)) => {
            let mut merged: BTreeMap<String, String> = base.into_iter().collect();
            merged.extend(overlay);
            Some(merged.into_iter().collect())
        }
    }
}

fn merge_lists<T>(base: Option<Vec<T>>, overlay: Option<Vec<T>>) -> Option<Vec<T>> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(mut base), Some(overlay)) => {
            base.extend(overlay);
            Some(base)
        }
    }
}

fn merge_tools(
    base: Option<BTreeMap<ToolName, ToolConfig>>,
    overlay: Option<BTreeMap<ToolName, ToolConfig>>,
) -> Option<BTreeMap<ToolName, ToolConfig>> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(mut base), Some(overlay)) => {
            base.extend(overlay);
            Some(base)
        }
    }
}

fn merge_paths(base: Option<PathsConfig>, overlay: Option<PathsConfig>) -> Option<PathsConfig> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(base), Some(overlay)) => Some(PathsConfig {
            exclude: merge_lists(base.exclude, overlay.exclude),
            include: merge_lists(base.include, overlay.include),
            mounts: merge_lists(base.mounts, overlay.mounts),
        }),
    }
}

fn merge_limits(base: Option<LimitsConfig>, overlay: Option<LimitsConfig>) -> Option<LimitsConfig> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(base), Some(overlay)) => Some(LimitsConfig {
            max_input_bytes: overlay.max_input_bytes.or(base.max_input_bytes),
            max_output_bytes: overlay.max_output_bytes.or(base.max_output_bytes),
        }),
    }
}

fn merge_mcp(base: Option<McpConfig>, overlay: Option<McpConfig>) -> Option<McpConfig> {
    match (base, overlay) {
        (None, other) | (other, None) => other,
        (Some(base), Some(overlay)) => {
            let instructions = overlay.instructions.or(base.instructions);
            let enabled = overlay.enabled.or(base.enabled);
            let mut tools = base.tools.unwrap_or_default();
            for (name, tool) in overlay.tools.unwrap_or_default() {
                let description = tool
                    .description
                    .or_else(|| tools.get(&name).and_then(|kept| kept.description.clone()));
                tools.insert(
                    name,
                    McpToolConfig {
                        description,
                        ..tool
                    },
                );
            }
            Some(McpConfig {
                instructions,
                enabled,
                tools: Some(tools),
            })
        }
    }
}

impl Config {
    #[must_use]
    fn merge(self, overlay: Self) -> Self {
        Self {
            include: None,
            backend: overlay.backend.or(self.backend),
            cwd: overlay.cwd.or(self.cwd),
            username: overlay.username.or(self.username),
            hostname: overlay.hostname.or(self.hostname),
            command_not_found: overlay.command_not_found.or(self.command_not_found),
            env: merge_env(self.env, overlay.env),
            http: overlay.http.or(self.http),
            limits: merge_limits(self.limits, overlay.limits),
            paths: merge_paths(self.paths, overlay.paths),
            tools: merge_tools(self.tools, overlay.tools),
            mcp: merge_mcp(self.mcp, overlay.mcp),
        }
    }

    fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(serde_saphyr::from_str(text)?)
    }

    fn load(path: &Path) -> anyhow::Result<Self> {
        let mut loading = Vec::new();
        Self::load_inner(path, &mut loading)
    }

    fn load_inner(path: &Path, loading: &mut Vec<PathBuf>) -> anyhow::Result<Self> {
        let canonical = path
            .canonicalize()
            .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
        if loading.contains(&canonical) {
            let cycle: Vec<String> = loading
                .iter()
                .chain(std::iter::once(&canonical))
                .map(|path| path.display().to_string())
                .collect();
            anyhow::bail!("config includes form a cycle: {}", cycle.join(" -> "));
        }
        loading.push(canonical.clone());
        let text = std::fs::read_to_string(&canonical)
            .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
        let mut parsed =
            Self::parse(&text).map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
        let included = parsed.include.take();
        let base_dir = canonical.parent().unwrap_or(Path::new("."));
        let mut config = Self::default();
        for entry in included.into_iter().flatten() {
            let entry = normalize_path(&base_dir.join(entry));
            let layer = Self::load_inner(&entry, loading)
                .with_context(|| format!("{}: include", path.display()))?;
            config = config.merge(layer);
        }
        loading.pop();
        Ok(config.merge(parsed))
    }

    pub fn render(&self) -> anyhow::Result<String> {
        let mut text = serde_saphyr::to_string(self)?;
        text.truncate(text.trim_end_matches('\n').len());
        text.push('\n');
        Ok(text)
    }

    pub fn json_schema() -> anyhow::Result<String> {
        let schema = schemars::schema_for!(Self);
        Ok(serde_json::to_string_pretty(&schema)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Http {
    /// `http.enabled: false`
    Disabled,
    /// `http` left unset
    Unset,
    /// `http.enabled: true`
    Enabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountMode {
    ReadOnly,
    ReadWrite,
}

pub struct Layer {
    pub target: PathBuf,
    pub source: Source,
    pub filter: Option<Arc<PathFilter>>,
}

pub enum Source {
    HostDir { host: PathBuf, mode: MountMode },
    HostFile { host: PathBuf, mode: MountMode },
    Memory { mode: MountMode },
    Remove,
}

/// The sandbox a run asks for, before a backend shapes it.
pub struct Sandbox {
    pub cwd: PathBuf,
    pub username: String,
    pub hostname: String,
    pub env: Vec<(String, String)>,
    pub http: Http,
    pub max_input_bytes: u64,
    pub max_output_bytes: usize,
    pub command_not_found: String,
    pub host_tools: BTreeMap<ToolName, HostExecutable>,
    /// Applied in order, each replacing everything under its target.
    pub layers: Vec<Layer>,
    pub filter: Option<Arc<PathFilter>>,
}

/// Resolves `.` and `..` lexically into an absolute path.
#[must_use]
pub fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut normal = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(name) => normal.push(name),
            Component::ParentDir => {
                normal.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    normal
}

#[derive(Clone)]
pub struct McpTool {
    pub name: McpToolName,
    pub target: HostExecutable,
    pub description: Option<String>,
    pub stdin: Option<StdinSpec>,
    pub params: Vec<ParamSpec>,
    pub remainder: Option<RemainderSpec>,
    pub ok_exit_codes: Vec<i32>,
}

#[derive(Clone)]
pub struct StdinSpec {
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Clone)]
pub struct ParamSpec {
    pub name: String,
    pub description: Option<String>,
    pub hidden: bool,
    pub kind: ParamKind,
}

/// What an arg adds to the argv, by whether its `args` names `{{ value }}`.
#[derive(Clone)]
pub enum ParamKind {
    /// `on` when the caller passes true, `off` otherwise.
    Flag {
        on: Vec<String>,
        off: Vec<String>,
        required: bool,
    },
    /// `args` filled with the caller's value.
    Value {
        args: ValueTemplate,
        value: ValueSpec,
        unset: Unset,
    },
}

/// What a value arg is when the caller leaves it out.
#[derive(Clone)]
pub enum Unset {
    /// Leaving it out fails the call.
    Required,
    /// These elements stand in for it.
    Default(Vec<String>),
}

#[derive(Clone)]
pub struct RemainderSpec {
    pub description: Option<String>,
    pub prefix: Vec<String>,
}

fn mcp_tools(config: Option<&McpConfig>, run: &RunInfo) -> anyhow::Result<Vec<McpTool>> {
    let mut available: BTreeMap<&McpToolName, McpTool> = BTreeMap::new();
    let stated = config.and_then(|mcp| mcp.tools.as_ref());
    for (name, entry) in stated.into_iter().flatten() {
        available.insert(name, resolve_tool(name, entry, run)?);
    }
    let Some(enabled) = config.and_then(|mcp| mcp.enabled.as_ref()) else {
        return Ok(available.into_values().collect());
    };
    enabled
        .iter()
        .map(|name| {
            available
                .remove(name)
                .with_context(|| format!("mcp.enabled: unknown tool `{}`", name.as_ref()))
        })
        .collect()
}

fn resolve_tool(
    name: &McpToolName,
    entry: &McpToolConfig,
    run: &RunInfo,
) -> anyhow::Result<McpTool> {
    let (path, fixed_args) = match entry.path.clone() {
        McpToolPath::Program(path) => (path, Vec::new()),
        McpToolPath::Argv(argv) => {
            let mut argv = argv.into_iter();
            let program = argv
                .next()
                .with_context(|| format!("tool {}: path names no program", name.as_ref()))?;
            (ToolPath::from(program), argv.collect())
        }
    };
    let executable = host_executable(
        &ToolName::try_from(String::from(name.clone())).map_err(anyhow::Error::msg)?,
        ToolConfig {
            path,
            description: None,
            args: Some(fixed_args),
            cwd: entry.cwd.clone(),
            env: entry.env.clone(),
        },
        run,
    )?;
    let mut params = Vec::new();
    for (param_name, param) in entry.arg.iter().flatten() {
        let param_name = param_name.as_ref();
        anyhow::ensure!(
            param_name != "stdin" && param_name != "args",
            "tool {}: arg {param_name} shadows the {param_name} input",
            name.as_ref(),
        );
        let context = || format!("tool {}: arg {param_name}", name.as_ref());
        let default = match &param.default {
            None => None,
            Some(elements) => {
                match ArgsTemplate::new(elements.clone(), run).with_context(context)? {
                    ArgsTemplate::Fixed(argv) => Some(argv),
                    ArgsTemplate::Value(_) => anyhow::bail!(
                        "tool {}: arg {param_name}: default holds {{{{ value }}}} \
                         but no value exists when unset",
                        name.as_ref(),
                    ),
                }
            }
        };
        let kind = match ArgsTemplate::new(param.args.clone(), run).with_context(context)? {
            ArgsTemplate::Fixed(on) => match (param.r#type, &param.r#enum) {
                (None, None) => ParamKind::Flag {
                    on,
                    off: default.unwrap_or_default(),
                    required: param.required,
                },
                _ => anyhow::bail!(
                    "tool {}: arg {param_name}: type and enum describe {{{{ value }}}}, \
                     which args does not hold",
                    name.as_ref(),
                ),
            },
            ArgsTemplate::Value(args) => ParamKind::Value {
                args,
                value: ValueSpec::new(param.r#type, param.r#enum.clone()).with_context(context)?,
                unset: match (param.required, default) {
                    (true, None) => Unset::Required,
                    (false, default) => Unset::Default(default.unwrap_or_default()),
                    (true, Some(_)) => anyhow::bail!(
                        "tool {}: arg {param_name}: required, so default is never used",
                        name.as_ref(),
                    ),
                },
            },
        };
        params.push(ParamSpec {
            name: param_name.to_string(),
            description: param.description.clone(),
            hidden: param.hidden,
            kind,
        });
    }
    Ok(McpTool {
        name: name.clone(),
        target: executable,
        description: entry.description.clone(),
        stdin: entry.stdin.as_ref().map(|stdin| StdinSpec {
            description: stdin.description.clone(),
            required: stdin.required,
        }),
        params,
        remainder: entry.args.as_ref().map(|remainder| RemainderSpec {
            description: remainder.description.clone(),
            prefix: remainder.prefix.clone().unwrap_or_default(),
        }),
        ok_exit_codes: entry.ok_exit_codes.clone().unwrap_or_else(|| vec![0]),
    })
}

fn host_executable(
    name: &ToolName,
    entry: ToolConfig,
    run: &RunInfo,
) -> anyhow::Result<HostExecutable> {
    let ToolConfig {
        path,
        description: _,
        args,
        cwd,
        env,
    } = entry;
    let context = || format!("tool {}: path", name.as_ref());
    let path = ToolPath::from(run.render(&String::from(path)).with_context(context)?);
    let executable = match path {
        ToolPath::Program(program) => PathBuf::from(program),
        ToolPath::Path(path) => path,
    };
    let args = args
        .unwrap_or_default()
        .iter()
        .map(|arg| run.render(arg).with_context(context))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let cwd = match cwd {
        None => None,
        Some(cwd) => {
            let resolved = cwd
                .canonicalize()
                .with_context(|| format!("tool {}: cwd {}", name.as_ref(), cwd.display()))?;
            let meta = std::fs::metadata(&resolved)
                .with_context(|| format!("tool {}: cwd {}", name.as_ref(), resolved.display()))?;
            anyhow::ensure!(
                meta.is_dir(),
                "tool {}: cwd {} is not a directory",
                name.as_ref(),
                resolved.display()
            );
            Some(resolved)
        }
    };
    Ok(HostExecutable {
        path: executable,
        args,
        cwd,
        env: env
            .map(EnvConfig::into_iter)
            .into_iter()
            .flatten()
            .collect(),
        clear_env: false,
    })
}

fn host_tools(
    config: Option<&BTreeMap<ToolName, ToolConfig>>,
    run: &RunInfo,
) -> anyhow::Result<BTreeMap<ToolName, HostExecutable>> {
    let mut host_tools: BTreeMap<ToolName, HostExecutable> = BTreeMap::new();
    for (name, entry) in config.into_iter().flatten() {
        let executable = host_executable(name, entry.clone(), run)?;
        host_tools.insert(name.clone(), executable);
    }
    Ok(host_tools)
}

fn mount_layers(
    paths: Option<&PathsConfig>,
    vfs_path: impl Fn(&Path) -> PathBuf + Copy,
) -> anyhow::Result<Vec<Layer>> {
    let host_layer = |host: &PathBuf,
                      vfs: Option<&PathBuf>,
                      mode: MountMode,
                      filter: Option<Arc<PathFilter>>|
     -> anyhow::Result<Layer> {
        let unapplied = || {
            format!(
                "mount of {} at {}",
                host.display(),
                vfs.unwrap_or(host).display()
            )
        };
        let canonical = host
            .canonicalize()
            .with_context(|| format!("{} was not applied: unresolvable", unapplied()))?;
        let meta = std::fs::metadata(&canonical)
            .with_context(|| format!("{} was not applied: unreadable", unapplied()))?;
        let target = vfs_path(vfs.unwrap_or(host));
        let source = if meta.is_dir() {
            Source::HostDir {
                host: canonical,
                mode,
            }
        } else {
            anyhow::ensure!(
                filter.is_none(),
                "{}: include/exclude apply to a directory mount, not a file",
                unapplied()
            );
            Source::HostFile {
                host: canonical,
                mode,
            }
        };
        Ok(Layer {
            target,
            source,
            filter,
        })
    };

    let mut layers: Vec<Layer> = Vec::new();
    for entry in paths
        .and_then(|paths| paths.mounts.as_ref())
        .into_iter()
        .flatten()
    {
        let filter = PathFilter::new(
            entry.exclude.as_deref().unwrap_or_default(),
            entry.include.as_deref().unwrap_or_default(),
        )
        .context("a mounts entry holds an unparsable include/exclude pattern")?
        .map(Arc::new);
        let memory_layer = |vfs: &PathBuf, mode: MountMode| -> anyhow::Result<Layer> {
            anyhow::ensure!(
                filter.is_none(),
                "include/exclude apply to a host mount, not the memory mount at {}",
                vfs.display()
            );
            Ok(Layer {
                target: vfs_path(vfs),
                source: Source::Memory { mode },
                filter: None,
            })
        };
        let layer = match (&entry.host, entry.vfs.as_ref(), entry.mode) {
            (Some(host), _, MountModeConfig::Remove) => {
                anyhow::bail!("mode rm names a vfs path, not host {}", host.display());
            }
            (Some(host), vfs, MountModeConfig::ReadOnly) => {
                host_layer(host, vfs, MountMode::ReadOnly, filter.clone())?
            }
            (Some(host), vfs, MountModeConfig::ReadWrite) => {
                host_layer(host, vfs, MountMode::ReadWrite, filter.clone())?
            }
            (None, None, _) => {
                anyhow::bail!("a mounts entry names neither host nor vfs");
            }
            (None, Some(vfs), MountModeConfig::ReadOnly) => memory_layer(vfs, MountMode::ReadOnly)?,
            (None, Some(vfs), MountModeConfig::ReadWrite) => {
                memory_layer(vfs, MountMode::ReadWrite)?
            }
            (None, Some(vfs), MountModeConfig::Remove) => {
                anyhow::ensure!(
                    filter.is_none(),
                    "include/exclude apply to a host mount, not the removal of {}",
                    vfs.display()
                );
                Layer {
                    target: vfs_path(vfs),
                    source: Source::Remove,
                    filter: None,
                }
            }
        };
        layers.push(layer);
    }
    Ok(layers)
}

pub struct Settings {
    backend: crate::backend::Kind,
    instructions: Option<String>,
    mcp_tools: Vec<McpTool>,
    sandbox: Sandbox,
}

/// What the MCP server serves: every tool here is enabled.
pub struct McpSettings {
    pub instructions: Option<String>,
    pub tools: Vec<McpTool>,
    pub max_output_bytes: usize,
}

impl Settings {
    fn resolve(config: Config, host_cwd: &Path) -> anyhow::Result<Self> {
        let config_value = minijinja::Value::from(minijinja::value::Serde(&config));
        let command_not_found = crate::template::render_message(
            config
                .command_not_found
                .as_deref()
                .unwrap_or(DEFAULT_COMMAND_NOT_FOUND),
            &config_value,
        )
        .context("command_not_found")?;
        let vfs_path = |path: &Path| normalize_path(&host_cwd.join(path));
        let cwd = vfs_path(config.cwd.as_deref().unwrap_or(Path::new(".")));
        let paths = config.paths.as_ref();
        let layers = mount_layers(paths, vfs_path)?;

        let filter = PathFilter::new(
            paths
                .and_then(|paths| paths.exclude.as_deref())
                .unwrap_or_default(),
            paths
                .and_then(|paths| paths.include.as_deref())
                .unwrap_or_default(),
        )
        .context("an include/exclude pattern is unparsable")?
        .map(Arc::new);

        let run = RunInfo::current(host_cwd)?;
        let host_tools = host_tools(config.tools.as_ref(), &run)?;
        let mcp_tools = mcp_tools(config.mcp.as_ref(), &run)?;

        let http = match config.http {
            Some(HttpConfig { enabled: false }) => Http::Disabled,
            Some(HttpConfig { enabled: true }) => Http::Enabled,
            None => Http::Unset,
        };
        let max_output_bytes = config
            .limits
            .and_then(|limits| limits.max_output_bytes)
            .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);

        Ok(Self {
            backend: config.backend.unwrap_or_default(),
            instructions: config.mcp.and_then(|mcp| mcp.instructions),
            mcp_tools,
            sandbox: Sandbox {
                cwd,
                username: config.username.unwrap_or_else(|| SANDBOX_USERNAME.into()),
                hostname: config.hostname.unwrap_or_else(|| SANDBOX_HOSTNAME.into()),
                env: config.env.unwrap_or_default().into_iter().collect(),
                http,
                max_input_bytes: config
                    .limits
                    .and_then(|limits| limits.max_input_bytes)
                    .unwrap_or(DEFAULT_MAX_INPUT_BYTES),
                max_output_bytes: usize::try_from(max_output_bytes).unwrap_or(usize::MAX),
                command_not_found,
                host_tools,
                layers,
                filter,
            },
        })
    }

    pub(crate) const fn backend(&self) -> crate::backend::Kind {
        self.backend
    }

    #[must_use]
    pub const fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }

    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.sandbox.cwd
    }

    #[must_use]
    pub const fn max_output_bytes(&self) -> usize {
        self.sandbox.max_output_bytes
    }

    pub fn host_tool_names(&self) -> impl Iterator<Item = &str> {
        self.sandbox
            .host_tools
            .keys()
            .map(std::convert::AsRef::as_ref)
    }

    #[must_use]
    pub fn into_mcp(self) -> McpSettings {
        McpSettings {
            instructions: self.instructions,
            tools: self.mcp_tools,
            max_output_bytes: self.sandbox.max_output_bytes,
        }
    }
}
