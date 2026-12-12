use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;

use crate::config::{Layer, MountMode, Sandbox};
use crate::filter::PathFilter;
use crate::host::Located;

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
    By(Arc<PathFilter>),
}

impl Filter {
    pub fn of_layer(layer: &Layer) -> Self {
        Self::of(layer.filter.as_ref())
    }

    pub fn of_view(sandbox: &Sandbox) -> Self {
        Self::of(sandbox.filter.as_ref())
    }

    fn of(filter: Option<&Arc<PathFilter>>) -> Self {
        match filter {
            Some(filter) => Self::By(Arc::clone(filter)),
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

pub enum HostDir {
    Existing(PathBuf),
    Scratch(tempfile::TempDir),
}

impl HostDir {
    pub fn path(&self) -> &Path {
        match self {
            Self::Existing(path) => path,
            Self::Scratch(dir) => dir.path(),
        }
    }
}

pub enum Served {
    Dir {
        host: HostDir,
        mode: MountMode,
    },
    File {
        host: PathBuf,
        mode: MountMode,
    },
    /// `shadowed` is what the view showed at the target before the removal.
    Removed {
        shadowed: Option<Entry>,
    },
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

    /// What the view shows at `vfs` on the host, if it exists there.
    pub fn shown(&self, tmp: Option<&Path>, vfs: &Path) -> Option<Entry> {
        match self.locate(tmp, vfs) {
            Located::Host { path, .. } => match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => Some(Entry::Dir),
                Ok(_) => Some(Entry::File),
                Err(_) => None,
            },
            Located::Unmapped => None,
        }
    }

    pub fn locate(&self, tmp: Option<&Path>, vfs: &Path) -> Located {
        if let Some(tmp) = tmp
            && let Ok(rest) = vfs.strip_prefix(TMP)
        {
            return Located::Host {
                path: tmp.join(rest),
                mode: MountMode::ReadWrite,
            };
        }
        for layer in self.layers.iter().rev() {
            match &layer.served {
                Served::Dir { host, mode } => {
                    if let Ok(rest) = vfs.strip_prefix(&layer.target) {
                        let path = host.path().join(rest);
                        let within = Path::new("/").join(rest);
                        return match layer.filter.visibility(&within, entry_of(&path)) {
                            Visibility::Shown => Located::Host { path, mode: *mode },
                            Visibility::Hidden => Located::Unmapped,
                        };
                    }
                }
                Served::File { host, mode } => {
                    if vfs == layer.target {
                        return Located::Host {
                            path: host.clone(),
                            mode: *mode,
                        };
                    }
                }
                Served::Removed { .. } => {
                    if vfs.starts_with(&layer.target) {
                        return Located::Unmapped;
                    }
                }
            }
        }
        Located::Unmapped
    }
}

pub fn scratch_dir() -> anyhow::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("bxwrp-")
        .tempdir()
        .context("a sandbox scratch directory")
}

enum Descend {
    Yes,
    No,
}

fn walk(host: &Path, rel: &Path, visit: &mut impl FnMut(&Path, Entry) -> Descend) {
    let Ok(entries) = std::fs::read_dir(host.join(rel)) else {
        return;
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
        if let (Entry::Dir, Descend::Yes) = (kind, visit(&rel, kind)) {
            walk(host, &rel, visit);
        }
    }
}

pub enum Fate {
    Shown,
    Hidden,
    Absent,
}

/// Walks `host`, calling `hide` with the target path of every entry whose fate is hidden.
pub fn shape(
    fate: impl Fn(&Path, Entry) -> Fate,
    host: &Path,
    target: &Path,
    hide: &mut impl FnMut(Entry, &Path),
) {
    walk(
        host,
        Path::new(""),
        &mut |rel, entry| match fate(rel, entry) {
            Fate::Shown => Descend::Yes,
            Fate::Hidden => {
                hide(entry, &target.join(rel));
                Descend::No
            }
            Fate::Absent => Descend::No,
        },
    );
}

/// The fate of a path under a layer's own filter and then the view-wide one.
pub fn judge(own: &Filter, global: &Filter, target: &Path, rel: &Path, entry: Entry) -> Fate {
    match own.own_visibility(&Path::new("/").join(rel), entry) {
        Visibility::Hidden => Fate::Absent,
        Visibility::Shown => match global.own_visibility(&target.join(rel), entry) {
            Visibility::Shown => Fate::Shown,
            Visibility::Hidden => Fate::Hidden,
        },
    }
}

/// The fate of a path under a layer's own filter.
pub fn own_fate(own: &Filter, rel: &Path, entry: Entry) -> Fate {
    match own.own_visibility(&Path::new("/").join(rel), entry) {
        Visibility::Shown => Fate::Shown,
        Visibility::Hidden => Fate::Hidden,
    }
}
