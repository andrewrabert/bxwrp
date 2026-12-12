use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::config::Settings;
use crate::host::{HostOutput, ScriptInput, ScriptOutput, Written};

mod bashkit;
#[cfg(target_os = "linux")]
mod bwrap;
#[cfg(target_os = "macos")]
mod seatbelt;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    clap::ValueEnum,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// bashkit's bash, in bxwrp's own process, over a file system held in memory
    #[default]
    Bashkit,

    /// bubblewrap: the host's /bin/bash in new Linux namespaces
    #[cfg(target_os = "linux")]
    Bwrap,

    /// sandbox-exec: the host's shell under a macOS seatbelt profile
    #[cfg(target_os = "macos")]
    Seatbelt,
}

#[async_trait]
pub trait Backend: Send + Sync {
    async fn exec_script(
        &self,
        script: &str,
        arg0: &str,
        positional: Vec<String>,
        stdin: ScriptInput,
        output: ScriptOutput,
    ) -> anyhow::Result<HostOutput>;

    async fn read_text(&self, path: &Path) -> anyhow::Result<String>;

    async fn write_text(&self, path: &Path, content: &str) -> anyhow::Result<Written>;
}

pub async fn new(
    settings: &Settings,
    session: Option<PathBuf>,
) -> anyhow::Result<Box<dyn Backend>> {
    anyhow::ensure!(
        session.is_none() || settings.backend() == Kind::Bashkit,
        "--bashkit-session is only supported by the bashkit backend"
    );
    let sandbox = settings.sandbox();
    match settings.backend() {
        Kind::Bashkit => Ok(Box::new(bashkit::Bashkit::new(sandbox, session).await?)),
        #[cfg(target_os = "linux")]
        Kind::Bwrap => Ok(Box::new(bwrap::Bwrap::new(sandbox)?)),
        #[cfg(target_os = "macos")]
        Kind::Seatbelt => Ok(Box::new(seatbelt::Seatbelt::new(sandbox)?)),
    }
}
