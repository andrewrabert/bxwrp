use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

mod backend;
mod bridge;
mod cli;
mod config;
mod docs;
mod filter;
mod host;
mod mcp;
mod template;
mod view;

use crate::bridge::{BRIDGE_ENV, shim};
use crate::cli::{BASHKIT_SESSION_ENV, BashkitTool, Cli, ConfigAction, Mode, Options};
use crate::config::{Config, Host, ToolName, normalize_path};
use crate::docs::Topic;
use crate::host::{ScriptInput, ScriptOutput};

const APP_NAME: &str = env!("CARGO_CRATE_NAME");
const APP_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), env!("VERSION_SUFFIX"));

const SH: &str = "sh";

const BASH: &str = "bash";

const SHELLS: [&str; 2] = [SH, BASH];

enum Target {
    Mcp,
    Invoke { arg0: String, args: Vec<String> },
    StdinScript { arg0: String },
}

fn install_log_subscriber() {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::WARN)
        .try_init();
}

fn validate_config(host: Host, overlay: Config) -> anyhow::Result<()> {
    anyhow::ensure!(
        !host.paths().is_empty(),
        "this run names no config file to validate"
    );
    let paths = host.paths().to_vec();
    host.resolve(overlay)?;
    for path in paths {
        println!("{}: ok", path.display());
    }
    Ok(())
}

struct BridgeMain {
    socket: PathBuf,
}

impl BridgeMain {
    fn detect() -> Option<Self> {
        let socket = std::env::var_os(BRIDGE_ENV)?;
        Some(Self {
            socket: PathBuf::from(socket),
        })
    }

    fn main(self) -> anyhow::Result<()> {
        let mut argv = std::env::args_os();
        let argv0 = argv.next().unwrap_or_default();
        let name = Path::new(&argv0)
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let tool = ToolName::try_from(name).map_err(|error| anyhow::anyhow!("bxwrp: {error}"))?;
        let exit_code = shim(&self.socket, &tool, argv.collect())?;
        std::process::exit(exit_code)
    }
}

struct ShellMain {
    shell: &'static str,
    args: Vec<String>,
}

impl ShellMain {
    fn detect() -> Option<Self> {
        let mut argv = std::env::args_os();
        let argv0 = PathBuf::from(argv.next()?);
        let name = argv0.file_name()?.to_str()?;
        let shell = SHELLS.into_iter().find(|shell| {
            name.strip_suffix(shell)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('-'))
        })?;
        Some(Self {
            shell,
            args: argv.map(|arg| arg.to_string_lossy().into_owned()).collect(),
        })
    }

    fn main(self) -> anyhow::Result<()> {
        let host = Host::load(&[])?;
        install_log_subscriber();
        let settings = host.resolve(Config::default())?;
        let session = session_path(std::env::var_os(BASHKIT_SESSION_ENV).map(PathBuf::from))?;
        let target = if self.args.is_empty() {
            stdin_script_target(self.shell)?
        } else {
            Target::Invoke {
                arg0: self.shell.to_string(),
                args: self.args,
            }
        };
        run(target, settings, session)
    }
}

struct CliMain;

impl CliMain {
    fn main() -> anyhow::Result<()> {
        let cli = Cli::read();
        match cli.mode {
            Mode::Bashkit { tool } => bashkit_main(tool, cli.options),
            Mode::Config { action } => config_main(action, cli.options),
            Mode::Exec { args } => shell_main(Some(args), cli.options),
            Mode::Mcp => shell_main(None, cli.options),
            Mode::Docs { topic } => {
                match topic {
                    None => print!("{}", Topic::listing()),
                    Some(topic) => print!("{}", topic.text()?),
                }
                Ok(())
            }
        }
    }
}

fn main() -> anyhow::Result<()> {
    if let Some(bridge) = BridgeMain::detect() {
        bridge.main()
    } else if let Some(shell) = ShellMain::detect() {
        shell.main()
    } else {
        CliMain::main()
    }
}

fn config_main(action: ConfigAction, options: Options) -> anyhow::Result<()> {
    match action {
        ConfigAction::Export => {
            let host = Host::load(&options.config)?;
            install_log_subscriber();
            print!("{}", host.merge(options.into_config()?).render()?);
            Ok(())
        }
        ConfigAction::Schema => {
            println!("{}", Config::json_schema()?);
            Ok(())
        }
        ConfigAction::Validate => {
            let host = Host::load(&options.config)?;
            install_log_subscriber();
            validate_config(host, options.into_config()?)
        }
    }
}

fn shell_main(exec: Option<Vec<String>>, mut options: Options) -> anyhow::Result<()> {
    let host = Host::load(&options.config)?;
    install_log_subscriber();
    let session = session_path(options.bashkit_session.take())?;
    let overlay = options.into_config()?;
    let settings = host.resolve(overlay)?;
    let target = match exec {
        None => Target::Mcp,
        Some(mut command) => {
            if command.is_empty() {
                stdin_script_target(SH)?
            } else {
                let arg0 = command.remove(0);
                Target::Invoke {
                    arg0,
                    args: command,
                }
            }
        }
    };
    run(target, settings, session)
}

fn bashkit_main(tool: BashkitTool, mut options: Options) -> anyhow::Result<()> {
    if let BashkitTool::Bash { .. } = tool {
        let target = stdin_script_target(BASH)?;
        let host = Host::load(&options.config)?;
        install_log_subscriber();
        let session = session_path(options.bashkit_session.take())?;
        let settings = host.resolve(options.into_config()?)?;
        return run(target, settings, session);
    }
    let content = match &tool {
        BashkitTool::Write { .. } => Some(stdin_text("write")?),
        _ => None,
    };
    let host = Host::load(&options.config)?;
    install_log_subscriber();
    let session = session_path(options.bashkit_session.take())?;
    let settings = host.resolve(options.into_config()?)?;
    let resolve = |path: &str| normalize_path(&settings.cwd().join(path));
    tokio::runtime::Runtime::new()?.block_on(async {
        let sandbox = backend::new(&settings, session).await?;
        match tool {
            BashkitTool::Bash { .. } => Ok(()),
            BashkitTool::Read {
                offset,
                limit,
                file_path,
            } => {
                let text = sandbox.read_text(&resolve(&file_path)).await?;
                let mut stdout = std::io::stdout().lock();
                if offset.get() == 1 && limit.is_none() {
                    stdout.write_all(text.as_bytes())?;
                } else {
                    let skip = usize::try_from(offset.get() - 1).unwrap_or(usize::MAX);
                    let take = limit.map_or(usize::MAX, |limit| {
                        usize::try_from(limit).unwrap_or(usize::MAX)
                    });
                    for line in text.lines().skip(skip).take(take) {
                        writeln!(stdout, "{line}")?;
                    }
                }
                Ok(())
            }
            BashkitTool::Write { file_path } => {
                sandbox
                    .write_text(&resolve(&file_path), &content.unwrap_or_default())
                    .await?;
                Ok(())
            }
            BashkitTool::Edit {
                old,
                new,
                replace_all,
                file_path,
            } => {
                anyhow::ensure!(old != new, "edit: --old and --new are the same");
                let path = resolve(&file_path);
                let text = sandbox.read_text(&path).await?;
                let count = text.matches(&old).count();
                anyhow::ensure!(count > 0, "edit: --old not found in {}", path.display());
                anyhow::ensure!(
                    replace_all || count == 1,
                    "edit: --old occurs {count} times in {}; pass --replace-all",
                    path.display()
                );
                sandbox.write_text(&path, &text.replace(&old, &new)).await?;
                Ok(())
            }
        }
    })
}

fn stdin_text(tool: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        !std::io::stdin().is_terminal(),
        "bashkit {tool}: pipe input on stdin"
    );
    let bytes = match read_stdin()? {
        ScriptInput::Closed => Vec::new(),
        ScriptInput::Bytes(bytes) => bytes,
    };
    String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("bashkit {tool}: stdin is not valid UTF-8"))
}

fn session_path(path: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    Ok(path.map(std::path::absolute).transpose()?)
}

fn stdin_script_target(arg0: &str) -> anyhow::Result<Target> {
    anyhow::ensure!(
        !std::io::stdin().is_terminal(),
        "exec: pass a command or pipe a script"
    );
    Ok(Target::StdinScript {
        arg0: arg0.to_string(),
    })
}

fn read_stdin() -> std::io::Result<ScriptInput> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;

    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Ok(ScriptInput::Closed);
    }
    let metadata = std::fs::File::from(stdin.as_fd().try_clone_to_owned()?).metadata()?;
    if metadata.file_type().is_socket() {
        return Ok(ScriptInput::Closed);
    }
    let mut bytes = Vec::new();
    stdin.lock().read_to_end(&mut bytes)?;
    Ok(ScriptInput::Bytes(bytes))
}

fn run(target: Target, settings: config::Settings, session: Option<PathBuf>) -> anyhow::Result<()> {
    let invocation = match target {
        Target::Mcp => None,
        Target::StdinScript { arg0 } => {
            let bytes = match read_stdin()? {
                ScriptInput::Closed => Vec::new(),
                ScriptInput::Bytes(bytes) => bytes,
            };
            let script = String::from_utf8(bytes)
                .map_err(|_| anyhow::anyhow!("exec: script on stdin is not valid UTF-8"))?;
            Some((script, arg0, Vec::new(), false))
        }
        Target::Invoke { arg0, args } => Some((r#""$0" "$@""#.to_string(), arg0, args, true)),
    };
    let stdin = match &invocation {
        Some((_, _, _, true)) => read_stdin()?,
        _ => ScriptInput::Closed,
    };
    let limit = settings.max_output_bytes();
    let result = tokio::runtime::Runtime::new()?.block_on(async {
        let sandbox = backend::new(&settings, session).await?;
        if let Some((script, arg0, args, _)) = invocation {
            Ok::<_, anyhow::Error>(Some(
                sandbox
                    .exec_script(&script, &arg0, args, stdin, ScriptOutput::Inherit(limit))
                    .await?,
            ))
        } else {
            mcp::serve(sandbox, settings).await?;
            Ok(None)
        }
    })?;
    let Some(result) = result else {
        return Ok(());
    };
    let truncated: Vec<&str> = [
        ("stdout", result.stdout_truncated),
        ("stderr", result.stderr_truncated),
    ]
    .into_iter()
    .filter_map(|(stream, truncated)| truncated.then_some(stream))
    .collect();
    if !truncated.is_empty() {
        writeln!(
            std::io::stderr(),
            "bxwrp: {} truncated to {limit} bytes",
            truncated.join(" and ")
        )?;
    }
    if result.exit_code != 0 {
        std::process::exit(result.exit_code);
    }
    Ok(())
}
