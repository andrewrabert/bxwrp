use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Everything needed to build a seatbelt sandbox.
pub struct Spec {
    pub network: bool,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Applied in order, each replacing everything under its target.
    pub layers: Vec<Layer>,
    pub filter: Option<Arc<dyn PathFilter>>,
    /// The executable every host tool's shim links to.
    pub shim: PathBuf,
    pub host_tools: Vec<String>,
    /// The host socket the shims reach host tools through.
    pub bridge_socket: PathBuf,
    /// The variable that names the bridge socket inside the sandbox.
    pub bridge_env: String,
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
    /// Not supported: seatbelt can only grant access to host paths.
    Memory { mode: Mode },
    Remove,
}

pub trait PathFilter: Send + Sync {
    /// Whether `path` or any of its parents is filtered out.
    fn hidden(&self, path: &Path, is_dir: bool) -> bool;

    /// Whether `path` itself is filtered out, ignoring its parents.
    fn own_hidden(&self, path: &Path, is_dir: bool) -> bool;
}

pub enum Location {
    Host { path: PathBuf, mode: Mode },
    Unmapped,
}

/// A host command that runs a script inside the sandbox.
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The whole environment; nothing is inherited.
    pub env: Vec<(String, String)>,
}
