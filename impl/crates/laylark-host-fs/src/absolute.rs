//! Match only the trusted root prefix. Leave the suffix, including dots, to the physical walk.

use std::path::Path;

use super::{HostError, Kind, VPath, utf8};

#[cfg(not(windows))]
pub(super) fn tail<'a>(
    text: &'a str,
    root: &Path,
    path: &VPath,
    via: &str,
) -> Result<&'a str, HostError> {
    let base = utf8(root.as_os_str(), path)?;
    text.strip_prefix(base.trim_end_matches('/'))
        .filter(|s| s.is_empty() || s.starts_with('/'))
        .ok_or_else(|| HostError::new(Kind::Escapes, path, via))
}

#[cfg(windows)]
pub(super) fn tail<'a>(
    text: &'a str,
    root: &Path,
    path: &VPath,
    via: &str,
) -> Result<&'a str, HostError> {
    use std::fs;
    use std::path::{Component, is_separator};

    let escape = || HostError::new(Kind::Escapes, path, via);
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let base = utf8(root.as_os_str(), path)?;
    let base = base.strip_prefix(r"\\?\").unwrap_or(base);
    let (drive, mut rest) = text.split_once(is_separator).ok_or_else(escape)?;
    let (expected_drive, _) = base.split_once(is_separator).ok_or_else(escape)?;
    if !drive.eq_ignore_ascii_case(expected_drive) {
        return Err(escape());
    }

    // Start at the canonical drive root. Never follow an alias through a reparse
    // point, or use an unmatched component to select the next parent.
    let mut parent = root.ancestors().last().ok_or_else(escape)?.to_owned();
    for component in root.components() {
        let Component::Normal(expected) = component else { continue };
        rest = rest.trim_start_matches(is_separator);
        let end = rest.find(is_separator).unwrap_or(rest.len());
        let (part, suffix) = rest.split_at(end);
        rest = suffix;
        if part == expected {
            parent.push(expected);
            continue;
        }
        // A case variant or 8.3 spelling is accepted only if the OS expands it
        // to this exact trusted directory. This also respects case-sensitive NTFS.
        if part.is_empty() || part.contains(':') || part.ends_with([' ', '.']) {
            return Err(escape());
        }
        let candidate = parent.join(part);
        let meta = fs::symlink_metadata(&candidate).map_err(|_| escape())?;
        if super::classify(&meta, path)? != super::Entry::Dir {
            return Err(escape());
        }
        parent.push(expected);
        if fs::canonicalize(candidate).map_err(|_| escape())? != parent {
            return Err(escape());
        }
    }
    Ok(rest)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use laylark_host::RootId;

    #[test]
    fn short_directory_alias_must_expand_to_the_granted_directory() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("laylark-alias-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        let root = dir.join("LongDirectoryName");
        fs::create_dir(&root).unwrap();
        let sibling = dir.join("LongDirectorySibling");
        fs::create_dir(&sibling).unwrap();
        // A junction creation API may expand short names itself. Pass the alias
        // directly to the prefix check while the real directory still exists.
        let short = dir.join("LONGDI~1");
        let results = short.is_dir().then(|| {
            let path = VPath::root_dir(RootId(0));
            let target = short.join("file");
            let text = target.to_str().unwrap();
            (
                tail(text, &root, &path, "test").map(str::to_owned),
                tail(text, &sibling, &path, "test").map(str::to_owned),
            )
        });
        fs::remove_dir(&sibling).unwrap();
        fs::remove_dir(&root).unwrap();
        fs::remove_dir(&dir).unwrap();
        if let Some((actual, other)) = results {
            assert_eq!(actual.unwrap(), r"\file");
            assert_eq!(other.unwrap_err().kind, Kind::Escapes);
        } else {
            eprintln!("8.3 alias not generated on this volume");
        }
    }

    #[test]
    fn drive_case_and_mixed_separators_leave_the_physical_suffix_intact() {
        let root = std::fs::canonicalize(".").unwrap();
        let path = VPath::root_dir(RootId(0));
        let base = root.to_str().unwrap().trim_start_matches(r"\\?\");
        let mut spelling = base.replace('\\', "/");
        spelling[..1].make_ascii_lowercase();
        let target = format!(r"{spelling}\child/../file");
        assert_eq!(tail(&target, &root, &path, "test").unwrap(), r"\child/../file");
        let sibling = format!(r"{spelling}-other\file");
        assert_eq!(tail(&sibling, &root, &path, "test").unwrap_err().kind, Kind::Escapes);

        let upper = spelling.to_ascii_uppercase();
        if Path::new(&upper).is_dir() {
            let target = format!("{upper}/file");
            assert_eq!(tail(&target, &root, &path, "test").unwrap(), "/file");
        }
    }
}
