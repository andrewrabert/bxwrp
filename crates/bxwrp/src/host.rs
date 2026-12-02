use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::Command;

use crate::config::MountMode;

pub const FAILURE_EXIT_CODE: i32 = 1;

pub enum ScriptInput {
    Closed,
    Bytes(Vec<u8>),
}

impl ScriptInput {
    #[must_use]
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Closed => None,
            Self::Bytes(bytes) => Some(bytes),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptOutput {
    Capture(usize),
    Inherit(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Created,
    Updated,
}

pub struct HostOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

#[derive(Debug, Clone)]
pub struct HostExecutable {
    pub path: PathBuf,

    pub args: Vec<String>,

    pub cwd: Option<PathBuf>,

    pub env: Vec<(String, String)>,

    pub clear_env: bool,
}

impl HostExecutable {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.path);
        command.args(&self.args);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        if self.clear_env {
            command.env_clear();
        }
        command.envs(self.env.iter().cloned());
        command.kill_on_drop(true);
        command
    }

    pub async fn execute<I, S>(
        &self,
        args: I,
        stdin: Option<Vec<u8>>,
        output: ScriptOutput,
    ) -> std::io::Result<HostOutput>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = self.command();
        command.args(args);
        run(command, stdin, output).await
    }

    pub async fn spawn_with(
        &self,
        args: &[String],
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> std::io::Result<ExitStatus> {
        let mut command = self.command();
        command.args(args);
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        command.spawn()?.wait().await
    }
}

type Sink<'a> = Box<dyn AsyncWrite + Unpin + Send + 'a>;

/// Returns whether output past the limit was dropped.
async fn copy_capped(
    pipe: Option<impl AsyncRead + Unpin>,
    mut sink: Sink<'_>,
    limit: u64,
) -> std::io::Result<bool> {
    let Some(pipe) = pipe else {
        return Ok(false);
    };
    let mut pipe = pipe.take(limit);
    match tokio::io::copy(&mut pipe, &mut sink).await {
        Ok(_) => {}
        // A closed reader ends the stream as in a shell pipeline; dropping the
        // pipe sends the child SIGPIPE.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return Ok(false),
        Err(error) => return Err(error),
    }
    // Draining past the limit keeps the child from blocking on a full pipe.
    let dropped = tokio::io::copy(&mut pipe.into_inner(), &mut tokio::io::sink()).await?;
    if let Err(error) = sink.flush().await
        && error.kind() != std::io::ErrorKind::BrokenPipe
    {
        return Err(error);
    }
    Ok(dropped > 0)
}

async fn run(
    mut command: Command,
    stdin: Option<Vec<u8>>,
    output: ScriptOutput,
) -> std::io::Result<HostOutput> {
    command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn()?;
    let pipe = child.stdin.take();
    let write_stdin = async move {
        if let (Some(bytes), Some(mut pipe)) = (stdin, pipe) {
            if let Err(error) = pipe.write_all(&bytes).await
                && error.kind() != std::io::ErrorKind::BrokenPipe
            {
                return Err(error);
            }
            if let Err(error) = pipe.shutdown().await
                && error.kind() != std::io::ErrorKind::BrokenPipe
            {
                return Err(error);
            }
        }
        Ok(())
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let (limit, stdout_sink, stderr_sink): (usize, Sink<'_>, Sink<'_>) = match output {
        ScriptOutput::Capture(limit) => (limit, Box::new(&mut stdout), Box::new(&mut stderr)),
        ScriptOutput::Inherit(limit) => (
            limit,
            Box::new(tokio::io::stdout()),
            Box::new(tokio::io::stderr()),
        ),
    };
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let (stdin_result, stdout_truncated, stderr_truncated, status) = tokio::join!(
        write_stdin,
        copy_capped(child.stdout.take(), stdout_sink, limit),
        copy_capped(child.stderr.take(), stderr_sink, limit),
        child.wait(),
    );
    let status = status?;
    let stdout_truncated = stdout_truncated?;
    let stderr_truncated = stderr_truncated?;
    stdin_result?;
    Ok(HostOutput {
        stdout,
        stderr,
        exit_code: status.code().unwrap_or(FAILURE_EXIT_CODE),
        stdout_truncated,
        stderr_truncated,
    })
}

/// Where a sandbox path lives on the host, if anywhere.
pub enum Located {
    Host { path: PathBuf, mode: MountMode },
    Unmapped,
}

pub async fn read_located(location: Located, vfs: &Path) -> anyhow::Result<String> {
    let Located::Host { path: host, .. } = location else {
        anyhow::bail!("{}: outside every mount", vfs.display());
    };
    let meta = tokio::fs::metadata(&host)
        .await
        .map_err(|_| anyhow::anyhow!("File does not exist."))?;
    anyhow::ensure!(
        !meta.is_dir(),
        "Illegal operation on a directory: {}",
        vfs.display()
    );
    let bytes = tokio::fs::read(&host).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn write_located(
    location: Located,
    vfs: &Path,
    content: &str,
) -> anyhow::Result<Written> {
    let Located::Host { path: host, mode } = location else {
        anyhow::bail!("{}: outside every mount", vfs.display());
    };
    anyhow::ensure!(
        mode == MountMode::ReadWrite,
        "{}: read-only mount",
        vfs.display()
    );
    let existing = tokio::fs::metadata(&host).await.ok();
    if let Some(meta) = &existing {
        anyhow::ensure!(
            !meta.is_dir(),
            "Illegal operation on a directory: {}",
            vfs.display()
        );
    }
    if let Some(parent) = host.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&host, content).await?;
    Ok(if existing.is_some() {
        Written::Updated
    } else {
        Written::Created
    })
}
