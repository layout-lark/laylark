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
}

impl Outputs {
    pub(super) fn protect(&mut self, name: &str) -> Result<(), Failure> {
        self.protect_path(folded(publish::destination(Path::new(name))?))
    }
    pub(super) fn protect_declared(&mut self, doc: &config::Document) -> Result<(), Failure> {
        if self.targets.is_empty() && self.dirs.is_empty() {
            return Ok(());
        }
        for dir in &doc.input_dirs {
            self.protect_path(folded(publish::declared_input(dir)?))?;
        }
        Ok(())
    }
    pub(super) fn protect_path(&mut self, path: PathBuf) -> Result<(), Failure> {
        if self.targets.iter().chain(&self.dirs).any(|p| overlap(p, &path)) {
            return Err(Failure::usage("output overlaps an input"));
        }
        self.inputs.push(path);
        Ok(())
    }

    fn resolve(&self, name: &str) -> Result<PathBuf, Failure> {
        let path = folded(publish::destination(Path::new(name))?);
        if self.inputs.iter().chain(&self.targets).any(|p| overlap(p, &path)) {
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
