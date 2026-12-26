//! Read-only native I-01 roots. The application grants directories explicitly.
//!
//! Use stable input trees. Path checks and file opens are separate OS operations,
//! so this is not a sandbox against concurrent replacement of directory entries.

#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(windows, deny(unsafe_code))]
#![cfg(not(target_arch = "wasm32"))]

#[cfg(windows)]
mod identity;
mod range;
#[cfg(unix)]
mod spelling;
mod walk;

use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use laylark_host::{
    Blob, Entry, Host, HostError, HostErrorKind as Kind, Root, RootId, RootKind, VPath,
};

/// A root id indexes both the public root descriptions and their private native paths.
#[derive(Default)]
pub struct FsHost {
    roots: Vec<Root>,
    dirs: Vec<PathBuf>,
}

impl FsHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a trusted local directory once, resolving a relative path at registration.
    /// Failed registrations do not consume an id.
    pub fn add_root(&mut self, kind: RootKind, dir: impl AsRef<Path>) -> Result<RootId, HostError> {
        let id = RootId(u32::try_from(self.roots.len()).map_err(|_| {
            HostError::new(Kind::Io, &VPath::root_dir(RootId(u32::MAX)), "too many roots")
        })?);
        let path = VPath::root_dir(id);
        let dir = dir.as_ref();
        let name = utf8(dir.as_os_str(), &path)?;
        walk::check_root(dir, &path)?;
        let real = fs::canonicalize(dir).map_err(io_error(&path))?;
        walk::check_root(&real, &path)?;
        if !fs::metadata(&real).map_err(io_error(&path))?.is_dir() {
            return Err(HostError::new(Kind::NotADirectory, &path, name));
        }
        self.dirs.push(real);
        self.roots.push(Root::new(id, kind, name.replace(std::path::MAIN_SEPARATOR, "/")));
        Ok(id)
    }

    fn open(&self, path: &VPath) -> Result<Option<File>, HostError> {
        let Some((file, entry)) = self.walk(path, true)? else { return Ok(None) };
        if !matches!(entry, Entry::File { .. }) {
            return Err(HostError::new(Kind::NotAFile, path, "expected a regular file"));
        }
        File::open(file).map(Some).map_err(io_error(path))
    }
}

fn utf8<'a>(s: &'a std::ffi::OsStr, path: &VPath) -> Result<&'a str, HostError> {
    s.to_str().ok_or_else(|| HostError::new(Kind::Io, path, "non-UTF-8 name"))
}

fn io_error(path: &VPath) -> impl Fn(io::Error) -> HostError + '_ {
    move |e| HostError::new(Kind::Io, path, e.kind().to_string())
}

impl Host for FsHost {
    fn roots(&self) -> &[Root] {
        &self.roots
    }

    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError> {
        Ok(self.walk(path, false)?.map(|(_, entry)| entry))
    }

    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        // Authorize both lookups even when one is missing. RootId and the
        // relative spelling are not physical identities across grants.
        let (Some((x, Entry::File { .. })), Some((y, Entry::File { .. }))) =
            (self.walk(a, true)?, self.walk(b, true)?)
        else {
            return Ok(false);
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let x = fs::metadata(x).map_err(io_error(a))?;
            let y = fs::metadata(y).map_err(io_error(b))?;
            Ok((x.dev(), x.ino()) == (y.dev(), y.ino()))
        }
        #[cfg(windows)]
        {
            // Keep both handles alive across both queries to prevent ID reuse.
            let first = File::open(x).map_err(io_error(a))?;
            let second = File::open(y).map_err(io_error(b))?;
            Ok(identity::query(&first).map_err(io_error(a))?
                == identity::query(&second).map_err(io_error(b))?)
        }
        #[cfg(not(any(unix, windows)))]
        Ok(x == y)
    }

    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError> {
        let Some((real, _)) = self.walk(path, true)? else { return Ok(None) };
        let root = &self.dirs[path.root().0 as usize];
        let rel = real
            .strip_prefix(root)
            .map_err(|_| HostError::new(Kind::Escapes, path, "outside root"))?;
        #[cfg(unix)]
        let name = spelling::relative(root, rel, path)?;
        #[cfg(not(unix))]
        let name = utf8(rel.as_os_str(), path)?.replace(std::path::MAIN_SEPARATOR, "/");
        VPath::new(path.root(), &name)
            .map(Some)
            .map_err(|e| HostError::new(Kind::Io, path, e.to_string()))
    }

    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError> {
        self.read_range(path, 0, u64::MAX)
    }

    fn read_range(&self, path: &VPath, offset: u64, len: u64) -> Result<Option<Blob>, HostError> {
        let Some(mut file) = self.open(path)? else { return Ok(None) };
        let size = file.metadata().map_err(io_error(path))?.len();
        if len == 0 || offset > size {
            return Ok(Some(Blob::from([])));
        }
        file.seek(SeekFrom::Start(offset)).map_err(io_error(path))?;
        let bytes = range::read(&mut file, size - offset, len).map_err(io_error(path))?;
        Ok(Some(bytes.into()))
    }

    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        let Some((dir, entry)) = self.walk(path, true)? else { return Ok(None) };
        if entry != Entry::Dir {
            return Err(HostError::new(Kind::NotADirectory, path, "expected a directory"));
        }
        let mut names = Vec::new();
        for row in fs::read_dir(&dir).map_err(io_error(path))? {
            let file = row.map_err(io_error(path))?.file_name();
            names.push(utf8(&file, path)?.to_owned());
        }
        names.sort_unstable();
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            // List .git itself, but never follow it or any other directory entry.
            let meta = fs::symlink_metadata(dir.join(&name)).map_err(io_error(path))?;
            entries.push((name, walk::classify(&meta, path)?));
        }
        Ok(Some(entries))
    }
}
