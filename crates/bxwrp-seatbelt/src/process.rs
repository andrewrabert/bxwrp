use std::process::Stdio;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::Command;

const FAILURE_EXIT_CODE: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Collect up to this many bytes of each stream.
    Capture(usize),
    /// Write up to this many bytes of each stream to this process's own.
    Inherit(usize),
}

/// How a sandboxed sandbox-exec run ended.
pub struct Outcome {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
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

pub async fn run(
    mut command: Command,
    stdin: Option<Vec<u8>>,
    output: Output,
) -> std::io::Result<Outcome> {
    command
        .kill_on_drop(true)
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
        Output::Capture(limit) => (limit, Box::new(&mut stdout), Box::new(&mut stderr)),
        Output::Inherit(limit) => (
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
    Ok(Outcome {
        stdout,
        stderr,
        exit_code: status.code().unwrap_or(FAILURE_EXIT_CODE),
        stdout_truncated,
        stderr_truncated,
    })
}
