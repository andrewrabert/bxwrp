use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Mutex;

use crate::host_tool::HostTool;
use crate::mount::{FilterFs, MountTable, SingleFile};

mod host_tool;
mod mount;
mod spec;

pub use self::spec::{
    ExecOutput, HostCommand, Http, Layer, Mode, Output, PathFilter, Source, Spec, Tool, Written,
};

const COMMAND_NOT_FOUND_EXIT_CODE: i32 = 127;

fn filtered(
    fs: Arc<dyn bashkit::FileSystem>,
    filter: Option<&Arc<dyn PathFilter>>,
) -> Arc<dyn bashkit::FileSystem> {
    match filter {
        Some(filter) => Arc::new(FilterFs::new(fs, Arc::clone(filter))),
        None => fs,
    }
}

async fn real_fs(host: &Path, mode: Mode) -> anyhow::Result<Arc<dyn bashkit::FileSystem>> {
    let mode = match mode {
        Mode::ReadOnly => bashkit::RealFsMode::ReadOnly,
        Mode::ReadWrite => bashkit::RealFsMode::ReadWrite,
    };
    let real = bashkit::RealFs::open(host, mode).await?;
    Ok(Arc::new(bashkit::PosixFs::new(real)))
}

fn view(path: &Path) -> impl Fn() -> String + use<> {
    let path = path.to_path_buf();
    move || format!("view of {}", path.display())
}

fn memory_targets(spec: &Spec) -> Vec<PathBuf> {
    spec.layers
        .iter()
        .filter(|layer| {
            matches!(
                layer.source,
                Source::Memory {
                    mode: Mode::ReadWrite
                }
            )
        })
        .map(|layer| layer.target.clone())
        .collect()
}

async fn mkdir_missing(
    memory: &Arc<dyn bashkit::FileSystem>,
    targets: &[PathBuf],
) -> anyhow::Result<()> {
    for target in targets {
        if !memory.exists(target).await.with_context(view(target))? {
            memory
                .mkdir(target, true)
                .await
                .with_context(view(target))?;
        }
    }
    Ok(())
}

async fn build_layers(
    spec: &Spec,
    memory: &Arc<dyn bashkit::FileSystem>,
) -> anyhow::Result<Vec<mount::Layer>> {
    let readonly: Arc<dyn bashkit::FileSystem> =
        Arc::new(bashkit::ReadOnlyFs::new(Arc::clone(memory)));
    let mut layers: Vec<mount::Layer> = Vec::new();
    for layer in &spec.layers {
        let target = &layer.target;
        let applied = |source: &'static str| {
            let target = target.clone();
            move || format!("{source} at {}", target.display())
        };
        layers.push(match &layer.source {
            Source::Remove => mount::Layer::removed(target),
            Source::Memory { mode } => match mode {
                Mode::ReadOnly => mount::Layer::shared(target, Arc::clone(&readonly)),
                Mode::ReadWrite => mount::Layer::shared(target, Arc::clone(memory)),
            },
            Source::HostDir { host, mode } => {
                let real = real_fs(host, *mode)
                    .await
                    .with_context(applied("mount of a host directory"))?;
                mount::Layer::mounted(target, filtered(real, layer.filter.as_ref()))
            }
            Source::HostFile { host, mode } => {
                let parent = host
                    .parent()
                    .with_context(applied("mount of a host file"))?
                    .to_path_buf();
                let name = Path::new(
                    host.file_name()
                        .with_context(applied("mount of a host file"))?,
                );
                let real = real_fs(&parent, *mode)
                    .await
                    .with_context(applied("mount of a host file"))?;
                mount::Layer::mounted(target, Arc::new(SingleFile::new(real, name)))
            }
        });
    }
    Ok(layers)
}

struct NotFound {
    name: String,
    suffix: Arc<str>,
}

#[bashkit::async_trait]
impl bashkit::Builtin for NotFound {
    async fn execute(
        &self,
        _ctx: bashkit::BuiltinContext<'_>,
    ) -> bashkit::Result<bashkit::ExecResult> {
        Ok(bashkit::ExecResult::err(
            format!("bash: {}: command not found\n{}", self.name, self.suffix),
            COMMAND_NOT_FOUND_EXIT_CODE,
        ))
    }
}

struct NotFoundResolver {
    suffix: Arc<str>,
}

impl bashkit::CommandResolver for NotFoundResolver {
    fn resolve(&self, name: &str) -> Option<Arc<dyn bashkit::Builtin>> {
        Some(Arc::new(NotFound {
            name: name.to_string(),
            suffix: Arc::clone(&self.suffix),
        }))
    }
}

fn not_found_suffix(spec: &Spec) -> String {
    let message = spec.command_not_found.trim_end();
    if message.is_empty() {
        String::new()
    } else {
        format!("{message}\n")
    }
}

fn network(http: Http) -> Option<bashkit::NetworkAllowlist> {
    match http {
        Http::Disabled => None,
        Http::NoHosts => Some(bashkit::NetworkAllowlist::new().block_private_ips(true)),
        Http::PublicHosts => Some(bashkit::NetworkAllowlist::allow_all().block_private_ips(true)),
    }
}

const BUILD_ONLY_ENV: [&str; 1] = ["BASHKIT_ALLOW_INPROCESS_SQLITE"];

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn session_parent(path: &Path) -> anyhow::Result<&Path> {
    let parent = path
        .parent()
        .with_context(|| format!("session {}", path.display()))?;
    anyhow::ensure!(
        parent.is_dir(),
        "session {}: parent directory does not exist",
        path.display()
    );
    Ok(parent)
}

fn lock_session(path: &Path) -> anyhow::Result<std::fs::File> {
    let context = || format!("session {}", path.display());
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(with_suffix(path, ".lock"))
        .with_context(context)?;
    lock.lock().with_context(context)?;
    session_parent(path)?;
    Ok(lock)
}

fn read_session(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(
                !meta.file_type().is_symlink(),
                "session {}: is a symlink",
                path.display()
            );
            Ok(Some(
                std::fs::read(path).with_context(|| format!("session {}", path.display()))?,
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("session {}", path.display())),
    }
}

fn write_session(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let context = || format!("session {}", path.display());
    let parent = session_parent(path)?;
    let tmp = with_suffix(path, ".tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(context)?;
    file.write_all(bytes).with_context(context)?;
    file.sync_all().with_context(context)?;
    drop(file);
    std::fs::rename(&tmp, path).with_context(context)?;
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .with_context(context)?;
    Ok(())
}

pub struct Bashkit {
    bash: Mutex<bashkit::Bash>,
    fs: Arc<dyn bashkit::FileSystem>,
    memory: Arc<dyn bashkit::FileSystem>,
    memory_targets: Vec<PathBuf>,
    env: Vec<(String, String)>,
    session: Option<PathBuf>,
    session_guard: Mutex<()>,
}

impl Bashkit {
    /// # Errors
    ///
    /// Fails when the view cannot be built from the spec's layers or the
    /// execution profile is rejected.
    pub async fn new(spec: Spec) -> anyhow::Result<Self> {
        let memory: Arc<dyn bashkit::FileSystem> = Arc::new(bashkit::InMemoryFs::new());
        if !memory
            .exists(&spec.cwd)
            .await
            .with_context(view(&spec.cwd))?
        {
            memory
                .mkdir(&spec.cwd, true)
                .await
                .with_context(view(&spec.cwd))?;
        }
        let memory_targets = memory_targets(&spec);
        mkdir_missing(&memory, &memory_targets).await?;

        let layers = build_layers(&spec, &memory).await?;
        let table: Arc<dyn bashkit::FileSystem> =
            Arc::new(MountTable::new(Arc::clone(&memory), layers));
        let table = filtered(table, spec.filter.as_ref());

        let interactive =
            bashkit::ExecutionProfile::named(bashkit::ExecutionProfileName::Interactive);
        let limits = interactive
            .execution_limits()
            .clone()
            .max_aggregate_input_bytes(spec.max_input_bytes)
            .max_stdout_bytes(spec.max_output_bytes)
            .max_stderr_bytes(spec.max_output_bytes)
            .max_work_units(u64::MAX);
        let profile =
            bashkit::ExecutionProfile::builder(bashkit::ExecutionProfileName::Interactive)
                .execution_limits(limits)
                .build()?;
        let mut builder = bashkit::Bash::builder()
            .profile(profile)
            .hostname(spec.hostname.as_str())
            .username(spec.username.as_str())
            .cwd(spec.cwd.clone())
            .fs(table)
            .rootfs(false);
        for (key, value) in &spec.env {
            builder = builder.env(key.as_str(), value.as_str());
        }
        for tool in &spec.host_tools {
            let host_tool = HostTool::new(tool.name.clone(), tool.command.clone());
            builder = builder.command(tool.name.as_str(), host_tool);
        }
        if let Some(network) = network(spec.http) {
            builder = builder.network(network);
        }
        builder = builder.command_resolver(Arc::new(NotFoundResolver {
            suffix: not_found_suffix(&spec).into(),
        }));
        builder = builder.cpython();
        builder = builder.sqlite().env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1");
        builder = builder.typescript();
        let mut bash = builder.build();

        let mut state = bash.shell_state();
        state.env.clear();
        for (key, value) in &spec.env {
            state.env.insert(key.clone(), value.clone());
        }
        for key in BUILD_ONLY_ENV {
            state.variables.remove(key);
        }
        bash.restore_shell_state(&state);

        let fs = bash.fs();
        Ok(Self {
            bash: Mutex::new(bash),
            fs,
            memory,
            memory_targets,
            env: spec.env,
            session: spec.session,
            session_guard: Mutex::new(()),
        })
    }

    /// Normal setup on top of a restored snapshot, keeping its env and cwd.
    async fn resume(&self, bash: &mut bashkit::Bash, snapshot: &[u8]) -> anyhow::Result<()> {
        bash.restore_snapshot(snapshot)?;
        mkdir_missing(&self.memory, &self.memory_targets).await?;
        for (key, value) in &self.env {
            bash.set_env(key, value);
        }
        let mut state = bash.shell_state();
        for key in BUILD_ONLY_ENV {
            state.variables.remove(key);
        }
        bash.restore_shell_state(&state);
        Ok(())
    }

    async fn session<T>(&self, op: impl AsyncFnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let Some(path) = &self.session else {
            return op().await;
        };
        let _guard = self.session_guard.lock().await;
        let lock = {
            let path = path.clone();
            tokio::task::spawn_blocking(move || lock_session(&path)).await??
        };
        let snapshot = {
            let path = path.clone();
            tokio::task::spawn_blocking(move || read_session(&path)).await??
        };
        if let Some(snapshot) = snapshot {
            self.resume(&mut *self.bash.lock().await, &snapshot).await?;
        }
        let result = op().await?;
        let bytes = self.bash.lock().await.snapshot()?;
        let path = path.clone();
        // The blocking task owns the lock so a cancelled caller cannot release it mid-write.
        tokio::task::spawn_blocking(move || {
            let written = write_session(&path, &bytes);
            drop(lock);
            written
        })
        .await??;
        Ok(result)
    }

    async fn run_script(
        &self,
        script: &str,
        arg0: &str,
        positional: Vec<String>,
        stdin: Option<Vec<u8>>,
        output: Output,
    ) -> anyhow::Result<bashkit::ExecResult> {
        let mut options = bashkit::ExecOptions::new()
            .arg0(arg0)
            .positional(positional);
        if let Some(stdin) = stdin {
            options = options.stdin(stdin);
        }
        let mut bash = self.bash.lock().await;
        let execution = bash.execute(script).options(options);
        match output {
            Output::Capture(capture) => Ok(execution.capture(capture).await?),
            Output::Inherit => {
                let mut stdout = tokio::io::stdout();
                let mut stderr = tokio::io::stderr();
                let result = execution.stdout(&mut stdout).stderr(&mut stderr).await;
                stdout.flush().await?;
                stderr.flush().await?;
                Ok(result?)
            }
        }
    }

    fn path(&self, path: &Path) -> BashkitPath {
        BashkitPath {
            fs: Arc::clone(&self.fs),
            path: bashkit::normalize_path(path),
        }
    }

    /// # Errors
    ///
    /// Fails when the session cannot be resumed or saved, or the script
    /// cannot be run or its output written; a script's own failure is its exit code.
    pub async fn exec_script(
        &self,
        script: &str,
        arg0: &str,
        positional: Vec<String>,
        stdin: Option<Vec<u8>>,
        output: Output,
    ) -> anyhow::Result<ExecOutput> {
        let result = self
            .session(async || {
                self.run_script(script, arg0, positional, stdin, output)
                    .await
            })
            .await?;
        Ok(ExecOutput {
            stdout: result.stdout.into_bytes(),
            stderr: result.stderr.into_bytes(),
            exit_code: result.exit_code,
            stdout_truncated: result.stdout_truncated,
            stderr_truncated: result.stderr_truncated,
        })
    }

    /// # Errors
    ///
    /// Fails when the path is not a file or the session cannot be resumed or saved.
    pub async fn read_text(&self, path: &Path) -> anyhow::Result<String> {
        let path = self.path(path);
        self.session(async || path.read_text().await).await
    }

    /// # Errors
    ///
    /// Fails when the path is a directory, its parent cannot be created, or the
    /// session cannot be resumed or saved.
    pub async fn write_text(&self, path: &Path, content: &str) -> anyhow::Result<Written> {
        let path = self.path(path);
        self.session(async || {
            let existed = path.exists().await?;
            path.parent().mkdir_parents().await?;
            path.write_text(content).await?;
            Ok(if existed {
                Written::Updated
            } else {
                Written::Created
            })
        })
        .await
    }
}

struct BashkitPath {
    fs: Arc<dyn bashkit::FileSystem>,
    path: PathBuf,
}

impl BashkitPath {
    fn parent(&self) -> Self {
        Self {
            fs: Arc::clone(&self.fs),
            path: self.path.parent().unwrap_or(&self.path).to_path_buf(),
        }
    }

    async fn exists(&self) -> anyhow::Result<bool> {
        Ok(self.fs.exists(&self.path).await?)
    }

    async fn read_text(&self) -> anyhow::Result<String> {
        self.require_file().await?;
        let bytes = self.fs.read_file(&self.path).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn write_text(&self, content: &str) -> anyhow::Result<()> {
        if matches!(self.kind().await?, Kind::Directory) {
            anyhow::bail!("Illegal operation on a directory: {}", self.path.display());
        }
        Ok(self.fs.write_file(&self.path, content.as_bytes()).await?)
    }

    async fn mkdir_parents(&self) -> anyhow::Result<()> {
        Ok(self.fs.mkdir(&self.path, true).await?)
    }

    async fn kind(&self) -> anyhow::Result<Kind> {
        if !self.exists().await? {
            return Ok(Kind::Missing);
        }
        let meta = self.fs.stat(&self.path).await?;
        Ok(if meta.file_type.is_file() {
            Kind::File
        } else {
            Kind::Directory
        })
    }

    async fn require_file(&self) -> anyhow::Result<()> {
        match self.kind().await? {
            Kind::Missing => anyhow::bail!("File does not exist."),
            Kind::Directory => {
                anyhow::bail!("Illegal operation on a directory: {}", self.path.display())
            }
            Kind::File => Ok(()),
        }
    }
}

enum Kind {
    Missing,
    File,
    Directory,
}
