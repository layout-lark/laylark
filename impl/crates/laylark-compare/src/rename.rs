use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    error, fmt,
};

use crate::ExitCode;

/// Simultaneous, single-step replacements for left-side STRNAME and SNAME.
#[derive(Debug)]
pub struct RenameMap(BTreeMap<Box<[u8]>, Box<[u8]>>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RenameError {
    EmptyMap,
    InvalidTarget,
    DuplicateSource,
    DuplicateTarget,
}

impl RenameError {
    pub fn exit_code(self) -> ExitCode {
        ExitCode::UsageOrHost
    }
}

impl fmt::Display for RenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyMap => "rename map must contain an entry",
            Self::InvalidTarget => "rename target must match [A-Za-z0-9_]{1,32}",
            Self::DuplicateSource => "rename source is repeated",
            Self::DuplicateTarget => "rename target is repeated",
        })
    }
}

impl error::Error for RenameError {}

impl RenameMap {
    /// Use logical byte names decoded by the caller. Original names may contain arbitrary
    /// bytes, including the empty byte string. Target names follow the chapter 11
    /// rules for explicitly rewritten names.
    pub fn new<S: AsRef<[u8]>, T: AsRef<[u8]>>(
        entries: impl IntoIterator<Item = (S, T)>,
    ) -> Result<Self, RenameError> {
        let mut map = BTreeMap::new();
        for (source, target) in entries {
            let (source, target) = (source.as_ref(), target.as_ref());
            if !(1..=32).contains(&target.len())
                || !target.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                return Err(RenameError::InvalidTarget);
            }
            match map.entry(Box::from(source)) {
                Entry::Occupied(_) => return Err(RenameError::DuplicateSource),
                Entry::Vacant(entry) => entry.insert(Box::from(target)),
            };
        }
        if map.is_empty() {
            return Err(RenameError::EmptyMap);
        }
        let mut targets = BTreeSet::new();
        if !map.values().all(|target| targets.insert(target)) {
            return Err(RenameError::DuplicateTarget);
        }
        Ok(Self(map))
    }

    pub(crate) fn entry(&self, name: &[u8]) -> Option<(&[u8], &[u8])> {
        self.0.get_key_value(name).map(|(source, target)| (source.as_ref(), target.as_ref()))
    }
}
