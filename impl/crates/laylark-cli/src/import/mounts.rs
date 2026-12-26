//! Bounded snapshots of explicit local technology roots.
use crate::output::{ExitCode, Failure};
use crate::publish;
use laylark_host::{Entry, Host, RootKind, VPath};
use laylark_host_fs::FsHost;
use laylark_import::Environment;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn host(e: laylark_host::HostError) -> Failure {
    Failure::usage(format!("cannot read mount: {:?}", e.kind))
}

pub(crate) const MAX_ENTRIES: usize = 100_000;

pub(crate) fn folded(mut path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        path.as_mut_os_string().make_ascii_lowercase();
    }
    path
}

pub(super) type Roots<'a> = std::collections::BTreeMap<&'a str, &'a str>;

pub(super) fn add<'a>(roots: &mut Roots<'a>, key: &str, value: &'a str) -> Result<(), Failure> {
    let (slot, dir) =
        if key == "--workspace-root" { ("workspace", value) } else { crate::config::mount(value)? };
    publish::spelling(Path::new(dir))?;
    if roots.insert(slot, dir).is_some() {
        return Err(Failure::usage("duplicate mount"));
    }
    Ok(())
}

pub(super) fn preflight(roots: &Roots<'_>, output: &Path) -> Result<(), Failure> {
    let target = folded(publish::destination(output)?);
    for name in roots.values() {
        let root = Path::new(name);
        let physical = folded(laylark_serve::resolve_grant(root)?);
        if target.starts_with(&physical) || physical.starts_with(&target) {
            return Err(Failure::usage("output overlaps a mount"));
        }
    }
    Ok(())
}

fn limit() -> Failure {
    Failure::new(ExitCode::ResourceAbort, "mount snapshot limit exceeded")
}

// Host::list materializes the directory. Only enumerate already checked
// directories and debit each entry before retaining its name.
pub(crate) fn names(dir: &Path, remaining: &mut usize) -> Result<Vec<String>, Failure> {
    let mut names = Vec::new();
    for row in fs::read_dir(dir)? {
        *remaining = remaining.checked_sub(1).ok_or_else(limit)?;
        let file = row?.file_name();
        let name = file.to_str().ok_or_else(|| Failure::usage("non-UTF-8 mount path"))?;
        let mut owned = String::new();
        owned.try_reserve_exact(name.len()).map_err(|_| limit())?;
        owned.push_str(name);
        names.try_reserve(1).map_err(|_| limit())?;
        names.push(owned);
    }
    names.sort_unstable_by(|a, b| {
        a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
    });
    if names.windows(2).any(|pair| pair[0].eq_ignore_ascii_case(&pair[1])) {
        return Err(Failure::usage("conflicting mount paths"));
    }
    Ok(names)
}

pub(super) fn load(roots: &Roots<'_>, env: &mut Environment) -> Result<(), Failure> {
    load_bounded(roots, env, MAX_ENTRIES)
}

fn load_bounded(
    roots: &Roots<'_>,
    env: &mut Environment,
    mut entries: usize,
) -> Result<(), Failure> {
    let mut fs_host = FsHost::new();
    let mut remaining = env.max_staged_bytes;
    for (&slot, name) in roots {
        let files = if slot == "workspace" {
            &mut env.files
        } else {
            env.mounts.insert(slot.into(), slot.into());
            &mut env.roots.entry(slot.into()).or_default().files
        };
        let root = Path::new(name);
        let physical = laylark_serve::resolve_grant(root)?;
        let id = fs_host.add_root(RootKind::Mounted, &physical).map_err(host)?;
        let mut pending = vec![VPath::root_dir(id)];
        while let Some(dir) = pending.pop() {
            for leaf in names(&physical.join(dir.rel()), &mut entries)? {
                if leaf.eq_ignore_ascii_case(".git") {
                    return Err(Failure::usage("Git metadata in mount root"));
                }
                let path = dir.join(&leaf).map_err(|e| Failure::usage(e.to_string()))?;
                let kind = fs_host
                    .stat(&path)
                    .map_err(host)?
                    .ok_or_else(|| Failure::usage("missing mount entry"))?;
                match kind {
                    Entry::Dir => pending.push(path),
                    Entry::File { len } => {
                        remaining = remaining.checked_sub(len).ok_or_else(limit)?;
                        let bytes = fs_host
                            .read_range(&path, 0, len.saturating_add(1))
                            .map_err(host)?
                            .ok_or_else(|| Failure::usage("missing mount file"))?;
                        if bytes.len() as u64 != len {
                            return Err(Failure::usage("mount file changed during read"));
                        }
                        files.insert(path.rel().into(), bytes);
                    }
                    _ => return Err(Failure::usage("mount links are not allowed")),
                }
            }
        }
    }
    Ok(())
}

#[test]
fn entry_allowance_is_shared_across_enumerations() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/import");
    let count = fs::read_dir(&dir).unwrap().count();
    assert!(count > 0);
    let roots = Roots::from([("a", dir.to_str().unwrap()), ("b", dir.to_str().unwrap())]);
    let mut env = Environment::default();
    assert!(load_bounded(&roots, &mut env, count * 2).is_ok());
    let mut env = Environment::default();
    let failure = load_bounded(&roots, &mut env, count * 2 - 1).unwrap_err();
    assert_eq!(env.roots["a"].files.len(), count);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut sink = crate::output::Sink::new(true, &mut out, &mut err);
    assert_eq!(sink.finish(Err(failure)).unwrap(), ExitCode::ResourceAbort);
}
