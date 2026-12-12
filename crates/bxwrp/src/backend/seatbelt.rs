use std::path::{Path, PathBuf};

use anyhow::Context as _;
use async_trait::async_trait;
use bxwrp_seatbelt::{Filter as Paths, Launch, Operation, Profile, Rule};

use super::Backend;
use crate::bridge::{BRIDGE_ENV, Bridge};
use crate::config::{Http, MountMode, Sandbox, Source};
use crate::host::{
    HostOutput, Located, ScriptInput, ScriptOutput, Written, read_located, write_located,
};
use crate::view::{
    Entry, Filter, HostDir, Served, View, Visibility, entry_of, judge, own_fate, scratch_dir, shape,
};

const SHELL: &str = "/bin/bash";

const DEFAULT_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

const SYSTEM_READ: &[&str] = &[
    "/Applications",
    "/Library",
    "/System",
    "/bin",
    "/opt",
    "/private/etc",
    "/private/var/db",
    "/private/var/select",
    "/sbin",
    "/usr",
];

pub struct Seatbelt {
    view: View,
    global: Filter,
    base: Vec<Rule>,
    tail: Vec<Rule>,
    env: Vec<(String, String)>,
    search_path: String,
    cwd: PathBuf,
    tmp: tempfile::TempDir,
    shim: tempfile::TempDir,
    bridge: Bridge,
}

fn preamble() -> Vec<Rule> {
    use Operation::{
        FileIoctl, FileRead, FileReadMetadata, FileWriteData, IpcPosixShm, MachLookup,
        MachTaskName, ProcessExec, ProcessFork, ProcessInfo, Signal, SysctlRead,
    };

    let literal = |path: &str| Paths::Literal(PathBuf::from(path));
    vec![
        Rule::deny(vec![Operation::Default], vec![]),
        Rule::allow(vec![ProcessExec, ProcessFork, ProcessInfo, Signal], vec![]),
        Rule::allow(vec![SysctlRead], vec![]),
        Rule::allow(vec![MachLookup, MachTaskName], vec![]),
        Rule::allow(vec![IpcPosixShm], vec![]),
        Rule::allow(vec![FileReadMetadata], vec![]),
        Rule::allow(vec![FileRead], vec![literal("/")]),
        Rule::allow(
            vec![FileWriteData],
            vec![literal("/dev/null"), literal("/dev/tty")],
        ),
        Rule::allow(
            vec![FileIoctl],
            vec![literal("/dev/dtracehelper"), literal("/dev/tty")],
        ),
    ]
}

fn paths(entry: Entry, path: &Path) -> Vec<Paths> {
    vec![match entry {
        Entry::Dir => Paths::Subpath(path.to_path_buf()),
        Entry::File => Paths::Literal(path.to_path_buf()),
    }]
}

fn allow_read(rules: &mut Vec<Rule>, entry: Entry, path: &Path) {
    rules.push(Rule::allow(vec![Operation::FileRead], paths(entry, path)));
    rules.push(Rule::deny(vec![Operation::FileWrite], paths(entry, path)));
}

fn allow_write(rules: &mut Vec<Rule>, entry: Entry, path: &Path) {
    rules.push(Rule::allow(
        vec![
            Operation::FileRead,
            Operation::FileWrite,
            Operation::FileIoctl,
        ],
        paths(entry, path),
    ));
}

fn allow(rules: &mut Vec<Rule>, mode: MountMode, entry: Entry, path: &Path) {
    match mode {
        MountMode::ReadOnly => allow_read(rules, entry, path),
        MountMode::ReadWrite => allow_write(rules, entry, path),
    }
}

fn deny(rules: &mut Vec<Rule>, entry: Entry, path: &Path) {
    rules.push(Rule::deny(
        vec![Operation::FileRead, Operation::FileWrite],
        paths(entry, path),
    ));
}

fn resolve(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn ensure_identity(target: &Path, host: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        resolve(target) == host,
        "the seatbelt backend cannot remap paths: {} cannot be served at {}, \
         so drop the vfs path or set it to the host path",
        host.display(),
        target.display()
    );
    Ok(())
}

impl Seatbelt {
    pub fn new(sandbox: &Sandbox) -> anyhow::Result<Self> {
        let tmp = scratch_dir()?;
        let shim = scratch_dir()?;
        let mut view = View::default();

        for layer in &sandbox.layers {
            let served = match &layer.source {
                Source::HostDir { host, mode } => {
                    ensure_identity(&layer.target, host)?;
                    Served::Dir {
                        host: HostDir::Existing(host.clone()),
                        mode: *mode,
                    }
                }
                Source::HostFile { host, mode } => {
                    ensure_identity(&layer.target, host)?;
                    Served::File {
                        host: host.clone(),
                        mode: *mode,
                    }
                }
                Source::Memory { .. } => anyhow::bail!(
                    "the seatbelt backend has no memory mounts: give the mount at {} a host path",
                    layer.target.display()
                ),
                Source::Remove => Served::Removed {
                    shadowed: view.shown(None, &layer.target),
                },
            };
            view.push(layer.target.clone(), served, Filter::of_layer(layer));
        }

        let executable = std::env::current_exe().context("the bxwrp executable")?;
        for name in sandbox.host_tools.keys() {
            std::os::unix::fs::symlink(&executable, shim.path().join(name.as_ref()))
                .with_context(|| format!("the {} shim", name.as_ref()))?;
        }

        let mut base = preamble();
        for path in SYSTEM_READ {
            allow_read(&mut base, Entry::Dir, Path::new(path));
        }
        allow_write(&mut base, Entry::Dir, Path::new("/dev"));

        let mut env: Vec<(String, String)> = Vec::new();
        let mut path = None;
        for (name, value) in &sandbox.env {
            if name == "PATH" {
                path = Some(value.clone());
                continue;
            }
            env.push((name.clone(), value.clone()));
        }

        if matches!(view.locate(None, &sandbox.cwd), Located::Unmapped) {
            tracing::warn!("{}: cwd is under no mount", sandbox.cwd.display());
        }
        anyhow::ensure!(
            sandbox.cwd.is_dir(),
            "{}: cwd is not a directory on this host, and the seatbelt \
             backend cannot make one",
            sandbox.cwd.display()
        );

        let network = vec![Operation::Network];
        let tail = vec![
            Rule::allow(
                vec![Operation::FileRead],
                paths(Entry::File, &resolve(&executable)),
            ),
            match sandbox.http {
                Http::Enabled => Rule::allow(network, vec![]),
                Http::Disabled | Http::Unset => Rule::deny(network, vec![]),
            },
        ];

        Ok(Self {
            view,
            global: Filter::of_view(sandbox),
            base,
            tail,
            env,
            search_path: path.unwrap_or_else(|| String::from(DEFAULT_PATH)),
            cwd: resolve(&sandbox.cwd),
            tmp,
            shim,
            bridge: Bridge::listen(sandbox.host_tools.clone())?,
        })
    }

    /// The host is walked on every run so filters see the files as they are now.
    fn profile(&self) -> Profile {
        let mut rules = self.base.clone();
        allow_write(&mut rules, Entry::Dir, &resolve(self.tmp.path()));
        for layer in &self.view.layers {
            match &layer.served {
                Served::Dir { host, mode } => {
                    allow(&mut rules, *mode, Entry::Dir, host.path());
                    if let Filter::By(_) = &layer.filter {
                        shape(
                            |rel, entry| own_fate(&layer.filter, rel, entry),
                            host.path(),
                            host.path(),
                            &mut |entry, path| deny(&mut rules, entry, path),
                        );
                    }
                }
                Served::File { host, mode } => allow(&mut rules, *mode, Entry::File, host),
                Served::Removed { .. } => deny(&mut rules, Entry::Dir, &resolve(&layer.target)),
            }
        }
        if let Filter::By(_) = &self.global {
            for layer in &self.view.layers {
                if let Served::Dir { host, .. } = &layer.served {
                    shape(
                        |rel, entry| judge(&layer.filter, &self.global, &layer.target, rel, entry),
                        host.path(),
                        host.path(),
                        &mut |entry, path| deny(&mut rules, entry, path),
                    );
                }
            }
        }
        rules.push(Rule::allow(
            vec![Operation::FileRead],
            paths(Entry::Dir, &resolve(self.shim.path())),
        ));
        rules.extend(self.tail.iter().cloned());
        rules.push(Rule::allow(
            vec![Operation::NetworkOutbound],
            paths(Entry::File, &resolve(&self.bridge.socket())),
        ));
        Profile { rules }
    }

    fn locate(&self, vfs: &Path) -> Located {
        match self.view.locate(None, vfs) {
            Located::Host { path, mode } => match self.global.visibility(vfs, entry_of(&path)) {
                Visibility::Shown => Located::Host { path, mode },
                Visibility::Hidden => Located::Unmapped,
            },
            Located::Unmapped => Located::Unmapped,
        }
    }
}

#[async_trait]
impl Backend for Seatbelt {
    async fn exec_script(
        &self,
        script: &str,
        arg0: &str,
        positional: Vec<String>,
        stdin: ScriptInput,
        output: ScriptOutput,
    ) -> anyhow::Result<HostOutput> {
        let mut argv = vec![String::from("-c"), script.to_string(), arg0.to_string()];
        argv.extend(positional);
        let launch = Launch {
            profile: self.profile(),
            program: PathBuf::from(SHELL),
            args: argv,
            cwd: self.cwd.clone(),
            env: {
                let mut env = self.env.clone();
                env.push((
                    String::from("PATH"),
                    format!(
                        "{}:{}",
                        resolve(self.shim.path()).display(),
                        self.search_path
                    ),
                ));
                env.push((
                    String::from("TMPDIR"),
                    resolve(self.tmp.path()).to_string_lossy().into_owned(),
                ));
                env.push((
                    String::from(BRIDGE_ENV),
                    self.bridge.socket().to_string_lossy().into_owned(),
                ));
                env
            },
        };
        let output = match output {
            ScriptOutput::Capture(limit) => bxwrp_seatbelt::Output::Capture(limit),
            ScriptOutput::Inherit(limit) => bxwrp_seatbelt::Output::Inherit(limit),
        };
        let outcome = launch.run(stdin.into_bytes(), output).await?;
        Ok(HostOutput {
            stdout: outcome.stdout,
            stderr: outcome.stderr,
            exit_code: outcome.exit_code,
            stdout_truncated: outcome.stdout_truncated,
            stderr_truncated: outcome.stderr_truncated,
        })
    }

    async fn read_text(&self, path: &Path) -> anyhow::Result<String> {
        read_located(self.locate(path), path).await
    }

    async fn write_text(&self, path: &Path, content: &str) -> anyhow::Result<Written> {
        write_located(self.locate(path), path, content).await
    }
}
