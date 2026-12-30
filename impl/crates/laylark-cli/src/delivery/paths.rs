//! Keep all inputs and outputs disjoint before creating directories or staging bytes.
use super::*;
use crate::import::mounts::folded;
use crate::publish::{self, Staged};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn file(name: &str) -> Result<(), Failure> {
    crate::input::split_path(name)?;
    publish::spelling(Path::new(name))
}

pub(super) fn snapshot(name: &str, limit: u64) -> Result<laylark_host::Blob, Failure> {
    file(name)?;
    publish::destination(Path::new(name))?;
    Files::default().snapshot(name, limit).map(|(_, b)| b)
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Default)]
pub(super) struct Outputs {
    pub(super) force: bool,
    inputs: Vec<PathBuf>,
    targets: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    exclusive_dirs: Vec<PathBuf>,
}

impl Outputs {
    pub(super) fn protect(&mut self, name: &str) -> Result<(), Failure> {
        self.protect_path(folded(publish::destination(Path::new(name))?))
    }
    pub(super) fn protect_declared(&mut self, doc: &config::Document) -> Result<(), Failure> {
        if self.targets.is_empty() && self.dirs.is_empty() && self.exclusive_dirs.is_empty() {
            return Ok(());
        }
        for dir in &doc.input_dirs {
            self.protect_path(folded(publish::declared_input(dir)?))?;
        }
        Ok(())
    }
    /// Pre-evaluation overlap protection for exclusive scratch/spill directories against
    /// resolvable declared input directories (keeps malformed config path diagnostics and
    /// deferred output precedence owned by W15 / `protect_declared`).
    pub(super) fn protect_exclusive_declared_resolvable(
        &self,
        doc: &config::Document,
    ) -> Result<(), Failure> {
        if self.exclusive_dirs.is_empty() {
            return Ok(());
        }
        for dir in &doc.input_dirs {
            if let Ok(physical) = publish::declared_input(dir) {
                let path = folded(physical);
                if self.exclusive_dirs.iter().any(|p| overlap(p, &path)) {
                    return Err(Failure::usage("output overlaps an input"));
                }
            }
        }
        Ok(())
    }
    pub(super) fn protect_path(&mut self, path: PathBuf) -> Result<(), Failure> {
        if self
            .targets
            .iter()
            .chain(&self.dirs)
            .chain(&self.exclusive_dirs)
            .any(|p| overlap(p, &path))
        {
            return Err(Failure::usage("output overlaps an input"));
        }
        self.inputs.push(path);
        Ok(())
    }

    fn resolve(&self, name: &str) -> Result<PathBuf, Failure> {
        let path = folded(publish::destination(Path::new(name))?);
        if self
            .inputs
            .iter()
            .chain(&self.targets)
            .chain(&self.exclusive_dirs)
            .any(|p| overlap(p, &path))
        {
            return Err(Failure::usage("output overlaps input or another output"));
        }
        Ok(path)
    }

    pub(super) fn directory(&mut self, name: &str) -> Result<(), Failure> {
        crate::import::output_directory(Path::new(name))?;
        let path = self.resolve(name)?;
        if self.dirs.iter().any(|p| overlap(p, &path)) {
            return Err(Failure::usage("overlapping output directories"));
        }
        publish::directory(Path::new(name))?;
        self.dirs.push(path);
        Ok(())
    }

    /// Register a scratch/spill directory that must remain strictly disjoint from all
    /// inputs, output files, `--out-dir`, and other exclusive directories.
    pub(super) fn exclusive_directory(&mut self, name: &str) -> Result<(), Failure> {
        crate::import::output_directory(Path::new(name))?;
        let path = self.resolve(name)?;
        if self.dirs.iter().any(|p| overlap(p, &path)) {
            return Err(Failure::usage("overlapping output directories"));
        }
        publish::directory(Path::new(name))?;
        self.exclusive_dirs.push(path);
        Ok(())
    }

    pub(super) fn target(&mut self, name: &str) -> Result<(), Failure> {
        let (dir, leaf) = crate::input::split_path(name)?;
        crate::import::output_directory(dir)?;
        let path = self.resolve(name)?;
        if self.dirs.iter().any(|p| p.starts_with(&path)) {
            return Err(Failure::usage("output conflicts with directory"));
        }
        publish::check_names(dir, std::iter::once(leaf))?;
        publish::check(Path::new(name), self.force, None)?;
        self.targets.push(path);
        Ok(())
    }

    pub(super) fn publish(
        &self,
        items: Vec<(&str, &[u8])>,
        sink: &mut Sink<'_>,
    ) -> Result<(), Failure> {
        self.publish_artifacts(
            items.into_iter().map(|(name, bytes)| Artifact::Bytes(name, bytes)).collect(),
            sink,
        )
    }

    pub(super) fn publish_artifacts(
        &self,
        items: Vec<Artifact<'_>>,
        sink: &mut Sink<'_>,
    ) -> Result<(), Failure> {
        let mut staged = Vec::new();
        for item in items {
            match item {
                Artifact::Bytes(name, bytes) => {
                    let (parent, _) = crate::input::split_path(name)?;
                    fs::create_dir_all(parent)?;
                    staged.push(Staged::new(name.into(), bytes, self.force)?);
                }
                Artifact::Staged(item) => staged.push(item),
            }
        }
        for item in staged {
            item.commit(sink)?;
        }
        Ok(())
    }
}

pub(super) enum Artifact<'a> {
    Bytes(&'a str, &'a [u8]),
    Staged(Staged),
}
pub(super) fn child(dir: &str, leaf: &str) -> Result<String, Failure> {
    Path::new(dir)
        .join(leaf)
        .into_os_string()
        .into_string()
        .map_err(|_| Failure::usage("non-UTF8 output"))
}
