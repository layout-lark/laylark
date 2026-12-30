//! Native output for stable, user-controlled directories. Inspect every destination
//! before staging. Commit complete sibling files, never truncate a live file.
use crate::output::{Failure, Sink};
use laylark_evidence::Md5State;
use std::{
    fs,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(crate) fn spelling(path: &Path) -> Result<(), Failure> {
    if path.as_os_str().is_empty()
        || (cfg!(windows)
            && !path.is_absolute()
            && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_)))))
    {
        return Err(Failure::usage("invalid output path"));
    }
    #[cfg(windows)]
    if let Some(Component::Prefix(p)) = path.components().next()
        && !matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    {
        return Err(Failure::usage("expected a local disk path"));
    }
    for part in path.components() {
        if let Component::Normal(s) = part {
            let s = s.to_string_lossy();
            if s.eq_ignore_ascii_case(".git")
                || (cfg!(windows) && (s.ends_with([' ', '.']) || s.contains(':')))
            {
                return Err(Failure::usage("unsafe output path"));
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_system_root_target(path: &Path) -> Option<&'static str> {
    match path.to_str() {
        Some("/tmp") => Some("/private/tmp"),
        Some("/var") => Some("/private/var"),
        _ => None,
    }
}

fn inspect(path: &Path) -> Result<Option<fs::Metadata>, Failure> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if linked(&meta) {
                #[cfg(target_os = "macos")]
                if let Some(expected) = macos_system_root_target(path) {
                    let target = fs::canonicalize(path)?;
                    if target == Path::new(expected) {
                        spelling(&target)?;
                        return Ok(Some(fs::metadata(&target)?));
                    }
                }
                return Err(Failure::usage("output link"));
            }
            // Check the physical spelling too, including Windows short names.
            spelling(&fs::canonicalize(path)?)?;
            Ok(Some(meta))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn directory(path: &Path) -> Result<(), Failure> {
    spelling(path)?;
    let absolute = std::path::absolute(path)?;
    let mut ancestors = absolute.ancestors().collect::<Vec<_>>();
    while let Some(dir) = ancestors.pop() {
        if inspect(dir)?.is_some_and(|m| !m.is_dir()) {
            return Err(Failure::usage("not a directory"));
        }
    }
    Ok(())
}

// Resolve a future target without creating it. Check each existing hop
// before descending, then append the missing suffix to the physical path.
pub(crate) fn destination(path: &Path) -> Result<PathBuf, Failure> {
    spelling(path)?;
    let absolute = std::path::absolute(path)?;
    let mut existing = None;
    for part in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let Some(meta) = inspect(part)? else { break };
        if part != absolute && !meta.is_dir() {
            return Err(Failure::usage("not a directory"));
        }
        existing = Some(part);
    }
    let base = existing.ok_or_else(|| Failure::usage("missing output root"))?;
    let suffix = absolute.strip_prefix(base).map_err(|_| Failure::usage("invalid output path"))?;
    Ok(fs::canonicalize(base)?.join(suffix))
}

// Compare physical identities even for inputs that W15 never granted.
// A junction is forbidden on the output side but its target is still an
// input. Resolving it for overlap does not authorize an evaluation read.
pub(crate) fn declared_input(path: &Path) -> Result<PathBuf, Failure> {
    spelling(path)?;
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    for base in absolute.ancestors() {
        if let Ok(physical) = fs::canonicalize(base) {
            let suffix = absolute.strip_prefix(base).expect("ancestor of declared input");
            return Ok(physical.join(suffix));
        }
    }
    // An offline drive has no physical ancestor. Preserve the spelling for
    // comparison and leave diagnostics for unavailable inputs to W15.
    Ok(absolute)
}

// Reject case aliases even on a case-sensitive host. Only inspect the
// directory after validating every ancestor, including the directory itself.
pub(crate) fn check_names<'a>(
    dir: &Path,
    names: impl Iterator<Item = &'a str>,
) -> Result<(), Failure> {
    directory(dir)?;
    let mut requested = std::collections::BTreeMap::new();
    for name in names {
        if requested.insert(name.to_ascii_lowercase(), name).is_some() {
            return Err(Failure::usage("duplicate output name"));
        }
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for (index, entry) in entries.enumerate() {
        if index >= crate::import::mounts::MAX_ENTRIES {
            return Err(Failure::new(
                crate::output::ExitCode::ResourceAbort,
                "output directory entry limit exceeded",
            ));
        }
        let name = entry?.file_name();
        if let Some(s) = name.to_str()
            && requested.get(&s.to_ascii_lowercase()).is_some_and(|n| *n != s)
        {
            return Err(Failure::usage(format!("case conflict with {s:?}")));
        }
    }
    Ok(())
}

pub(crate) fn check(path: &Path, replace: bool, input: Option<&Path>) -> Result<(), Failure> {
    check_inner(path, replace, true, input)
}

pub(crate) fn check_no_replace(path: &Path) -> Result<(), Failure> {
    check_inner(path, false, false, None)
}

fn check_inner(
    path: &Path,
    replace: bool,
    hint_force: bool,
    input: Option<&Path>,
) -> Result<(), Failure> {
    spelling(path)?;
    let absolute = std::path::absolute(path)?;
    directory(absolute.parent().ok_or_else(|| Failure::usage("missing output parent"))?)?;
    if let Some(meta) = inspect(&absolute)? {
        let protected = !meta.is_file()
            || meta.permissions().readonly()
            || input == Some(fs::canonicalize(&absolute)?.as_path());
        if protected || (!replace && !hint_force) {
            return Err(Failure::usage("cannot overwrite"));
        }
        if !replace {
            return Err(Failure::usage(
                "cannot overwrite existing file (pass --force to overwrite)",
            ));
        }
    }
    Ok(())
}

fn next_temp_path(dir: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    dir.join(format!(
        ".laylark-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn open_temp_file(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    let temp = next_temp_path(dir);
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.create_new(true).write(true).open(&temp)?;
    Ok((temp, file))
}

pub(crate) struct Staged {
    temp: PathBuf,
    target: PathBuf,
    digest: [u8; 16],
    replace: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.temp.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

impl Staged {
    pub(crate) fn new(target: PathBuf, bytes: &[u8], replace: bool) -> Result<Self, Failure> {
        let mut md5 = Md5State::new().map_err(|e| Failure::usage(e.to_string()))?;
        md5.update(bytes).map_err(|e| Failure::usage(e.to_string()))?;
        let digest = md5.finish().map_err(|e| Failure::usage(e.to_string()))?.bytes();
        let parent = target.parent().unwrap_or(Path::new("."));
        let (temp, mut writer) = open_temp_file(parent)?;
        let staged = Self { temp, target, digest, replace };
        writer.write_all(bytes)?;
        writer.flush()?;
        if replace && let Some(meta) = inspect(&staged.target)? {
            if meta.permissions().readonly() {
                return Err(Failure::usage(format!("read-only output {:?}", staged.target)));
            }
            writer.set_permissions(meta.permissions())?;
        }
        Ok(staged)
    }

    pub(crate) fn from_stream(
        target: PathBuf,
        replace: bool,
        feed: impl FnOnce(&mut dyn Write) -> Result<(), Failure>,
    ) -> Result<Self, Failure> {
        struct HashingWriter {
            inner: BufWriter<fs::File>,
            md5: Md5State,
        }
        impl Write for HashingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let n = self.inner.write(buf)?;
                self.md5.update(&buf[..n]).map_err(|e| io::Error::other(e.to_string()))?;
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.inner.flush()
            }
        }

        let parent = target.parent().unwrap_or(Path::new("."));
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        fs::create_dir_all(parent)?;
        let (temp, file) = open_temp_file(parent)?;
        let mut staged = Self { temp, target, digest: [0; 16], replace };
        let md5 = Md5State::new().map_err(|e| Failure::usage(e.to_string()))?;
        let mut writer = HashingWriter { inner: BufWriter::with_capacity(64 * 1024, file), md5 };
        feed(&mut writer)?;
        writer.flush()?;
        let file = writer.inner.into_inner().map_err(io::IntoInnerError::into_error)?;
        staged.digest = writer.md5.finish().map_err(|e| Failure::usage(e.to_string()))?.bytes();
        if replace && let Some(meta) = inspect(&staged.target)? {
            if meta.permissions().readonly() {
                return Err(Failure::usage(format!("read-only output {:?}", staged.target)));
            }
            file.set_permissions(meta.permissions())?;
        }
        Ok(staged)
    }

    pub(crate) fn file_name(&self) -> Option<&str> {
        self.target.file_name()?.to_str()
    }

    pub(crate) fn digest_hex(&self) -> Result<String, Failure> {
        let mut hex = String::new();
        laylark_evidence::Md5Digest::from_bytes(self.digest)
            .write_hex(&mut hex)
            .map_err(|e| Failure::usage(e.to_string()))?;
        Ok(hex)
    }

    pub(crate) fn commit(mut self, sink: &mut Sink<'_>) -> Result<(), Failure> {
        self.install()?;
        sink.artifact(&self.target.to_string_lossy(), self.digest)?;
        Ok(())
    }
    pub(crate) fn install(&mut self) -> Result<(), Failure> {
        if self.replace {
            fs::rename(&self.temp, &self.target)?;
            self.temp.clear();
        } else {
            // Atomic no-clobber even if a destination appeared after preflight.
            fs::hard_link(&self.temp, &self.target)?;
        }
        Ok(())
    }
}

/// Lazily created provisional file for streaming GDS writes without holding the
/// entire output buffer in memory. Cleaned up automatically on drop.
pub(crate) struct StagedStream {
    preferred_dir: Option<PathBuf>,
    temp: PathBuf,
    writer: Option<BufWriter<fs::File>>,
}

impl Drop for StagedStream {
    fn drop(&mut self) {
        self.writer = None;
        if !self.temp.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

impl StagedStream {
    pub(crate) fn for_target(target: &Path) -> Self {
        let preferred_dir = target.parent().and_then(|parent| {
            let dir = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
            dir.is_dir().then(|| dir.to_path_buf())
        });
        Self { preferred_dir, temp: PathBuf::new(), writer: None }
    }

    pub(crate) fn scratch() -> Self {
        Self { preferred_dir: None, temp: PathBuf::new(), writer: None }
    }

    fn ensure_open(&mut self) -> io::Result<&mut BufWriter<fs::File>> {
        if self.writer.is_none() {
            let fallback;
            let dir = match &self.preferred_dir {
                Some(dir) => dir.as_path(),
                None => {
                    fallback = std::env::temp_dir();
                    fallback.as_path()
                }
            };
            let (temp, file) = open_temp_file(dir)?;
            self.temp = temp;
            self.writer = Some(BufWriter::with_capacity(64 * 1024, file));
        }
        Ok(self.writer.as_mut().expect("opened staged stream"))
    }

    fn flush_and_close(&mut self) -> io::Result<()> {
        if let Some(mut writer) = self.writer.take() {
            writer.flush()?;
        }
        Ok(())
    }

    pub(crate) fn open_reader(&mut self) -> Result<Option<BufReader<fs::File>>, Failure> {
        self.flush_and_close()?;
        if self.temp.as_os_str().is_empty() {
            return Ok(None);
        }
        let file = fs::File::open(&self.temp)?;
        Ok(Some(BufReader::with_capacity(64 * 1024, file)))
    }

    pub(crate) fn read_all(&mut self) -> Result<Vec<u8>, Failure> {
        self.flush_and_close()?;
        if self.temp.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        Ok(fs::read(&self.temp)?)
    }

    pub(crate) fn into_staged(
        mut self,
        target: PathBuf,
        digest: [u8; 16],
        replace: bool,
    ) -> Result<Staged, Failure> {
        self.flush_and_close()?;
        let parent = target.parent().unwrap_or(Path::new("."));
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        fs::create_dir_all(parent)?;
        if self.temp.as_os_str().is_empty() {
            return Staged::new(target, &[], replace);
        }
        let temp = if self.temp.parent() == Some(parent) {
            std::mem::take(&mut self.temp)
        } else {
            let sibling = next_temp_path(parent);
            if fs::rename(&self.temp, &sibling).is_ok() {
                self.temp.clear();
                sibling
            } else {
                let mut src = BufReader::with_capacity(64 * 1024, fs::File::open(&self.temp)?);
                let (sibling, dst_file) = open_temp_file(parent)?;
                let mut dst = BufWriter::with_capacity(64 * 1024, dst_file);
                if let Err(err) = io::copy(&mut src, &mut dst).and_then(|_| dst.flush()) {
                    drop(dst);
                    let _ = fs::remove_file(&sibling);
                    return Err(err.into());
                }
                drop(dst);
                drop(src);
                sibling
            }
        };
        let staged = Staged { temp, target, digest, replace };
        if replace && let Some(meta) = inspect(&staged.target)? {
            if meta.permissions().readonly() {
                return Err(Failure::usage(format!("read-only output {:?}", staged.target)));
            }
            fs::set_permissions(&staged.temp, meta.permissions())?;
        }
        Ok(staged)
    }
}

impl Write for StagedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.ensure_open()?.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        if let Some(writer) = &mut self.writer {
            writer.flush()?;
        }
        Ok(())
    }
}

/// Compare a streamed GDS replay byte-for-byte against a previously staged file
/// without holding either GDS in memory.
pub(crate) struct StreamComparer {
    reader: Option<BufReader<fs::File>>,
    scratch: [u8; 16 * 1024],
    mismatch: bool,
}

impl StreamComparer {
    pub(crate) fn new(reader: Option<BufReader<fs::File>>) -> Self {
        Self { reader, scratch: [0; 16 * 1024], mismatch: false }
    }

    pub(crate) fn is_equal(mut self) -> io::Result<bool> {
        if self.mismatch {
            return Ok(false);
        }
        if let Some(reader) = &mut self.reader {
            let mut extra = [0u8; 1];
            if reader.read(&mut extra)? != 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl Write for StreamComparer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.mismatch || buf.is_empty() {
            return Ok(buf.len());
        }
        let Some(reader) = &mut self.reader else {
            self.mismatch = true;
            return Ok(buf.len());
        };
        for chunk in buf.chunks(self.scratch.len()) {
            let mut filled = 0;
            while filled < chunk.len() {
                let n = reader.read(&mut self.scratch[filled..chunk.len()])?;
                if n == 0 {
                    self.mismatch = true;
                    return Ok(buf.len());
                }
                filled += n;
            }
            if &self.scratch[..chunk.len()] != chunk {
                self.mismatch = true;
                return Ok(buf.len());
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
