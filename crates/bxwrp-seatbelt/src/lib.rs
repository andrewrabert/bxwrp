#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use tokio::process::Command;

mod process;

pub use self::process::{Outcome, Output};

const SANDBOX_EXEC: &str = "sandbox-exec";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Allow,
    Deny,
}

impl Action {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Default,
    ProcessExec,
    ProcessFork,
    ProcessInfo,
    Signal,
    SysctlRead,
    MachLookup,
    MachTaskName,
    IpcPosixShm,
    FileReadMetadata,
    FileRead,
    FileWrite,
    FileWriteData,
    FileIoctl,
    Network,
    NetworkOutbound,
}

impl Operation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ProcessExec => "process-exec*",
            Self::ProcessFork => "process-fork",
            Self::ProcessInfo => "process-info*",
            Self::Signal => "signal",
            Self::SysctlRead => "sysctl-read",
            Self::MachLookup => "mach-lookup",
            Self::MachTaskName => "mach-task-name",
            Self::IpcPosixShm => "ipc-posix-shm",
            Self::FileReadMetadata => "file-read-metadata",
            Self::FileRead => "file-read*",
            Self::FileWrite => "file-write*",
            Self::FileWriteData => "file-write-data",
            Self::FileIoctl => "file-ioctl",
            Self::Network => "network*",
            Self::NetworkOutbound => "network-outbound",
        }
    }
}

/// Which paths a rule applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    /// Exactly this path.
    Literal(PathBuf),
    /// This path and everything under it.
    Subpath(PathBuf),
}

impl Filter {
    fn render(&self) -> anyhow::Result<String> {
        let (keyword, path) = match self {
            Self::Literal(path) => ("literal", path),
            Self::Subpath(path) => ("subpath", path),
        };
        Ok(format!("({keyword} \"{}\")", quote(path)?))
    }
}

fn quote(path: &Path) -> anyhow::Result<String> {
    let text = path
        .to_str()
        .with_context(|| format!("{}: only UTF-8 paths can be sandboxed", path.display()))?;
    Ok(text.replace('\\', r"\\").replace('"', "\\\""))
}

/// A rule with no filters applies to every path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub action: Action,
    pub operations: Vec<Operation>,
    pub filters: Vec<Filter>,
}

impl Rule {
    #[must_use]
    pub fn allow(operations: Vec<Operation>, filters: Vec<Filter>) -> Self {
        Self {
            action: Action::Allow,
            operations,
            filters,
        }
    }

    #[must_use]
    pub fn deny(operations: Vec<Operation>, filters: Vec<Filter>) -> Self {
        Self {
            action: Action::Deny,
            operations,
            filters,
        }
    }

    fn render(&self) -> anyhow::Result<String> {
        let mut text = format!("({}", self.action.as_str());
        for operation in &self.operations {
            text.push(' ');
            text.push_str(operation.as_str());
        }
        for filter in &self.filters {
            text.push(' ');
            text.push_str(&filter.render()?);
        }
        text.push(')');
        Ok(text)
    }
}

/// An SBPL profile; later rules take precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    pub rules: Vec<Rule>,
}

impl Profile {
    pub fn render(&self) -> anyhow::Result<String> {
        let mut text = String::from("(version 1)\n");
        for rule in &self.rules {
            text.push_str(&rule.render()?);
            text.push('\n');
        }
        Ok(text)
    }
}

/// A program run under a profile, with nothing inherited from this process's environment.
pub struct Launch {
    pub profile: Profile,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

impl Launch {
    pub async fn run(&self, stdin: Option<Vec<u8>>, output: Output) -> anyhow::Result<Outcome> {
        let mut command = Command::new(SANDBOX_EXEC);
        command
            .arg("-p")
            .arg(self.profile.render()?)
            .arg(&self.program)
            .args(&self.args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(self.env.iter().cloned());
        Ok(process::run(command, stdin, output).await?)
    }
}
