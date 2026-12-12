use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bxwrp_bashkit as edge;

use super::Backend;
use crate::config::{Http, Layer, MountMode, Sandbox, Source};
use crate::host::{HostOutput, ScriptInput, ScriptOutput, Written};

pub struct Bashkit(edge::Bashkit);

impl Bashkit {
    pub async fn new(sandbox: &Sandbox, session: Option<PathBuf>) -> anyhow::Result<Self> {
        let spec = edge::Spec {
            cwd: sandbox.cwd.clone(),
            username: sandbox.username.clone(),
            hostname: sandbox.hostname.clone(),
            env: sandbox.env.clone(),
            http: match sandbox.http {
                Http::Disabled => edge::Http::Disabled,
                Http::Unset => edge::Http::NoHosts,
                Http::Enabled => edge::Http::PublicHosts,
            },
            max_input_bytes: sandbox.max_input_bytes,
            max_output_bytes: sandbox.max_output_bytes,
            command_not_found: sandbox.command_not_found.clone(),
            host_tools: sandbox
                .host_tools
                .iter()
                .map(|(name, target)| edge::Tool {
                    name: name.as_ref().to_string(),
                    command: edge::HostCommand {
                        program: target.path.clone(),
                        args: target.args.clone(),
                        cwd: target.cwd.clone(),
                        env: target.env.clone(),
                        clear_env: target.clear_env,
                    },
                })
                .collect(),
            layers: sandbox.layers.iter().map(layer).collect(),
            filter: sandbox
                .filter
                .clone()
                .map(|filter| filter as Arc<dyn edge::PathFilter>),
            session,
        };
        Ok(Self(edge::Bashkit::new(spec).await?))
    }
}

const fn mode(mode: MountMode) -> edge::Mode {
    match mode {
        MountMode::ReadOnly => edge::Mode::ReadOnly,
        MountMode::ReadWrite => edge::Mode::ReadWrite,
    }
}

fn layer(layer: &Layer) -> edge::Layer {
    edge::Layer {
        target: layer.target.clone(),
        source: match &layer.source {
            Source::HostDir { host, mode: m } => edge::Source::HostDir {
                host: host.clone(),
                mode: mode(*m),
            },
            Source::HostFile { host, mode: m } => edge::Source::HostFile {
                host: host.clone(),
                mode: mode(*m),
            },
            Source::Memory { mode: m } => edge::Source::Memory { mode: mode(*m) },
            Source::Remove => edge::Source::Remove,
        },
        filter: layer
            .filter
            .clone()
            .map(|filter| filter as Arc<dyn edge::PathFilter>),
    }
}

#[async_trait]
impl Backend for Bashkit {
    async fn exec_script(
        &self,
        script: &str,
        arg0: &str,
        positional: Vec<String>,
        stdin: ScriptInput,
        output: ScriptOutput,
    ) -> anyhow::Result<HostOutput> {
        let output = match output {
            ScriptOutput::Capture(limit) => edge::Output::Capture(limit),
            ScriptOutput::Inherit(_) => edge::Output::Inherit,
        };
        let result = self
            .0
            .exec_script(script, arg0, positional, stdin.into_bytes(), output)
            .await?;
        Ok(HostOutput {
            stdout: result.stdout,
            stderr: result.stderr,
            exit_code: result.exit_code,
            stdout_truncated: result.stdout_truncated,
            stderr_truncated: result.stderr_truncated,
        })
    }

    async fn read_text(&self, path: &Path) -> anyhow::Result<String> {
        self.0.read_text(path).await
    }

    async fn write_text(&self, path: &Path, content: &str) -> anyhow::Result<Written> {
        Ok(match self.0.write_text(path, content).await? {
            edge::Written::Created => Written::Created,
            edge::Written::Updated => Written::Updated,
        })
    }
}
