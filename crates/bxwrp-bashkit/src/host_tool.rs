use std::process::Stdio;

use bashkit::{CommandContext, CommandInput, CommandOutput, CommandStatus, async_trait};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::Command;

use crate::HostCommand;

const FAILURE_EXIT_CODE: i32 = 1;

pub struct HostTool {
    name: String,
    executable: HostCommand,
}

impl HostTool {
    #[must_use]
    pub const fn new(name: String, executable: HostCommand) -> Self {
        Self { name, executable }
    }
}

impl HostCommand {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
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
}

enum Delivery {
    Sent,
    ReaderClosed,
}

/// A closed reader ends the stream as in a shell pipeline; other errors propagate.
fn delivery(written: bashkit::Result<()>) -> bashkit::Result<Delivery> {
    match written {
        Ok(()) => Ok(Delivery::Sent),
        Err(bashkit::Error::Io(error)) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            Ok(Delivery::ReaderClosed)
        }
        Err(error) => Err(error),
    }
}

/// Stops early when the child closes its stdin; dropping the pipe is its EOF.
async fn feed(input: CommandInput, mut pipe: impl AsyncWrite + Unpin) -> bashkit::Result<()> {
    while let Some(chunk) = input.read_chunk().await? {
        match pipe.write_all(&chunk).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(bashkit::Error::Io(error)),
        }
    }
    match pipe.shutdown().await {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(bashkit::Error::Io(error))
        }
        _ => Ok(()),
    }
}

/// Stops when the reader closes; dropping the pipe sends the child SIGPIPE.
async fn relay(mut pipe: impl AsyncRead + Unpin, output: CommandOutput) -> bashkit::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        let read = match pipe.read(&mut chunk).await {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(bashkit::Error::Io(error)),
        };
        match delivery(output.write_all(&chunk[..read]).await)? {
            Delivery::Sent => {}
            Delivery::ReaderClosed => return Ok(()),
        }
    }
}

#[async_trait]
impl bashkit::Command for HostTool {
    async fn execute(&self, ctx: CommandContext<'_>) -> bashkit::Result<CommandStatus> {
        let mut command = self.executable.command();
        command
            .args(ctx.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = format!("bxwrp: {}: {error}\n", self.name);
                delivery(ctx.stderr.write_all(message.as_bytes()).await)?;
                return Ok(CommandStatus::with_code(FAILURE_EXIT_CODE));
            }
        };
        let (Some(pipe), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            unreachable!("every child stream is piped");
        };
        let input = ctx.stdin;
        // An exited child reads no more input, so stop waiting on upstream.
        let wait = async {
            let fed = tokio::select! {
                status = child.wait() => return status.map_err(bashkit::Error::Io),
                fed = feed(input, pipe) => fed,
            };
            fed?;
            child.wait().await.map_err(bashkit::Error::Io)
        };
        let (status, (), ()) =
            tokio::try_join!(wait, relay(stdout, ctx.stdout), relay(stderr, ctx.stderr),)?;
        Ok(CommandStatus::with_code(
            status.code().unwrap_or(FAILURE_EXIT_CODE),
        ))
    }
}
