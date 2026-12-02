use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use async_trait::async_trait;
use bxwrp_bwrap::{Access, Invocation, Op};

use super::Backend;
use crate::bridge::{BRIDGE_ENV, Bridge};
use crate::config::{Http, MountMode, Sandbox, Source};
use crate::host::{
    HostOutput, Located, ScriptInput, ScriptOutput, Written, read_located, write_located,
};
use crate::view::{
    Entry, Filter, Served, TMP, View, Visibility, entry_of, judge, own_fate, scratch_dir, shape,
};

const SHIM_DIR: &str = "/.bxwrp/bin";

const SHIM_EXE: &str = "/.bxwrp/bxwrp";

const BRIDGE_SOCKET: &str = "/run/bxwrp/bridge.sock";

const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

const SHELL: &str = "/bin/bash";

const SYSTEM_READ: &[&str] = &[
    "/bin",
    "/opt",
    "/usr",
    "/etc",
    "/lib",
    "/lib64",
    "/run/systemd/resolve",
];

pub struct Bwrap {
    head: Vec<Op>,
    view: View,
    global: Filter,
    tail: Vec<Op>,
    tmp: tempfile::TempDir,
    #[allow(dead_code)]
    scratch: Vec<tempfile::TempDir>,
    #[allow(dead_code)]
    bridge: Bridge,
}

const fn access(mode: MountMode) -> Access {
    match mode {
        MountMode::ReadOnly => Access::ReadOnly,
        MountMode::ReadWrite => Access::ReadWrite,
    }
}

fn bind(mode: MountMode, host: &Path, target: &Path) -> Op {
    Op::Bind {
        source: host.to_path_buf(),
        dest: target.to_path_buf(),
        access: access(mode),
    }
}

fn hide(entry: Entry, target: &Path) -> Op {
    match entry {
        Entry::Dir => Op::Tmpfs(target.to_path_buf()),
        Entry::File => bind(MountMode::ReadOnly, Path::new("/dev/null"), target),
    }
}

fn base(ops: &mut Vec<Op>) -> anyhow::Result<()> {
    ops.push(Op::Proc(PathBuf::from("/proc")));
    ops.push(Op::Dev(PathBuf::from("/dev")));
    ops.push(Op::Tmpfs(PathBuf::from("/tmp")));
    ops.push(Op::Tmpfs(PathBuf::from("/run")));
    ops.push(Op::Dir(PathBuf::from(format!(
        "/run/user/{}",
        rustix::process::getuid().as_raw()
    ))));
    let mut bound = BTreeSet::new();
    let mut links = Vec::new();
    for path in SYSTEM_READ {
        let path = Path::new(path);
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        let host = if meta.is_symlink() {
            let target = std::fs::canonicalize(path)
                .with_context(|| format!("{}: resolving the system path", path.display()))?;
            links.push((target.clone(), path.to_path_buf()));
            target
        } else {
            path.to_path_buf()
        };
        if bound.insert(host.clone()) {
            ops.push(bind(MountMode::ReadOnly, &host, &host));
        }
    }
    for (target, link) in links {
        ops.push(Op::Symlink { target, link });
    }
    Ok(())
}

impl Bwrap {
    pub fn new(sandbox: &Sandbox) -> anyhow::Result<Self> {
        let tmp = scratch_dir()?;
        let mut scratch = Vec::new();
        let mut view = View::default();
        let mut head = vec![Op::UnshareAll];
        if sandbox.http == Http::Enabled {
            head.push(Op::ShareNet);
        }
        head.push(Op::NewSession);
        head.push(Op::DieWithParent);
        base(&mut head)?;

        for layer in &sandbox.layers {
            let served = match &layer.source {
                Source::HostDir { host, mode } => Served::Dir {
                    host: host.clone(),
                    mode: *mode,
                },
                Source::HostFile { host, mode } => Served::File {
                    host: host.clone(),
                    mode: *mode,
                },
                Source::Memory { mode } => {
                    let dir = scratch_dir()?;
                    let host = dir.path().to_path_buf();
                    scratch.push(dir);
                    Served::Dir { host, mode: *mode }
                }
                Source::Remove => Served::Removed {
                    shadowed: view.shown(Some(tmp.path()), &layer.target),
                },
            };
            view.push(layer.target.clone(), served, Filter::of_layer(layer));
        }

        let executable = std::env::current_exe().context("the bxwrp executable")?;
        let mut tail = vec![bind(MountMode::ReadOnly, &executable, Path::new(SHIM_EXE))];
        for name in sandbox.host_tools.keys() {
            tail.push(Op::Symlink {
                target: PathBuf::from(SHIM_EXE),
                link: Path::new(SHIM_DIR).join(name.as_ref()),
            });
        }
        let bridge = Bridge::listen(sandbox.host_tools.clone())?;
        tail.push(bind(
            MountMode::ReadWrite,
            bridge.socket(),
            Path::new(BRIDGE_SOCKET),
        ));

        tail.push(Op::Dir(sandbox.cwd.clone()));
        tail.push(Op::Chdir(sandbox.cwd.clone()));
        tail.push(Op::Hostname(sandbox.hostname.clone()));
        tail.push(Op::ClearEnv);
        let mut path = None;
        for (name, value) in &sandbox.env {
            if name == "PATH" {
                path = Some(value.clone());
                continue;
            }
            tail.push(Op::SetEnv {
                name: name.clone(),
                value: value.clone(),
            });
        }
        tail.push(Op::SetEnv {
            name: String::from("PATH"),
            value: format!("{SHIM_DIR}:{}", path.as_deref().unwrap_or(DEFAULT_PATH)),
        });
        tail.push(Op::SetEnv {
            name: String::from(BRIDGE_ENV),
            value: String::from(BRIDGE_SOCKET),
        });

        if matches!(
            view.locate(Some(tmp.path()), &sandbox.cwd),
            Located::Unmapped
        ) {
            tracing::warn!("{}: cwd is under no mount", sandbox.cwd.display());
        }

        Ok(Self {
            head,
            view,
            global: Filter::of_view(sandbox),
            tail,
            tmp,
            scratch,
            bridge,
        })
    }

    /// The host is walked on every run so filters see the files as they are now.
    fn invocation(&self, command: Vec<String>) -> anyhow::Result<Invocation> {
        let mut ops = self.head.clone();
        for layer in &self.view.layers {
            match &layer.served {
                Served::Dir { host, mode } => {
                    ops.push(bind(*mode, host, &layer.target));
                    if let Filter::By(_) = &layer.filter {
                        shape(
                            |rel, entry| own_fate(&layer.filter, rel, entry),
                            host,
                            &layer.target,
                            &mut |entry, path| ops.push(hide(entry, path)),
                        )?;
                    }
                }
                Served::File { host, mode } => ops.push(bind(*mode, host, &layer.target)),
                Served::Removed {
                    shadowed: Some(entry),
                } => ops.push(hide(*entry, &layer.target)),
                Served::Removed { shadowed: None } => {}
            }
        }
        ops.push(Op::Proc(PathBuf::from("/proc")));
        ops.push(Op::Dev(PathBuf::from("/dev")));
        ops.push(Op::Tmpfs(PathBuf::from("/run")));
        ops.push(bind(MountMode::ReadWrite, self.tmp.path(), Path::new(TMP)));
        if let Filter::By(_) = &self.global {
            for layer in &self.view.layers {
                if let Served::Dir { host, .. } = &layer.served {
                    shape(
                        |rel, entry| judge(&layer.filter, &self.global, &layer.target, rel, entry),
                        host,
                        &layer.target,
                        &mut |entry, path| ops.push(hide(entry, path)),
                    )?;
                }
            }
            shape(
                |rel, entry| {
                    judge(
                        &Filter::Unfiltered,
                        &self.global,
                        Path::new(TMP),
                        rel,
                        entry,
                    )
                },
                self.tmp.path(),
                Path::new(TMP),
                &mut |entry, path| ops.push(hide(entry, path)),
            )?;
        }
        ops.extend(self.tail.iter().cloned());
        Ok(Invocation { ops, command })
    }

    fn locate(&self, vfs: &Path) -> Located {
        match self.view.locate(Some(self.tmp.path()), vfs) {
            Located::Host { path, mode } => match self.global.visibility(vfs, entry_of(&path)) {
                Visibility::Shown => Located::Host { path, mode },
                Visibility::Hidden => Located::Unmapped,
            },
            Located::Unmapped => Located::Unmapped,
        }
    }
}

#[async_trait]
impl Backend for Bwrap {
    async fn exec_script(
        &self,
        script: &str,
        arg0: &str,
        args: Vec<String>,
        stdin: ScriptInput,
        output: ScriptOutput,
    ) -> anyhow::Result<HostOutput> {
        let mut command = vec![
            String::from(SHELL),
            String::from("-c"),
            script.to_string(),
            arg0.to_string(),
        ];
        command.extend(args);
        let output = match output {
            ScriptOutput::Capture(limit) => bxwrp_bwrap::Output::Capture(limit),
            ScriptOutput::Inherit(limit) => bxwrp_bwrap::Output::Inherit(limit),
        };
        let outcome = self
            .invocation(command)?
            .run(stdin.into_bytes(), output)
            .await?;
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
