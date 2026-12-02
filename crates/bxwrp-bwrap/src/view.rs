use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;

use crate::{Location, Mode, PathFilter};

pub const TMP: &str = "/tmp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Dir,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Shown,
    Hidden,
}

const fn visibility(hidden: bool) -> Visibility {
    if hidden {
        Visibility::Hidden
    } else {
        Visibility::Shown
    }
}

#[derive(Clone)]
pub enum Filter {
    Unfiltered,
    By(Arc<dyn PathFilter>),
}

impl Filter {
    pub fn new(filter: Option<Arc<dyn PathFilter>>) -> Self {
        match filter {
            Some(filter) => Self::By(filter),
            None => Self::Unfiltered,
        }
    }

    pub fn visibility(&self, path: &Path, entry: Entry) -> Visibility {
        match self {
            Self::Unfiltered => Visibility::Shown,
            Self::By(filter) => visibility(filter.hidden(path, entry == Entry::Dir)),
        }
    }

    pub fn own_visibility(&self, path: &Path, entry: Entry) -> Visibility {
        match self {
            Self::Unfiltered => Visibility::Shown,
            Self::By(filter) => visibility(filter.own_hidden(path, entry == Entry::Dir)),
        }
    }
}

pub enum Served {
    Dir { host: PathBuf, mode: Mode },
    File { host: PathBuf, mode: Mode },
    Removed(Removal),
}

pub enum Removal {
    Dir,
    File,
    Nothing,
}

pub struct Resolved {
    pub target: PathBuf,
    pub served: Served,
    pub filter: Filter,
}

pub fn entry_of(host: &Path) -> Entry {
    match std::fs::metadata(host) {
        Ok(meta) if meta.is_dir() => Entry::Dir,
        _ => Entry::File,
    }
}

#[derive(Default)]
pub struct View {
    pub layers: Vec<Resolved>,
}

impl View {
    pub fn push(&mut self, target: PathBuf, served: Served, filter: Filter) {
        self.layers.push(Resolved {
            target,
            served,
            filter,
        });
    }

    pub fn locate(&self, tmp: &Path, vfs: &Path) -> Location {
        if let Ok(rest) = vfs.strip_prefix(TMP) {
            return Location::Host {
                path: tmp.join(rest),
                mode: Mode::ReadWrite,
            };
        }
        for layer in self.layers.iter().rev() {
            match &layer.served {
                Served::Dir { host, mode } => {
                    if let Ok(rest) = vfs.strip_prefix(&layer.target) {
                        let path = host.join(rest);
                        let within = Path::new("/").join(rest);
                        return match layer.filter.visibility(&within, entry_of(&path)) {
                            Visibility::Shown => Location::Host { path, mode: *mode },
                            Visibility::Hidden => Location::Unmapped,
                        };
                    }
                }
                Served::File { host, mode } => {
                    if vfs == layer.target {
                        return Location::Host {
                            path: host.clone(),
                            mode: *mode,
                        };
                    }
                }
                Served::Removed(_) => {
                    if vfs.starts_with(&layer.target) {
                        return Location::Unmapped;
                    }
                }
            }
        }
        Location::Unmapped
    }
}

pub fn scratch_dir() -> anyhow::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("bxwrp-")
        .tempdir()
        .context("a sandbox scratch directory")
}

pub fn text(path: &Path) -> anyhow::Result<String> {
    path.to_str()
        .map(str::to_string)
        .with_context(|| format!("{}: only UTF-8 paths can be sandboxed", path.display()))
}

enum Descend {
    Yes,
    No,
}

fn walk(
    host: &Path,
    rel: &Path,
    visit: &mut impl FnMut(&Path, Entry) -> anyhow::Result<Descend>,
) -> anyhow::Result<()> {
    let Ok(entries) = std::fs::read_dir(host.join(rel)) else {
        return Ok(());
    };
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let rel = rel.join(entry.file_name());
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_dir() => Entry::Dir,
            _ => Entry::File,
        };
        if let (Entry::Dir, Descend::Yes) = (kind, visit(&rel, kind)?) {
            walk(host, &rel, visit)?;
        }
    }
    Ok(())
}

pub enum Fate {
    Shown,
    Hidden,
    Absent,
}

pub fn shape(
    fate: impl Fn(&Path, Entry) -> Fate,
    host: &Path,
    target: &Path,
    hide: &mut impl FnMut(Entry, &Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    walk(
        host,
        Path::new(""),
        &mut |rel, entry| match fate(rel, entry) {
            Fate::Shown => Ok(Descend::Yes),
            Fate::Hidden => {
                hide(entry, &target.join(rel))?;
                Ok(Descend::No)
            }
            Fate::Absent => Ok(Descend::No),
        },
    )
}
