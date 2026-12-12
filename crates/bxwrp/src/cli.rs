use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;

use clap::ValueEnum as _;
use clap::builder::{OsStringValueParser, TypedValueParser};

use crate::APP_NAME;
use crate::config::{
    CONFIG_ENV, Config, DEFAULT_MAX_OUTPUT_BYTES, McpConfig, McpToolConfig, McpToolPath,
    MountConfig, MountModeConfig, PathsConfig, SANDBOX_HOSTNAME, SANDBOX_USERNAME, ToolConfig,
    ToolName, ToolPath,
};
use crate::docs::{Help, Topic};
use crate::mcp::McpToolName;

pub(crate) const EXEC: &str = "exec";
pub(crate) const MCP: &str = "mcp";
pub(crate) const BASHKIT: &str = "bashkit";
pub(crate) const CONFIG: &str = "config";
pub(crate) const DOCS: &str = "docs";

/// Names the bashkit session file when no --bashkit-session is given.
pub const BASHKIT_SESSION_ENV: &str = "BXWRP_BASHKIT_SESSION";

fn about() -> String {
    format!(
        "Run commands in a sandbox whose file system is layers of host paths: from the command line, as a drop-in sh or bash, or as an MCP server of host tools. Everything needed to use {APP_NAME} is reachable from here: `{APP_NAME} COMMAND --help` for each command, and `{APP_NAME} {DOCS}` for the concepts."
    )
}

fn after_help() -> String {
    let commands = [EXEC, MCP, BASHKIT, CONFIG, DOCS]
        .map(|command| format!("  {}\n", Help(command)))
        .concat();
    let topics = Topic::listing();
    let (config, shell) = (Topic::Config, Topic::Shell);
    format!(
        "\
EACH COMMAND IN FULL:
  `{APP_NAME} COMMAND --help` is that command's whole contract: its options and the config
  keys they set, what it reads and writes, its stdout and stderr, and its exit status.
{commands}
REFERENCE:
  `{APP_NAME} {DOCS}` lists the reference topics, and `{APP_NAME} {DOCS} TOPIC` prints one. They
  hold the concepts no single command owns:
{topics}
CONFIG:
  Every run reads config files, and its flags are merged over them; a flag names the key
  it sets as [config: KEY]. See `{config}`.

AS A SHELL:
  Run under the name sh or bash, or a name ending in -sh or -bash, {APP_NAME} is a shell that
  runs in the sandbox. See `{shell}`.

EXIT STATUS:
  0  Done
  1  Any error
  2  A usage error
  `{APP_NAME} {EXEC}` exits with the command's own status instead."
    )
}

/// What every command that builds a sandbox reads, before `stdin`, what it reads on stdin.
fn sandbox_reads(stdin: &str) -> String {
    let (config, mounts, tools) = (Topic::Config, Topic::Mounts, Topic::Tools);
    format!(
        "\
READS:
  The config files, with the flags merged over them; see `{config}`.
  The host paths the mounts name, as the sandbox's commands use them; see `{mounts}`.
{stdin}

WRITES:
  Only what the sandbox's commands write: under rw mounts, and by host tools, which run
  outside the sandbox; see `{tools}`."
    )
}

fn exec_help() -> String {
    let reads = sandbox_reads(
        "  With ARG, stdin, read whole before the command starts, as the command's stdin; a
  terminal or a socket is no stdin. Without ARG, the script on stdin.",
    );
    let shell = Topic::Shell;
    format!(
        "\
RUNS:
  With ARG, the command ARG with the ARGs after it as its arguments, run in the sandbox as
  \"$0\" \"$@\": no shell reads them, so they need no quoting for one.
  Without ARG, the script piped on stdin, run by sh; stdin must not be a terminal.
  Run as sh or bash, {APP_NAME} runs this way; see `{shell}`.

{reads}

STDOUT:
  The command's stdout, cut at limits.max_output_bytes [default: {DEFAULT_MAX_OUTPUT_BYTES}].

STDERR:
  The command's stderr, cut the same, then `{APP_NAME}: stdout truncated to N bytes` when a
  stream was cut. {APP_NAME}'s own warnings, and `Error: ...` on failure.

EXIT STATUS:
  The command's own exit status, 0 included
  1  {APP_NAME} failed, before or while running it; a command can exit 1 too
  2  A usage error"
    )
}

fn mcp_help() -> String {
    let reads = sandbox_reads("  stdin: the client's MCP messages.");
    let mcp = Topic::Mcp;
    format!(
        "\
SERVES:
  The Model Context Protocol over stdio, with one tool per entry of mcp.tools and one per
  --tool; with mcp.enabled or --mcp-enabled, only those. Each tool runs a host program
  on the host, outside the sandbox, with the argv its inputs build; see `{mcp}`.
  mcp.instructions are the server's instructions.

{reads}

STDOUT:
  MCP messages, and nothing else. A call's result is the program's stdout and stderr, each
  cut at limits.max_output_bytes [default: {DEFAULT_MAX_OUTPUT_BYTES}], and its exit code when it is not
  0; an exit code outside ok_exit_codes makes the result an error.

STDERR:
  {APP_NAME}'s own warnings, and `Error: ...` on failure.

EXIT STATUS:
  0  The client closed the connection
  1  Any error, a config that names an unknown tool included
  2  A usage error"
    )
}

fn bashkit_help() -> String {
    let tools = ["bash", "read", "write", "edit"]
        .map(|tool| format!("  {}\n", Help(&format!("{BASHKIT} {tool}"))))
        .concat();
    let backends = Topic::Backends;
    format!(
        "\
The four tools an agent uses a shell and its files by, each run against the sandbox the
config and flags give, with whichever backend that names; see `{backends}`. A path is
inside the sandbox, and a relative one is from --cwd.
{tools}
EXIT STATUS:
  0  Done; for bash, the script's own exit status instead
  1  Any error
  2  A usage error"
    )
}

fn bashkit_bash_help() -> String {
    let exec = Help(EXEC);
    format!(
        "\
RUNS:
  The script piped on stdin, run by bash in the sandbox, as `{exec}` runs a script
  with no ARG. --description is not read; it records the script's purpose in the
  command line.

STDOUT, STDERR AND EXIT STATUS:
  As `{exec}` gives them."
    )
}

fn bashkit_read_help() -> String {
    "\
STDOUT:
  The file's text, bytes that are not UTF-8 replaced; with --offset or --limit, only those
  lines, each ending in a newline.

STDERR:
  `Error: ...` on failure: no such file, a directory, or a path outside every mount.

EXIT STATUS:
  0  Printed
  1  Any error
  2  A usage error"
        .to_owned()
}

fn bashkit_write_help() -> String {
    "\
READS:
  stdin, the file's new text, whole; it must be UTF-8 and must not be a terminal.

WRITES:
  FILE_PATH, created or replaced, and the directories above it as needed; it must be under
  an rw mount.

STDOUT:
  Nothing.

EXIT STATUS:
  0  Written
  1  Any error
  2  A usage error"
        .to_owned()
}

fn bashkit_edit_help() -> String {
    "\
WRITES:
  FILE_PATH, with --old replaced by --new; it must be under an rw mount.

STDOUT:
  Nothing.

STDERR:
  `Error: ...` on failure: --old the same as --new, --old not in the file, or found more
  than once without --replace-all.

EXIT STATUS:
  0  Edited
  1  Any error, the file unchanged
  2  A usage error"
        .to_owned()
}

fn config_help() -> String {
    let actions = ["export", "schema", "validate"]
        .map(|action| format!("  {}\n", Help(&format!("{CONFIG} {action}"))))
        .concat();
    let (config, example) = (Topic::Config, Topic::Example);
    format!(
        "\
Every config key, where config files are read from and how they merge, are in
`{config}`; a config that uses every key is in `{example}`.
{actions}
EXIT STATUS:
  0  Done
  1  Any error
  2  A usage error"
    )
}

fn config_export_help() -> String {
    format!(
        "\
READS:
  The config files, with the flags merged over them, as a run would; nothing they name
  is checked. See `{}`.

STDOUT:
  The merged config as YAML, its includes merged in; a config file of its own.",
        Topic::Config
    )
}

fn config_schema_help() -> String {
    format!(
        "\
READS:
  Nothing.

STDOUT:
  The JSON Schema every config file is held to, with each key's description. The same
  keys, as a listing, are in `{}`.",
        Topic::Config
    )
}

fn config_validate_help() -> String {
    format!(
        "\
READS:
  The config files, with the flags merged over them, resolved as a run would: every
  include, mount, host tool cwd and template is checked. See `{}`.

STDOUT:
  `PATH: ok` for each config file read.

EXIT STATUS:
  0  Valid
  1  Not valid, or no config file was read
  2  A usage error",
        Topic::Config
    )
}

fn docs_help() -> String {
    let topics = Topic::listing();
    format!(
        "\
TOPICS:
{topics}
READS:
  Nothing but the user's configuration directory, to print its path.

STDOUT:
  Without TOPIC, the topics above. With TOPIC, its text. Each topic names the exact
  `{APP_NAME} {DOCS} TOPIC` or `{APP_NAME} COMMAND --help` that explains what it uses.

EXIT STATUS:
  0  Printed
  2  A usage error, an unknown TOPIC included"
    )
}

#[derive(clap::Parser)]
#[command(
    name = APP_NAME,
    version = crate::APP_VERSION,
    about = about(),
    after_help = after_help(),
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub mode: Mode,

    #[command(flatten)]
    pub options: Options,
}

#[derive(clap::Subcommand)]
pub enum Mode {
    /// Run a command, or the script on stdin, in the sandbox
    #[command(name = EXEC, after_help = exec_help())]
    Exec {
        #[arg(
            value_name = "ARG",
            trailing_var_arg = true,
            allow_hyphen_values = true,
            help = "The command, then its arguments, as given; none: run the script on stdin"
        )]
        args: Vec<String>,
    },
    /// Serve the configured host tools as an MCP server on stdio
    #[command(name = MCP, after_help = mcp_help())]
    Mcp,
    /// Run bash, read, write or edit against the sandbox, one call at a time
    #[command(name = BASHKIT, after_help = bashkit_help())]
    Bashkit {
        #[command(subcommand)]
        tool: BashkitTool,
    },
    /// Print, check or describe the config
    #[command(name = CONFIG, after_help = config_help())]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// List the reference topics, or print one: the concepts no single command's --help owns
    #[command(name = DOCS, after_help = docs_help())]
    Docs {
        #[arg(
            value_enum,
            value_name = "TOPIC",
            help = "Topic to print; none: list the topics"
        )]
        topic: Option<Topic>,
    },
}

#[derive(clap::Subcommand)]
pub enum BashkitTool {
    /// Run the bash script on stdin in the sandbox
    #[command(after_help = bashkit_bash_help())]
    Bash {
        #[arg(long, value_name = "TEXT", help = "What the script does; not read")]
        description: Option<String>,
    },
    /// Print a text file of the sandbox
    #[command(after_help = bashkit_read_help())]
    Read {
        #[arg(
            long,
            value_name = "N",
            default_value = "1",
            help = "First line to print, from 1"
        )]
        offset: std::num::NonZeroU64,

        #[arg(
            long,
            value_name = "N",
            help = "Most lines to print [default: every line]"
        )]
        limit: Option<u64>,

        #[arg(help = "Path of the file in the sandbox")]
        file_path: String,
    },
    /// Write stdin to a text file of the sandbox
    #[command(after_help = bashkit_write_help())]
    Write {
        #[arg(help = "Path of the file in the sandbox")]
        file_path: String,
    },
    /// Replace exact text in a file of the sandbox
    #[command(after_help = bashkit_edit_help())]
    Edit {
        #[arg(
            long,
            value_name = "TEXT",
            allow_hyphen_values = true,
            help = "Exact text to replace; it must occur once, unless --replace-all"
        )]
        old: String,

        #[arg(
            long,
            value_name = "TEXT",
            allow_hyphen_values = true,
            help = "Text to put in its place"
        )]
        new: String,

        #[arg(long, help = "Replace every occurrence of --old")]
        replace_all: bool,

        #[arg(help = "Path of the file in the sandbox")]
        file_path: String,
    },
}

#[derive(clap::Subcommand)]
pub enum ConfigAction {
    /// Print the config this run would use, its files and flags merged, as YAML
    #[command(after_help = config_export_help())]
    Export,
    /// Print the JSON Schema of a config file
    #[command(after_help = config_schema_help())]
    Schema,
    /// Check this run's config files and flags as a run would resolve them
    #[command(after_help = config_validate_help())]
    Validate,
}

#[derive(clap::Args)]
pub struct Options {
    #[arg(
        long,
        global = true,
        help_heading = "Config",
        value_parser = OsStringValueParser::new().map(PathBuf::from),
        value_name = "PATH",
        help = format!("Config file to read instead of the ones found; repeat for more, each merged over the ones before; an empty PATH reads none; without it, {CONFIG_ENV} or the files found are read; see `{}`", Topic::Config)
    )]
    pub config: Vec<PathBuf>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        env = BASHKIT_SESSION_ENV,
        value_parser = OsStringValueParser::new().map(PathBuf::from),
        value_name = "PATH",
        help = "File the bashkit shell's state is restored from before a run and saved to after it, so its variables and the like carry over; runs sharing it take turns; bashkit only"
    )]
    pub bashkit_session: Option<PathBuf>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_enum,
        value_name = "BACKEND",
        help = format!("Backend that runs the sandbox [default: {}] [config: backend]; see `{}`", crate::backend::Kind::default().to_possible_value().map(|value| value.get_name().to_owned()).unwrap_or_default(), Topic::Backends)
    )]
    pub backend: Option<crate::backend::Kind>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "PATTERN",
        help = format!("Hide what PATTERN matches from the whole sandbox, in gitignore syntax rooted at /; repeat for more [config: paths.exclude, added to]; see `{}`", Topic::Mounts)
    )]
    pub exclude: Vec<String>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "PATTERN",
        help = format!("Show only the files PATTERN matches, in gitignore syntax rooted at /; directories stay; repeat for more [config: paths.include, added to]; see `{}`", Topic::Mounts)
    )]
    pub include: Vec<String>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "VFS_PATH",
        help = "Working directory inside the sandbox; a relative path is from the directory bxwrp runs in [default: the directory bxwrp runs in] [config: cwd]"
    )]
    pub cwd: Option<PathBuf>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "NAME",
        help = format!("User name inside the sandbox; bashkit only [default: {SANDBOX_USERNAME}] [config: username]")
    )]
    pub username: Option<String>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "NAME",
        help = format!("Host name inside the sandbox; bashkit and bwrap only [default: {SANDBOX_HOSTNAME}] [config: hostname]")
    )]
    pub hostname: Option<String>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "NAME=VALUE",
        help = "Set NAME to VALUE inside the sandbox; repeat for more [config: env, merged over]"
    )]
    pub env: Vec<EnvAssignment>,

    #[arg(
        short = 'm',
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "[HOST_PATH][:VFS_PATH[:rm|ro|rw]]",
        help = format!("Layer HOST_PATH over the sandbox at VFS_PATH [default: HOST_PATH], or with no HOST_PATH an empty scratch directory, read-write [default], read-only, or with rm remove VFS_PATH; \\: and \\\\ escape : and \\; repeat for more, each over the ones before [config: paths.mounts, added to]; see `{}`", Topic::Mounts)
    )]
    pub mount: Vec<MountSpec>,

    #[arg(
        long,
        global = true,
        help_heading = "Sandbox",
        value_name = "NAME[=PATH]",
        help = format!("Make the host program PATH [default: NAME] the command NAME inside the sandbox, and an MCP tool NAME that runs it with no arguments; PATH without / is looked up on the host's PATH; repeat for more [config: tools and mcp.tools, added to]; see `{}`", Topic::Tools)
    )]
    pub tool: Vec<ToolSpec>,

    #[arg(
        long,
        global = true,
        help_heading = "MCP",
        value_name = "NAME,...",
        value_delimiter = ',',
        value_parser = clap::builder::TypedValueParser::try_map(
            clap::builder::StringValueParser::new(),
            McpToolName::try_from,
        ),
        help = format!("The only MCP tools to serve [default: every tool] [config: mcp.enabled, replaced]; see `{}`", Topic::Mcp)
    )]
    pub mcp_enabled: Option<Vec<McpToolName>>,
}

impl Cli {
    #[must_use]
    pub fn read() -> Self {
        <Self as clap::Parser>::parse()
    }
}

impl Options {
    pub fn into_config(self) -> anyhow::Result<Config> {
        let mounts: Vec<MountConfig> = self.mount.into_iter().map(MountSpec::into_config).collect();

        let mut host_tools = BTreeMap::new();
        let mut mcp_tools = BTreeMap::new();
        for spec in self.tool {
            if host_tools.contains_key(&spec.name) {
                anyhow::bail!("tool {} is named twice", spec.name.as_ref());
            }
            mcp_tools.insert(
                McpToolName::try_from(String::from(spec.name.clone()))
                    .map_err(|error| anyhow::anyhow!("--tool: {error}"))?,
                McpToolConfig {
                    path: McpToolPath::Program(spec.host.clone()),
                    cwd: None,
                    env: None,
                    description: None,
                    stdin: None,
                    arg: None,
                    args: None,
                    ok_exit_codes: None,
                },
            );
            host_tools.insert(spec.name, stated(spec.host));
        }

        Ok(Config {
            include: None,
            backend: self.backend,
            cwd: self.cwd,
            command_not_found: None,
            username: self.username,
            hostname: self.hostname,
            env: (!self.env.is_empty()).then(|| {
                self.env
                    .into_iter()
                    .map(|assignment| (assignment.key, assignment.value))
                    .collect()
            }),
            http: None,
            limits: None,
            paths: (!self.exclude.is_empty() || !self.include.is_empty() || !mounts.is_empty())
                .then(|| PathsConfig {
                    exclude: (!self.exclude.is_empty()).then_some(self.exclude),
                    include: (!self.include.is_empty()).then_some(self.include),
                    mounts: (!mounts.is_empty()).then_some(mounts),
                }),
            tools: (!host_tools.is_empty()).then_some(host_tools),
            mcp: (!mcp_tools.is_empty() || self.mcp_enabled.is_some()).then_some(McpConfig {
                instructions: None,
                enabled: self.mcp_enabled,
                tools: (!mcp_tools.is_empty()).then_some(mcp_tools),
            }),
        })
    }
}

const fn stated(path: ToolPath) -> ToolConfig {
    ToolConfig {
        path,
        description: None,
        args: None,
        cwd: None,
        env: None,
    }
}

#[derive(Clone)]
pub struct EnvAssignment {
    pub key: String,
    pub value: String,
}

impl FromStr for EnvAssignment {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once('=') {
            Some((key, value)) if !key.is_empty() => Ok(Self {
                key: key.to_string(),
                value: value.to_string(),
            }),
            _ => Err(format!("{text}: expected <name>=<value>")),
        }
    }
}

#[derive(Clone)]
pub struct MountSpec {
    pub host: Option<PathBuf>,
    pub vfs: Option<PathBuf>,
    pub mode: MountModeConfig,
}

impl FromStr for MountSpec {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let [host, vfs, mode] = mount_fields(text)?;
        if host.is_empty() && vfs.is_empty() {
            return Err(format!("{text}: expected a host or vfs path"));
        }
        Ok(Self {
            host: (!host.is_empty()).then(|| PathBuf::from(host)),
            vfs: (!vfs.is_empty()).then(|| PathBuf::from(vfs)),
            mode: if mode.is_empty() {
                MountModeConfig::ReadWrite
            } else {
                mode.parse()?
            },
        })
    }
}

impl MountSpec {
    fn into_config(self) -> MountConfig {
        match self.mode {
            MountModeConfig::Remove => MountConfig {
                host: None,
                vfs: self.vfs.or(self.host),
                mode: MountModeConfig::Remove,
                exclude: None,
                include: None,
            },
            mode => MountConfig {
                host: self.host,
                vfs: self.vfs,
                mode,
                exclude: None,
                include: None,
            },
        }
    }
}

fn mount_fields(value: &str) -> Result<[String; 3], String> {
    let mut fields: [String; 3] = Default::default();
    let mut field = 0;
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        match character {
            ':' if field == fields.len() - 1 => {
                return Err(format!(
                    "{value}: expected [<host-path>][:<vfs-path>[:rm|ro|rw]]"
                ));
            }
            ':' => field += 1,
            '\\' => match chars.next() {
                Some(escaped @ (':' | '\\')) => fields[field].push(escaped),
                Some(escaped) => {
                    return Err(format!(
                        "{value}: unsupported escape \\{escaped}; expected \\: or \\\\"
                    ));
                }
                None => return Err(format!("{value}: trailing escape")),
            },
            character => fields[field].push(character),
        }
    }
    Ok(fields)
}

#[derive(Clone)]
pub struct ToolSpec {
    pub name: ToolName,
    pub host: ToolPath,
}

impl FromStr for ToolSpec {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (name, host) = match text.split_once('=') {
            Some((name, host)) if !host.is_empty() => (name, host),
            Some(_) => return Err(format!("{text}: expected <name>[=<path>]")),
            None => (text, text),
        };
        Ok(Self {
            name: ToolName::try_from(name.to_string())?,
            host: ToolPath::from(host.to_string()),
        })
    }
}
