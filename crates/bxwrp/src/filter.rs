use std::path::Path;

pub struct PathFilter {
    exclude: ignore::gitignore::Gitignore,
    include: Option<ignore::gitignore::Gitignore>,
}

impl PathFilter {
    pub fn new(exclude: &[String], include: &[String]) -> anyhow::Result<Option<Self>> {
        if exclude.is_empty() && include.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            exclude: compile(exclude)?,
            include: if include.is_empty() {
                None
            } else {
                Some(compile(include)?)
            },
        }))
    }

    /// Whether `path` or any of its parents is filtered out.
    #[must_use]
    pub fn hidden(&self, path: &Path, is_dir: bool) -> bool {
        if path == Path::new("/") {
            return false;
        }
        if self
            .exclude
            .matched_path_or_any_parents(path, is_dir)
            .is_ignore()
        {
            return true;
        }
        match &self.include {
            Some(include) if !is_dir => !include.matched(path, false).is_ignore(),
            _ => false,
        }
    }

    /// Whether `path` itself is filtered out, ignoring its parents.
    #[must_use]
    pub fn own_hidden(&self, path: &Path, is_dir: bool) -> bool {
        if path != Path::new("/") && self.exclude.matched(path, is_dir).is_ignore() {
            return true;
        }
        match &self.include {
            Some(include) if !is_dir => !include.matched(path, false).is_ignore(),
            _ => false,
        }
    }
}

fn compile(patterns: &[String]) -> anyhow::Result<ignore::gitignore::Gitignore> {
    let mut builder = ignore::gitignore::GitignoreBuilder::new("/");
    for pattern in patterns {
        builder.add_line(None, pattern)?;
    }
    Ok(builder.build()?)
}

impl bxwrp_bashkit::PathFilter for PathFilter {
    fn hidden(&self, path: &Path, is_dir: bool) -> bool {
        Self::hidden(self, path, is_dir)
    }
}
