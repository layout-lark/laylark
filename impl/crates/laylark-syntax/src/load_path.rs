//! Lexical load paths (§4.3.2). No filesystem or mount table is needed.

use laylark_diag::VPath;

/// The decoded path split before normalization. A local path has no slot,
/// even when it starts with `./@slot/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadPath<'a> {
    pub slot: Option<&'a str>,
    pub relative: &'a str,
}

impl<'a> LoadPath<'a> {
    /// Reject malformed paths. Local parent traversal depends on the caller
    /// and is checked by [`Self::canonical_from_path`].
    pub fn parse(literal: &'a str) -> Option<Self> {
        let (slot, relative) = if let Some(rest) = literal.strip_prefix('@') {
            let (slot, relative) = rest.split_once('/')?;
            if slot.is_empty()
                || slot.starts_with('-')
                || !slot.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            }
            (Some(slot), relative)
        } else {
            (None, literal)
        };
        if !relative.ends_with(".lyk")
            || relative.contains(['\\', '\0'])
            || matches!(relative.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
        {
            return None;
        }
        for part in relative.split('/') {
            if matches!(part, "" | ".git") || (slot.is_some() && part == "..") {
                return None;
            }
        }
        Some(Self { slot, relative })
    }

    /// Build the §4.2.2 override key from a caller's root-relative file path.
    /// Return None on traversal above the root.
    pub fn canonical_from_path(self, caller_file: &VPath) -> Option<String> {
        let base = match self.slot {
            Some(_) => VPath::root_dir(caller_file.root()),
            None => caller_file.parent()?,
        };
        let path = base.resolve(self.relative).ok()?;
        Some(match self.slot {
            Some(slot) => format!("@{slot}/{}", path.rel()),
            None => format!("./{}", path.rel()),
        })
    }

    /// Check the private-path rule only for cross-root items that did not
    /// match an override. The slot itself is not a path segment.
    pub fn crosses_private_path(self) -> bool {
        self.slot.is_some() && self.relative.split('/').any(|part| part.starts_with('_'))
    }
}
