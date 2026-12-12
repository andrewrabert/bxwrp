//! The reference topics of `bxwrp docs`: the concepts no single command's --help owns.
//!
//! Every name, default, path and key a topic prints is read from the code that implements
//! it, and every pointer to another topic or command is a [`Topic`] or a [`Help`], so a
//! topic cannot name what does not exist.

use std::fmt::Write as _;

use clap::ValueEnum as _;
use serde_json::Value;

use crate::APP_NAME;
use crate::backend::Kind;
use crate::cli::{BASHKIT, BASHKIT_SESSION_ENV, CONFIG, DOCS, EXEC, MCP};
use crate::config::{
    CONFIG_ENV, Config, DEFAULT_COMMAND_NOT_FOUND, DEFAULT_MAX_OUTPUT_BYTES,
    GLOBAL_CONFIG_FILE_NAME, LOCAL_CONFIG_FILE_NAME, SANDBOX_HOSTNAME, SANDBOX_USERNAME,
    global_config_dir,
};
use crate::template::RunInfo;

/// A command, which reads as the command that prints its contract, such as
/// `bxwrp exec --help`.
pub struct Help<'a>(pub &'a str);

impl std::fmt::Display for Help<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{APP_NAME} {} --help", self.0)
    }
}

/// A reference topic; its doc comment is its line in the listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Topic {
    /// Where config files are read from, how they merge, and every key
    Config,
    /// A config that uses every key
    Example,
    /// The sandbox's file system: mount layers, their modes, --mount and filters
    Mounts,
    /// The backends, what each runs, and which settings each reads
    Backends,
    /// Host programs run as commands of the sandbox, and the command-not-found message
    Tools,
    /// The MCP server's tools: their inputs, argv, templates and results
    Mcp,
    /// bxwrp as a drop-in sh or bash
    Shell,
    /// Every environment variable bxwrp reads, and those the sandbox has
    Environment,
}

/// A topic reads as the command that prints it, such as `bxwrp docs mounts`.
impl std::fmt::Display for Topic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self
            .to_possible_value()
            .map(|value| value.get_name().to_owned())
            .unwrap_or_default();
        write!(f, "{APP_NAME} {DOCS} {name}")
    }
}

impl Topic {
    /// Every topic, one per line: the command that prints it, and what it holds.
    #[must_use]
    pub fn listing() -> String {
        let mut out = String::new();
        for topic in Self::value_variants() {
            let about = topic
                .to_possible_value()
                .and_then(|value| value.get_help().map(ToString::to_string))
                .unwrap_or_default();
            let _ = writeln!(out, "  {:<24}  {about}", topic.to_string());
        }
        out
    }

    /// The topic's text.
    pub fn text(self) -> anyhow::Result<String> {
        match self {
            Self::Config => config(),
            Self::Example => Ok(include_str!("../../../config.example.yaml").to_owned()),
            Self::Mounts => mounts(),
            Self::Backends => Ok(backends()),
            Self::Tools => tools(),
            Self::Mcp => mcp(),
            Self::Shell => Ok(shell()),
            Self::Environment => Ok(environment()),
        }
    }
}

/// The keys of the config's mapping `name` names in its JSON Schema, every key below them
/// included, each under `prefix`: its path, its type, and its description.
fn keys(name: Option<&str>, prefix: &str) -> anyhow::Result<String> {
    /// A schema's type as the listing prints it, and the mapping under it whose keys the
    /// listing goes on to, with the path from the schema's key to that mapping.
    fn shape<'a>(defs: &'a Value, schema: &'a Value) -> (String, Option<(String, &'a Value)>) {
        if let Some(reference) = schema["$ref"].as_str() {
            let name = reference.rsplit('/').next().unwrap_or_default();
            return shape(defs, &defs[name]);
        }
        if let Some(variants) = schema["anyOf"].as_array() {
            let mut shapes: Vec<_> = variants
                .iter()
                .filter(|variant| variant["type"] != "null")
                .map(|variant| shape(defs, variant))
                .collect();
            if shapes.len() == 1 {
                return shapes.remove(0);
            }
            let names: Vec<String> = shapes.into_iter().map(|(name, _)| name).collect();
            return (names.join(" or "), None);
        }
        if let Some(variants) = schema["oneOf"].as_array() {
            let names: Vec<String> = variants
                .iter()
                .map(|variant| variant["const"].as_str().unwrap_or_default().to_owned())
                .collect();
            return (names.join("|"), None);
        }
        if let Some(values) = schema["enum"].as_array() {
            let names: Vec<String> = values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                })
                .collect();
            return (names.join("|"), None);
        }
        let kind = match &schema["type"] {
            Value::String(kind) => kind.as_str(),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .find(|kind| *kind != "null")
                .unwrap_or("any"),
            _ => "any",
        };
        match kind {
            "array" => {
                let (item, nested) = shape(defs, &schema["items"]);
                (
                    format!("[{item}]"),
                    nested.map(|(path, nested)| (format!("[]{path}"), nested)),
                )
            }
            "object" if schema["properties"].is_object() => {
                (String::from("mapping"), Some((String::new(), schema)))
            }
            "object" => {
                let value = schema["patternProperties"]
                    .as_object()
                    .and_then(|patterns| patterns.values().next())
                    .unwrap_or(&schema["additionalProperties"]);
                let (value, nested) = shape(defs, value);
                (
                    format!("{{NAME: {value}}}"),
                    nested.map(|(path, nested)| (format!(".NAME{path}"), nested)),
                )
            }
            kind => (kind.to_owned(), None),
        }
    }

    fn walk(defs: &Value, mapping: &Value, prefix: &str, out: &mut String) {
        let required: Vec<&str> = mapping["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for (key, property) in mapping["properties"].as_object().into_iter().flatten() {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            let (kind, nested) = shape(defs, property);
            let need = if required.contains(&key.as_str()) {
                ", required"
            } else {
                ""
            };
            let description = property["description"].as_str().unwrap_or_default();
            let _ = writeln!(out, "  {path}  ({kind}{need})\n      {description}");
            if let Some((suffix, nested)) = nested {
                walk(defs, nested, &format!("{path}{suffix}"), out);
            }
        }
    }

    let schema = serde_json::to_value(schemars::schema_for!(Config))?;
    let defs = &schema["$defs"];
    let mapping = match name {
        None => &schema,
        Some(name) => &defs[name],
    };
    anyhow::ensure!(mapping.is_object(), "the config schema has no {name:?}");
    let mut out = String::new();
    walk(defs, mapping, prefix, &mut out);
    Ok(out)
}

/// `text` with every line indented by `by`.
fn indented(text: &str, by: &str) -> String {
    text.lines().map(|line| format!("{by}{line}\n")).collect()
}

fn config() -> anyhow::Result<String> {
    let global = global_config_dir().map_or_else(
        || String::from("(this system has no user configuration directory)"),
        |dir| dir.join(GLOBAL_CONFIG_FILE_NAME).display().to_string(),
    );
    let keys = keys(None, "")?;
    let backend = Kind::default()
        .to_possible_value()
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default();
    let command_not_found = indented(DEFAULT_COMMAND_NOT_FOUND, "    ");
    let (example, mounts, tools, mcp, backends) = (
        Topic::Example,
        Topic::Mounts,
        Topic::Tools,
        Topic::Mcp,
        Topic::Backends,
    );
    let (export, validate, schema) = (
        Help(&format!("{CONFIG} export")),
        Help(&format!("{CONFIG} validate")),
        Help(&format!("{CONFIG} schema")),
    );
    Ok(format!(
        "\
CONFIG

A run's settings are its config files, merged in order, with its flags merged over them.
Every flag names the key it sets, as [config: KEY]. A config file is YAML.

FILES
  With --config, the files it names, in order; an empty PATH names none.
  Else, with {CONFIG_ENV} set, the one file it names; set but empty, none.
  Else these, those that exist, in order:
    {global}
    the nearest {LOCAL_CONFIG_FILE_NAME} in the directory bxwrp runs in or a directory above it
  A file that cannot be read or parsed fails the run, as does a key not listed under KEYS.

INCLUDE
  A file's include lists files merged under it, in order, each relative to the including
  file's directory, and the file itself is merged over them. An included file may include
  more; a file that includes itself, directly or not, fails the run.

MERGING
  When a later file, or the flags, are merged over an earlier file:
    env                      merged by name, the later value winning
    limits                   merged by key, the later value winning
    paths.exclude,
    paths.include,
    paths.mounts             the later's entries appended, so its mounts are layered last
    tools, mcp.tools         merged by name, a later tool replacing the earlier whole,
                             except that a later mcp tool with no description keeps the
                             earlier one's
    every other key          the later replaces the earlier

KEYS
  NAME stands for a name of the mapping's own choosing.
{keys}
DEFAULTS
  backend                  {backend}
  cwd                      the directory bxwrp runs in
  username                 {SANDBOX_USERNAME}
  hostname                 {SANDBOX_HOSTNAME}
  env                      none
  http                     unset; see `{backends}`
  limits.max_output_bytes  {DEFAULT_MAX_OUTPUT_BYTES}
  limits.max_input_bytes   no limit
  paths.mounts             none, so the sandbox sees only what its backend gives it
  command_not_found, a minijinja template that lists the host tools:
{command_not_found}
SEE ALSO
  `{export}`  the config this run would use, merged, as YAML
  `{validate}`  check this run's config as a run would
  `{schema}`  the JSON Schema of a config file
  `{example}`  a config that uses every key
  `{mounts}`, `{tools}`, `{mcp}`  what paths, tools and mcp do
"
    ))
}

fn mounts() -> anyhow::Result<String> {
    let layer_keys = keys(Some("MountConfig"), "paths.mounts[]")?;
    let (backends, config) = (Topic::Backends, Topic::Config);
    Ok(format!(
        "\
MOUNTS

The sandbox's file system is a stack of layers: the entries of paths.mounts, in the order
the merged config gives them, then each --mount. Each layer is applied over the view the
layers before it built, replacing everything under its target rather than merging with it,
so the last layer covering a path is the only one that path can see. What no layer covers
is what the backend gives the sandbox itself; see `{backends}`.

A LAYER
  host and vfs   the host's file or directory host, at vfs
  host alone     the host's file or directory host, at the same path
  vfs alone      an empty scratch directory at vfs, discarded when bxwrp exits; the
                 seatbelt backend has none
  vfs, mode rm   nothing: vfs and everything under it are gone from the view
  host must exist. A relative host or vfs is from the directory bxwrp runs in.

--mount [HOST_PATH][:VFS_PATH[:MODE]]
  One layer, as the keys host, vfs and mode; MODE is rw when not given. Write \\: for a :
  in a path, and \\\\ for a \\. With rm, either path names what is removed.
    -m ~/src/proj:/work     ~/src/proj, read-write, at /work
    -m /etc/hosts::ro       /etc/hosts, read-only, at /etc/hosts
    -m :/scratch            an empty scratch directory at /scratch
    -m /work/.env::rm       /work/.env gone

FILTERS
  paths.exclude and paths.include filter the whole view, by its paths. A layer's exclude and
  include filter that layer alone, by paths from its root, and only a host directory's.
  Both are gitignore syntax, rooted at /.
    exclude   hides what it matches, and everything under a directory it matches
    include   when given, hides every file it does not match; it never hides a directory
  exclude wins over include. --exclude and --include add to paths.exclude and paths.include.

KEYS OF A LAYER
{layer_keys}
SEE ALSO
  `{config}`  how the layers of several config files and the flags merge
"
    ))
}

fn backends() -> String {
    let mut available = String::new();
    for kind in Kind::value_variants() {
        if let Some(value) = kind.to_possible_value() {
            let about = value
                .get_help()
                .map(ToString::to_string)
                .unwrap_or_default();
            let _ = writeln!(available, "  {:<10}{about}", value.get_name());
        }
    }
    let default = Kind::default()
        .to_possible_value()
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default();
    let (mounts, tools, environment) = (Topic::Mounts, Topic::Tools, Topic::Environment);
    format!(
        "\
BACKENDS

The backend runs the sandbox's commands: backend in the config, or --backend [default:
{default}]. This build has:
{available}
WHAT EACH READS
  SETTING                       bashkit   bwrap     seatbelt
  cwd, env, paths, tools        yes       yes       yes
  limits.max_output_bytes       yes       yes       yes
  hostname                      yes       yes       no
  username                      yes       no        no
  limits.max_input_bytes        yes       no        no
  command_not_found             yes       no        no
  --bashkit-session             yes       an error  an error
  a scratch layer (vfs alone)   yes       yes       an error

NETWORK, by http.enabled
  http.enabled  bashkit                                    bwrap and seatbelt
  true          an HTTP client that reaches public hosts   the host's network
  unset         an HTTP client that reaches no host        no network
  false         no HTTP client                             no network
  bashkit's HTTP client never reaches a private address.

BASHKIT
  A bash run in bxwrp's own process. Its commands are bashkit's builtins, with Python,
  SQLite and TypeScript, and the host tools; no other host program runs. Its file system
  is held in memory, with the layers over it.

BWRAP
  bubblewrap runs the host's /bin/bash in new Linux namespaces. Under the layers are the
  host's system directories, read-only, and a /proc, /dev, /tmp and /run of its own.

SEATBELT
  sandbox-exec runs the host's shell under a profile that lets it read the host's system
  directories and the layers, and write the rw layers and a scratch directory named by
  TMPDIR. Its paths are the host's own, so cwd must be a directory of the host.

SEE ALSO
  `{mounts}`  the layers every backend builds its file system from
  `{tools}`  how each backend runs a host tool
  `{environment}`  the variables each backend's commands have
"
    )
}

fn tools() -> anyhow::Result<String> {
    let tool_keys = keys(Some("ToolConfig"), "tools.NAME")?;
    let variables = RunInfo::VARIABLES
        .map(|(name, about)| format!("    {{{{ {name} }}}}  {about}\n"))
        .concat();
    let command_not_found = indented(DEFAULT_COMMAND_NOT_FOUND, "    ");
    let (mcp, environment, config) = (Topic::Mcp, Topic::Environment, Topic::Config);
    Ok(format!(
        "\
TOOLS

A host tool is a host program the sandbox runs as a command: an entry of tools, or
--tool NAME[=PATH]. The sandbox's command NAME runs the program on the host, outside the
sandbox, so it sees the host's files rather than the layers, and the host's network.

HOW ONE RUNS
  The program is path: a name with no / is looked up on the host's PATH, anything else is
  a path. Its arguments are args, then the sandbox command's own. It runs in cwd [default:
  the directory bxwrp runs in] with bxwrp's own environment and env added to it. Its stdin,
  stdout, stderr and exit status are the sandbox command's.
  bashkit runs it as a builtin. bwrap and seatbelt put a command NAME on PATH that asks the
  bxwrp outside, over a socket, to run it; see `{environment}`.
  path and each element of args may name:
{variables}
--tool NAME[=PATH]
  The entry NAME with path PATH [default: NAME], and also an MCP tool NAME that runs it with
  no arguments; see `{mcp}`.

KEYS OF A TOOL
{tool_keys}
COMMAND NOT FOUND
  With bashkit, a command that is neither a builtin nor a host tool exits 127 after
  printing `bash: NAME: command not found` and then command_not_found: a minijinja template,
  rendered once, whose `config` is the merged config. Its default lists the host tools:
{command_not_found}
SEE ALSO
  `{config}`  the merged config command_not_found is rendered with
"
    ))
}

fn mcp() -> anyhow::Result<String> {
    let tool_keys = keys(Some("McpToolConfig"), "mcp.tools.NAME")?;
    let variables = RunInfo::VARIABLES
        .map(|(name, about)| format!("    {{{{ {name} }}}}  {about}\n"))
        .concat();
    let (tools, config) = (Topic::Tools, Topic::Config);
    let serve = Help(MCP);
    Ok(format!(
        "\
MCP

`{APP_NAME} {MCP}` is an MCP server on stdio. Its tools are the entries of mcp.tools, and
one for each --tool. A tool runs a host program on the host, outside the sandbox, as a
host tool does; see `{tools}` and `{serve}`.

WHICH TOOLS
  Every tool; with mcp.enabled or --mcp-enabled, only the tools it names. A name there
  that is no tool fails the run.

A TOOL'S INPUTS
  Its inputSchema is an object that allows no other key:
    stdin   with stdin: a string, written to the program's stdin
    NAME    for each entry of arg, a flag or a value; see ARGS
    args    with args: a list of strings
  No entry of arg may be named stdin or args.

ARGS
  A flag is an arg whose args name no {{{{ value }}}}. Its input is a boolean [default: false]:
  true adds its args to the argv, and false its default. It has no type or enum.
  A value is an arg whose args name {{{{ value }}}}. Its input is of type [default: string],
  and one of enum when enum is given; its args are added, each rendered with {{{{ value }}}}
  the input. Left out, it adds its default, or with required fails the call. Its default
  names no {{{{ value }}}}, and a required value has none.
  A hidden arg is left out of the inputSchema the client sees, though a call may give it.

THE ARGV
  path, then each arg's elements in the order of arg, then, when a call gives args, the
  prefix of args and the call's args.

TEMPLATES
  Each element of path, and of an arg's args and default, is a minijinja template that may
  name these, and nothing else:
    {{{{ value }}}}  the input, in a value's args alone
{variables}
THE RESULT
  The program's stdout, then its stderr, each cut at limits.max_output_bytes [default:
  {DEFAULT_MAX_OUTPUT_BYTES}] with a line saying so, then `(exit code N)` when N is not 0. An
  exit code outside ok_exit_codes makes the result an error.

KEYS OF A TOOL
{tool_keys}
SEE ALSO
  `{config}`  how mcp.tools of several config files merge
"
    ))
}

fn shell() -> String {
    let (config, environment) = (Topic::Config, Topic::Environment);
    let exec = Help(EXEC);
    format!(
        "\
AS A SHELL

Run under the file name sh or bash, or a name ending in -sh or -bash, such as a symlink
named sandbox-bash, {APP_NAME} is a non-interactive shell whose commands run in the sandbox:
  NAME ARG...   runs sh ARG..., or bash ARG..., in the sandbox, so NAME -c SCRIPT works
  NAME          runs the script piped on stdin; stdin must not be a terminal
It takes no flags of its own: its settings are the config files a run finds, and
{BASHKIT_SESSION_ENV}. See `{config}` and `{environment}`.

Its stdin, stdout, stderr and exit status are as `{exec}` gives them.
"
    )
}

fn environment() -> String {
    let bridge = crate::bridge::BRIDGE_ENV;
    let (config, tools, backends) = (Topic::Config, Topic::Tools, Topic::Backends);
    let bash = Help(&format!("{BASHKIT} bash"));
    format!(
        "\
ENVIRONMENT

READ BY {APP_NAME}
  {CONFIG_ENV:<22} the one config file read when no --config is given; set but
                         empty, none; see `{config}`
  {BASHKIT_SESSION_ENV:<22} --bashkit-session, when it is not given; see `{bash}`
  {bridge:<22} the host tool socket, set inside a bwrap or seatbelt sandbox;
                         {APP_NAME} run with it set is the host tool its file name names,
                         and nothing else; see `{tools}`

INSIDE THE SANDBOX
  The sandbox's variables are env, and none of the host's. bwrap and seatbelt also set
  {bridge}, and PATH to the host tools' directory before env's PATH or a default; seatbelt
  sets TMPDIR to its scratch directory. See `{backends}`.

HOST TOOLS AND MCP TOOLS
  A host program runs with {APP_NAME}'s own environment, the tool's env added to it.
"
    )
}
