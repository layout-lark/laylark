//! Explicit local roots only. Check every hop before descending. As in I-01,
//! the host must keep the directory tree stable for the duration of access.
use crate::http::Wire;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MAX_FILE: u64 = 16 * 1024 * 1024;

fn local(path: &Path) -> bool {
    path.components().all(local_component)
}

fn local_component(part: Component<'_>) -> bool {
    match part {
        #[cfg(windows)]
        Component::Prefix(p) => {
            matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
        }
        Component::Normal(s) => s.to_str().is_some_and(|s| {
            !s.eq_ignore_ascii_case(".git") && !s.contains(':') && !s.ends_with([' ', '.'])
        }),
        Component::ParentDir => false,
        _ => true,
    }
}

#[cfg(target_os = "macos")]
fn macos_system_root_target(path: &Path) -> Option<&'static str> {
    match path.to_str() {
        Some("/tmp") => Some("/private/tmp"),
        Some("/var") => Some("/private/var"),
        _ => None,
    }
}

pub(crate) fn inspect(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link {
        #[cfg(target_os = "macos")]
        if let Some(expected) = macos_system_root_target(path) {
            let target = fs::canonicalize(path)?;
            if target == Path::new(expected) && local(&target) {
                return fs::metadata(&target);
            }
        }
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if !local(&fs::canonicalize(path)?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(meta)
}

pub(crate) fn root(dir: &Path) -> io::Result<PathBuf> {
    if !local(dir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    resolve_grant(dir)
}

/// Resolve an explicitly granted local directory, checking each hop before
/// allowing a parent component to cancel it. Never use for HTTP paths.
pub fn resolve_grant(dir: &Path) -> io::Result<PathBuf> {
    relative_grant(&std::path::absolute(".")?, dir)
}

pub(crate) fn relative_grant(base: &Path, dir: &Path) -> io::Result<PathBuf> {
    if dir.as_os_str().is_empty() || dir.to_string_lossy().starts_with("//") {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    if !dir.is_absolute()
        && (dir.has_root() || matches!(dir.components().next(), Some(Component::Prefix(_))))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // absolute(dir) on Windows can erase junction/.. before we inspect it.
    let base = if dir.is_absolute() { Path::new("") } else { base };
    let mut at = PathBuf::new();
    for part in base.components().chain(dir.components()) {
        if part == Component::ParentDir {
            if !matches!(at.components().next_back(), Some(Component::Normal(_))) || !at.pop() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            continue;
        }
        if !local_component(part) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        at.push(part);
        if matches!(part, Component::Normal(_)) && !inspect(&at)?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
    }
    let canon = fs::canonicalize(at)?;
    if !local(&canon) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(canon)
}

/// A UI grant must be able to serve its landing page under the public policy.
pub fn ui_root(dir: &Path) -> io::Result<PathBuf> {
    let dir = root(dir)?;
    let index = dir.join("index.html");
    let meta = inspect(&index)?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(index)?;
    Ok(dir)
}

pub(crate) fn send(wire: &mut Wire, root: &Path, name: &str, public: bool) -> Result<(), u16> {
    let mime = if public {
        match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("html") => "text/html; charset=utf-8",
            Some("js" | "mjs") => "text/javascript",
            Some("css") => "text/css",
            Some("wasm") => "application/wasm",
            Some("png") => "image/png",
            Some("json") => "application/json; charset=utf-8",
            Some("svg") => "image/svg+xml",
            _ => return Err(404),
        }
    } else {
        "application/octet-stream"
    };
    let mut path = root.to_owned();
    for part in name.split('/') {
        if matches!(part, "" | "." | "..") || !local(Path::new(part)) || part.contains(['\\', ':'])
        {
            return Err(403);
        }
        path.push(part);
        inspect(&path).map_err(|_| 404u16)?;
    }
    if !fs::canonicalize(&path).map_err(|_| 404u16)?.starts_with(root)
        || !inspect(&path).map_err(|_| 404u16)?.is_file()
    {
        return Err(404);
    }
    let file = File::open(path).map_err(|_| 404u16)?;
    let len = file.metadata().map_err(|_| 404u16)?.len();
    if len > MAX_FILE {
        return Err(413);
    }
    wire.headers(200, mime, Some(len)).map_err(|_| 500u16)?;
    io::copy(&mut file.take(len), wire).map_err(|_| 500u16)?;
    Ok(())
}
