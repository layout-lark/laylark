//! Resolve each component before interpreting the next one, including link targets.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{Entry, FsHost, HostError, Kind, VPath, io_error, utf8};

#[path = "absolute.rs"]
mod absolute;

fn git(s: &str) -> bool {
    s.eq_ignore_ascii_case(".git")
        || (cfg!(windows) && s.trim_end_matches([' ', '.']).eq_ignore_ascii_case(".git"))
}

pub(super) fn check_root(dir: &Path, path: &VPath) -> Result<(), HostError> {
    for part in dir.components() {
        if let Component::Normal(s) = part
            && git(utf8(s, path)?)
        {
            return Err(HostError::new(Kind::Git, path, "root crosses .git"));
        }
        #[cfg(windows)]
        if let Component::Prefix(p) = part {
            use std::path::Prefix;
            if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                return Err(HostError::new(Kind::Escapes, path, "expected a local drive"));
            }
        }
    }
    Ok(())
}

pub(super) fn classify(m: &fs::Metadata, path: &VPath) -> Result<Entry, HostError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction or another reparse point must never be traversed as a directory.
        if m.file_attributes() & 0x400 != 0 {
            return Ok(Entry::Link);
        }
    }
    if m.is_symlink() {
        Ok(Entry::Link)
    } else if m.is_dir() {
        Ok(Entry::Dir)
    } else if m.is_file() {
        Ok(Entry::File { len: m.len() })
    } else {
        Err(HostError::new(Kind::Io, path, "unsupported filesystem entry"))
    }
}

fn link_parts(
    target: &Path,
    root: &Path,
    path: &VPath,
    via: &str,
) -> Result<Vec<String>, HostError> {
    let escape = || HostError::new(Kind::Escapes, path, via);
    let text = utf8(target.as_os_str(), path)?;
    let mut rel = text;
    if target.is_absolute() {
        // Do not canonicalize the target first: a link could exit and re-enter the root.
        rel = absolute::tail(text, root, path, via)?;
    } else if target.has_root() || text.is_empty() || text.as_bytes().get(1) == Some(&b':') {
        return Err(escape());
    }
    if !cfg!(windows) && rel.contains('\\') {
        return Err(escape());
    }
    let mut parts: Vec<_> =
        rel.split(std::path::is_separator).filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if rel.ends_with(std::path::is_separator) {
        parts.push(".".into());
    }
    Ok(parts)
}

impl FsHost {
    pub(super) fn walk(
        &self,
        path: &VPath,
        follow: bool,
    ) -> Result<Option<(PathBuf, Entry)>, HostError> {
        let root = self
            .dirs
            .get(path.root().0 as usize)
            .ok_or_else(|| HostError::new(Kind::NoSuchRoot, path, "unregistered root"))?;
        if path.segments().any(git) {
            return Err(HostError::new(Kind::Git, path, "reserved .git component"));
        }
        // A grant is not transferred to a link installed at the old directory name.
        // Concurrent mutation during a walk still requires external isolation.
        match fs::symlink_metadata(root) {
            Ok(m) if classify(&m, path)? == Entry::Dir => {
                if fs::canonicalize(root).map_err(io_error(path))? != *root {
                    return Err(HostError::new(Kind::Escapes, path, "root moved"));
                }
            }
            Ok(_) => return Err(HostError::new(Kind::Escapes, path, "root replaced")),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(path)(e)),
        }
        let mut todo: Vec<_> = path.segments().map(str::to_owned).collect();
        todo.reverse();
        let mut at = root.clone();
        let mut via = String::new();
        let mut hops = 0;
        let mut entry = Entry::Dir;
        while let Some(seg) = todo.pop() {
            if git(&seg) {
                return Err(HostError::new(Kind::Git, path, via));
            }
            if entry != Entry::Dir {
                return Ok(None);
            }
            match seg.as_str() {
                "." => continue,
                ".." => {
                    if at == *root || !at.pop() {
                        return Err(HostError::new(Kind::Escapes, path, via));
                    }
                    continue;
                }
                _ => {}
            }
            // In particular never let a nested drive prefix replace the path so far.
            if cfg!(windows) && (seg.contains(':') || seg.ends_with([' ', '.'])) {
                return Err(HostError::new(Kind::Escapes, path, "invalid Windows component"));
            }
            let next = at.join(&seg);
            let meta = match fs::symlink_metadata(&next) {
                Ok(m) => m,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Ok(None);
                }
                Err(e) => return Err(io_error(path)(e)),
            };
            let kind = classify(&meta, path)?;
            if kind == Entry::Link && (follow || !todo.is_empty()) {
                hops += 1;
                if hops > 40 {
                    return Err(HostError::new(Kind::LinkLoop, path, "more than 40 links"));
                }
                let target = fs::read_link(&next).map_err(io_error(path))?;
                let link = next
                    .strip_prefix(root)
                    .map_err(|_| HostError::new(Kind::Escapes, path, "outside root"))?;
                via = format!(
                    "{} -> {}",
                    utf8(link.as_os_str(), path)?.replace(std::path::MAIN_SEPARATOR, "/"),
                    utf8(target.as_os_str(), path)?
                );
                let parts = link_parts(&target, root, path, &via)?;
                if target.is_absolute() {
                    at.clone_from(root);
                }
                todo.extend(parts.into_iter().rev());
            } else {
                at = next;
                entry = kind;
                if entry != Entry::Link {
                    // Resolve short-name aliases and case before exposing a physical path.
                    at = fs::canonicalize(&at).map_err(io_error(path))?;
                    if !at.starts_with(root) {
                        return Err(HostError::new(Kind::Escapes, path, via));
                    }
                    check_root(&at, path)?;
                }
            }
        }
        Ok(Some((at, entry)))
    }
}
