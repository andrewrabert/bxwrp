//! The reference topics of `bxwrp docs`: the concepts no single command's --help owns.
//!
//! Every name, default, path and key a topic prints is read from the code that implements
//! it, and every pointer to another topic or command is a [`Topic`] or a [`Help`], so a
//! topic cannot name what does not exist.

use std::fmt::Write as _;

use clap::ValueEnum as _;

use crate::APP_NAME;
use crate::backend::Kind;
use crate::cli::{BASHKIT, BASHKIT_SESSION_ENV, CONFIG, DOCS, EXEC, MCP};
use crate::config::{
    CONFIG_ENV, DEFAULT_COMMAND_NOT_FOUND, DEFAULT_MAX_OUTPUT_BYTES, GLOBAL_CONFIG_FILE_NAME,
    LOCAL_CONFIG_FILE_NAME, SANDBOX_HOSTNAME, SANDBOX_USERNAME, global_config_dir,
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
    /// Where config files are read from and how they merge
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
            .map_or_else(String::new, |value| value.get_name().to_owned());
        write!(f, "{APP_NAME} {DOCS} {name}")
    }
}

impl Topic {
    /// Every topic, one per line: the command that prints it, and what it holds.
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
    pub fn text(self) -> String {
        match self {
            Self::Config => config(),
            Self::Example => include_str!("../../../config.example.yaml").to_owned(),
            Self::Mounts => mounts(),
            Self::Backends => backends(),
            Self::Tools => tools(),
            Self::Mcp => mcp(),
            Self::Shell => shell(),
            Self::Environment => environment(),
        }
    }
}

/// `text` with every line indented by `by`.
fn indented(text: &str, by: &str) -> String {
    text.lines().fold(String::new(), |mut out, line| {
        let _ = writeln!(out, "{by}{line}");
        out
    })
}

fn config() -> String {
    let global = global_config_dir().map_or_else(
        || String::from("(this system has no user configuration directory)"),
        |dir| dir.join(GLOBAL_CONFIG_FILE_NAME).display().to_string(),
    );
    let backend = Kind::default()
        .to_possible_value()
        .map_or_else(String::new, |value| value.get_name().to_owned());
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
    format!(
        "\
CONFIG

A run's settings are its config files, merged in order, with its flags merged over them.
A flag that sets a key names it, as [config: KEY]. A config file is YAML.

FILES
  With --config, the files it names, in order; an empty PATH names none.
  Else, with {CONFIG_ENV} set, the one file it names; set but empty, none.
  Else these, those that exist, in order:
    {global}
    the nearest {LOCAL_CONFIG_FILE_NAME} in the directory bxwrp runs in or a directory above it
  A file that cannot be read or parsed fails the run, as does a key the schema does not
  define; see `{schema}`.

INCLUDE
  A file's include lists files merged under it, in order, each relative to the including
  file's directory, its symlinks resolved, and the file itself is merged over them. An
  included file may include more; a file that includes itself, directly or not, fails the
  run.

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
    )
}

fn mounts() -> String {
    let (backends, config) = (Topic::Backends, Topic::Config);
    let schema = Help(&format!("{CONFIG} schema"));
    format!(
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
  Both are gitignore syntax, rooted at the root of what they filter.
    exclude   hides what it matches, and everything under a directory it matches
    include   when given, hides every file it does not match; it never hides a directory
  exclude wins over include. --exclude and --include add to paths.exclude and paths.include.

SEE ALSO
  `{config}`  how the layers of several config files and the flags merge
  `{schema}`  the JSON Schema, which defines a layer's keys
"
    )
}

fn backends() -> String {
    let mut available = String::new();
    for kind in Kind::value_variants() {
        if let Some(value) = kind.to_possible_value() {
            let about = value
                .get_help()
                .map_or_else(String::new, ToString::to_string);
            let _ = writeln!(available, "  {:<10}{about}", value.get_name());
        }
    }
    let default = Kind::default()
        .to_possible_value()
        .map_or_else(String::new, |value| value.get_name().to_owned());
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
  sandbox-exec runs the host's /bin/bash under a profile that lets it read the host's
  system directories and the layers, and write /dev, the rw layers and a scratch directory
  named by TMPDIR. Its paths are the host's own, so cwd must be a directory of the host.

SEE ALSO
  `{mounts}`  the layers every backend builds its file system from
  `{tools}`  how each backend runs a host tool
  `{environment}`  the variables each backend's commands have
"
    )
}

fn tools() -> String {
    let variables = RunInfo::VARIABLES
        .map(|(name, about)| format!("    {{{{ {name} }}}}  {about}\n"))
        .concat();
    let command_not_found = indented(DEFAULT_COMMAND_NOT_FOUND, "    ");
    let (mcp, environment, config) = (Topic::Mcp, Topic::Environment, Topic::Config);
    let schema = Help(&format!("{CONFIG} schema"));
    format!(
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

COMMAND NOT FOUND
  With bashkit, a command that is neither a builtin nor a host tool exits 127 after
  printing `bash: NAME: command not found` and then command_not_found: a minijinja template,
  rendered once, whose `config` is the merged config. Its default lists the host tools:
{command_not_found}
SEE ALSO
  `{config}`  the merged config command_not_found is rendered with
  `{schema}`  the JSON Schema, which defines a tool's keys
"
    )
}

fn mcp() -> String {
    let variables = RunInfo::VARIABLES
        .map(|(name, about)| format!("    {{{{ {name} }}}}  {about}\n"))
        .concat();
    let (tools, config) = (Topic::Tools, Topic::Config);
    let serve = Help(MCP);
    let schema = Help(&format!("{CONFIG} schema"));
    format!(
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
    stdin   with stdin: a string, written to the program's stdin; required with
            stdin.required
    NAME    for each entry of arg, a flag or a value; see ARGS
    args    with args: a list of strings
  No entry of arg may be named stdin or args.

ARGS
  A flag is an arg whose args name no {{{{ value }}}}. Its input is a boolean [default: false]:
  true adds its args to the argv, and false or left out its default; with required, a call
  must give it. It has no type or enum.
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
  exit code outside ok_exit_codes [default: 0] makes the result an error.

SEE ALSO
  `{config}`  how mcp.tools of several config files merge
  `{schema}`  the JSON Schema, which defines an MCP tool's keys
"
    )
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
