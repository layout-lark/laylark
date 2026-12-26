//! Logical source identities shared by I-06 provenance and I-07 file notifications.
use crate::{Error, Result};
use laylark_record::sidecar::Json;

/// A canonical 0.2 module identity. A slot, display label or host directory
/// cannot stand in for the logical root.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SourceFile<'a> {
    pub root: &'a str,
    pub file: &'a str,
}

impl<'a> SourceFile<'a> {
    pub fn new(root: &'a str, file: &'a str) -> Result<Self> {
        if root.is_empty()
            || root.starts_with('-')
            || !root.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || !file.ends_with(".lyk")
            || file.contains(['\\', '\0'])
            || file.split('/').any(|s| {
                matches!(s, "" | "." | ".." | ".git")
                    || matches!(s.as_bytes(), [c, b':', ..] if c.is_ascii_alphabetic())
            })
        {
            return Err(Error::Protocol("invalid logical source"));
        }
        Ok(Self { root, file })
    }

    /// W15 encodes source text paths as `root/file` in the I-06 file table.
    pub fn from_record_path(path: &'a str) -> Option<Self> {
        let (root, file) = path.split_once('/')?;
        Self::new(root, file).ok()
    }

    pub fn from_json(row: &'a Json) -> Result<Self> {
        if let Json::Object(m) = row
            && m.len() == 2
            && let (Some(Json::String(root)), Some(Json::String(file))) =
                (m.get("root"), m.get("file"))
        {
            return Self::new(root, file);
        }
        Err(Error::Protocol("expected root and file"))
    }
}

impl super::Session<'_> {
    /// Validate a host notification before allowing it to supersede this revision.
    /// The host resolves the complete batch against its immutable mount table
    /// and input inventory. Call `invalidate` only on a positive decision.
    pub fn should_invalidate(
        &self,
        request: &Json,
        affects: impl FnOnce(&[SourceFile<'_>]) -> Result<bool>,
    ) -> Result<bool> {
        use super::control;
        let invalid = Error::Protocol("invalid file notification");
        let Json::Object(m) = request else { return Err(invalid) };
        if control::operation(request)? != "invalidate"
            || m.keys().any(|k| !matches!(k.as_str(), "op" | "revision" | "files"))
        {
            return Err(invalid);
        }
        let revision = m.get("revision").map(control::unsigned).transpose()?;
        if revision.is_some_and(|r| r != self.stamp.revision) {
            return Err(Error::Stale);
        }
        let Some(files) = m.get("files") else { return Ok(true) };
        let Json::Array(rows) = files else { return Err(invalid) };
        if revision.is_none() || rows.is_empty() || rows.len() > 512 {
            return Err(invalid);
        }
        let _lease =
            self.budget.reserve(crate::budget::Class::Scratch, crate::size(rows.len())? * 32)?;
        let mut batch = crate::buffer(rows.len())?;
        for row in rows {
            batch.push(SourceFile::from_json(row)?);
        }
        affects(&batch)
    }
}
