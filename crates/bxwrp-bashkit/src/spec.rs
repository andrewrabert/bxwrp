use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Everything needed to build a bashkit sandbox.
pub struct Spec {
    pub cwd: PathBuf,
    pub username: String,
    pub hostname: String,
    pub env: Vec<(String, String)>,
    pub http: Http,
    pub max_input_bytes: u64,
    pub max_output_bytes: usize,
    /// Printed after `command not found`; empty prints nothing more.
    pub command_not_found: String,
    pub host_tools: Vec<Tool>,
    /// Applied in order, each replacing everything under its target.
    pub layers: Vec<Layer>,
    pub filter: Option<Arc<dyn PathFilter>>,
    /// A snapshot file the shell state is restored from and saved to around each call.
    pub session: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Http {
    /// No HTTP client.
    Disabled,
    /// An HTTP client that may reach no host.
    NoHosts,
    /// An HTTP client that may reach every public host.
    PublicHosts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    ReadOnly,
    ReadWrite,
}

pub struct Layer {
    pub target: PathBuf,
    pub source: Source,
    pub filter: Option<Arc<dyn PathFilter>>,
}

pub enum Source {
    HostDir { host: PathBuf, mode: Mode },
    HostFile { host: PathBuf, mode: Mode },
    Memory { mode: Mode },
    Remove,
}

pub trait PathFilter: Send + Sync {
    /// Whether `path` or any of its parents is filtered out.
    fn hidden(&self, path: &Path, is_dir: bool) -> bool;
}

/// A command the sandbox runs on the host under `name`.
pub struct Tool {
    pub name: String,
    pub command: HostCommand,
}

#[derive(Debug, Clone)]
pub struct HostCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub clear_env: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Collect up to this many bytes of each stream.
    Capture(usize),
    /// Write to this process's stdout and stderr.
    Inherit,
}

pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Created,
    Updated,
}
