#![cfg(target_os = "linux")]

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use tokio::process::Command;

mod process;

pub use self::process::{Outcome, Output};

const BWRAP: &str = "bwrap";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// One bubblewrap option, applied in order.
#[derive(Debug, Clone)]
pub enum Op {
    UnshareAll,
    ShareNet,
    NewSession,
    DieWithParent,
    Bind {
        source: PathBuf,
        dest: PathBuf,
        access: Access,
    },
    Tmpfs(PathBuf),
    Proc(PathBuf),
    Dev(PathBuf),
    Dir(PathBuf),
    Symlink {
        target: PathBuf,
        link: PathBuf,
    },
    Chdir(PathBuf),
    Hostname(String),
    ClearEnv,
    SetEnv {
        name: String,
        value: String,
    },
}

fn flag(args: &mut Vec<OsString>, name: &str, values: &[&OsStr]) {
    args.push(OsString::from(name));
    args.extend(values.iter().map(|value| value.to_os_string()));
}

impl Op {
    fn push_args(&self, args: &mut Vec<OsString>) {
        match self {
            Self::UnshareAll => flag(args, "--unshare-all", &[]),
            Self::ShareNet => flag(args, "--share-net", &[]),
            Self::NewSession => flag(args, "--new-session", &[]),
            Self::DieWithParent => flag(args, "--die-with-parent", &[]),
            Self::Bind {
                source,
                dest,
                access,
            } => {
                let name = match access {
                    Access::ReadOnly => "--ro-bind",
                    Access::ReadWrite => "--bind",
                };
                flag(args, name, &[source.as_os_str(), dest.as_os_str()]);
            }
            Self::Tmpfs(path) => flag(args, "--tmpfs", &[path.as_os_str()]),
            Self::Proc(path) => flag(args, "--proc", &[path.as_os_str()]),
            Self::Dev(path) => flag(args, "--dev", &[path.as_os_str()]),
            Self::Dir(path) => flag(args, "--dir", &[path.as_os_str()]),
            Self::Symlink { target, link } => {
                flag(args, "--symlink", &[target.as_os_str(), link.as_os_str()]);
            }
            Self::Chdir(path) => flag(args, "--chdir", &[path.as_os_str()]),
            Self::Hostname(name) => flag(args, "--hostname", &[OsStr::new(name)]),
            Self::ClearEnv => flag(args, "--clearenv", &[]),
            Self::SetEnv { name, value } => {
                flag(args, "--setenv", &[OsStr::new(name), OsStr::new(value)]);
            }
        }
    }
}

/// A bubblewrap run: its options, then the command it starts inside.
pub struct Invocation {
    pub ops: Vec<Op>,
    pub command: Vec<String>,
}

impl Invocation {
    pub fn args(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        for op in &self.ops {
            op.push_args(&mut args);
        }
        args.extend(self.command.iter().map(OsString::from));
        args
    }

    /// # Errors
    ///
    /// Fails when bubblewrap cannot be started or its standard streams fail.
    pub async fn run(&self, stdin: Option<Vec<u8>>, output: Output) -> std::io::Result<Outcome> {
        let mut command = Command::new(BWRAP);
        command.args(self.args());
        process::run(command, stdin, output).await
    }
}
