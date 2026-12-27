//! Exercise I-01 with real directory entries and the same cases as the in-memory host.

#![cfg(not(target_arch = "wasm32"))]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use laylark_host::{Entry, Host, HostErrorKind as Kind, RootId, RootKind, VPath};
use laylark_host_fs::FsHost;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("laylark-host-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn host(&self) -> FsHost {
        let mut h = FsHost::new();
        assert_eq!(h.add_root(RootKind::Workspace, &self.0).unwrap(), RootId(0));
        h
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn p(name: &str) -> VPath {
    VPath::new(RootId(0), name).unwrap()
}

#[test]
fn independent_roots_missing_and_ranges() {
    let tmp = Temp::new();
    fs::create_dir(tmp.0.join("lib")).unwrap();
    fs::write(tmp.0.join("lib/file"), b"abcdef").unwrap();
    let mut h = tmp.host();
    assert_eq!(
        h.add_root(RootKind::Other, tmp.0.join("lib/file")).unwrap_err().kind,
        Kind::NotADirectory
    );
    assert_eq!(h.add_root(RootKind::GdsSearch, tmp.0.join("lib")).unwrap(), RootId(1));
    assert_eq!(h.roots()[1].kind, RootKind::GdsSearch);
    assert_eq!(h.stat(&VPath::root_dir(RootId(2))).unwrap_err().kind, Kind::NoSuchRoot);
    assert_eq!(h.stat(&p("file")).unwrap(), None);
    assert_eq!(h.canonical(&p("")).unwrap(), Some(p("")));
    assert_eq!(h.read(&p("lib")).unwrap_err().kind, Kind::NotAFile);
    assert_eq!(h.list(&p("lib/file")).unwrap_err().kind, Kind::NotADirectory);
    assert_eq!(h.read(&p("lib/file/other")).unwrap(), None);
    assert_eq!(h.read_range(&p("missing"), 0, 0).unwrap(), None);
    let f = VPath::new(RootId(1), "file").unwrap();
    assert_eq!(h.stat(&f).unwrap(), Some(Entry::File { len: 6 }));
    assert_eq!(&*h.read(&f).unwrap().unwrap(), b"abcdef");
    for (start, len, want) in
        [(2, 2, "cd"), (4, u64::MAX, "ef"), (6, 3, ""), (0, 0, ""), (u64::MAX, 1, "")]
    {
        assert_eq!(&*h.read_range(&f, start, len).unwrap().unwrap(), want.as_bytes());
    }
    assert!(h.display(&f).ends_with("/lib/file"));
}

#[test]
fn identity_across_grants_links_copies_and_missing_files() {
    let tmp = Temp::new();
    let lib = tmp.0.join("lib");
    fs::create_dir(&lib).unwrap();
    fs::write(lib.join("a"), b"same bytes").unwrap();
    fs::copy(lib.join("a"), lib.join("copy")).unwrap();
    let mut h = tmp.host();
    let alias = h.add_root(RootKind::Mounted, &lib).unwrap();
    let q = |name| VPath::new(alias, name).unwrap();
    assert!(h.same_file(&p("lib/a"), &q("a")).unwrap());
    assert!(!h.same_file(&p("lib/a"), &q("copy")).unwrap());
    assert!(!h.same_file(&p("lib"), &q("")).unwrap());
    assert!(!h.same_file(&p("lib/a"), &q("missing")).unwrap());
    assert!(!h.same_file(&p("lib/missing"), &q("missing")).unwrap());
    assert_eq!(h.same_file(&p("missing"), &q(".git/a")).unwrap_err().kind, Kind::Git);
    let unknown = VPath::root_dir(RootId(2));
    assert_eq!(h.same_file(&p("missing"), &unknown).unwrap_err().kind, Kind::NoSuchRoot);
    #[cfg(any(unix, windows))]
    match fs::hard_link(lib.join("a"), lib.join("link")) {
        Ok(()) => {
            assert!(h.same_file(&p("lib/a"), &q("link")).unwrap());
            assert!(h.same_file(&q("link"), &q("a")).unwrap());
        }
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {}
        Err(e) => panic!("creating hard link: {e}"),
    }
}

#[cfg(windows)]
#[test]
fn windows_open_readers_and_unrelated_locks() {
    let tmp = Temp::new();
    for name in ["a", "b"] {
        fs::write(tmp.0.join(name), b"data").unwrap();
    }
    let reader = fs::File::open(tmp.0.join("b")).unwrap();
    assert!(!tmp.host().same_file(&p("a"), &p("b")).unwrap());
    reader.try_lock_shared().unwrap();
    assert!(!tmp.host().same_file(&p("a"), &p("b")).unwrap());
    reader.unlock().unwrap();
    assert!(!tmp.host().same_file(&p("a"), &p("b")).unwrap());
    drop(reader);
    use std::os::windows::fs::OpenOptionsExt;
    let _exclusive = fs::File::options().read(true).share_mode(0).open(tmp.0.join("b")).unwrap();
    assert_eq!(tmp.host().same_file(&p("a"), &p("b")).unwrap_err().kind, Kind::Io);
}

#[test]
fn canonical_spelling_on_case_insensitive_volumes() {
    let tmp = Temp::new();
    fs::create_dir(tmp.0.join("Mixed")).unwrap();
    fs::write(tmp.0.join("Mixed/Name"), b"data").unwrap();
    let h = tmp.host();
    let expected = if tmp.0.join("MIXED/name").exists() { Some(p("Mixed/Name")) } else { None };
    assert_eq!(h.canonical(&p("MIXED/name")).unwrap(), expected);
}

#[test]
fn sorted_listing_and_git_file() {
    let tmp = Temp::new();
    for name in ["z", "\u{e9}", ".git", "A"] {
        fs::write(tmp.0.join(name), b"x").unwrap();
    }
    let h = tmp.host();
    let entries = h.list(&p("")).unwrap().unwrap();
    assert_eq!(
        entries.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        [".git", "A", "z", "\u{e9}"]
    );
    assert_eq!(h.stat(&p(".git")).unwrap_err().kind, Kind::Git);
    for name in [".GIT", ".giT/config", "missing/.Git/file"] {
        assert_eq!(h.read(&p(name)).unwrap_err().kind, Kind::Git);
    }
    assert_eq!(h.list(&p("absent/.git")).unwrap_err().kind, Kind::Git);
    assert!(VPath::new(RootId(0), "../file").is_err());
    assert!(p("").resolve("../file").is_err());
}

#[cfg(windows)]
#[test]
fn windows_aliases_and_drive_prefixes() {
    let tmp = Temp::new();
    fs::create_dir(tmp.0.join("lib")).unwrap();
    let h = tmp.host();
    for name in [".GIT", ".Git. ", "lib/.gIt/file"] {
        assert_eq!(h.read(&p(name)).unwrap_err().kind, Kind::Git);
    }
    for name in ["lib/c:notes", "lib/data:stream", "lib/.. "] {
        assert_eq!(h.canonical(&p(name)).unwrap_err().kind, Kind::Escapes);
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_entries_are_not_lossily_merged() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = Temp::new();
    if let Err(error) = fs::write(tmp.0.join(std::ffi::OsStr::from_bytes(b"\xff")), b"") {
        #[cfg(target_os = "macos")]
        if error.raw_os_error() == Some(92) {
            eprintln!("APFS rejects non-UTF-8 filenames (macOS EILSEQ 92)");
            return;
        }
        panic!("cannot create non-UTF-8 filename: {error}");
    }
    assert_eq!(tmp.host().list(&p("")).unwrap_err().kind, Kind::Io);
}

#[cfg(any(unix, windows))]
#[test]
fn physical_links_are_bounded_and_never_followed_by_listing() {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as file, symlink as dir};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as dir, symlink_file as file};

    let tmp = Temp::new();
    let root = &tmp.0;
    fs::create_dir_all(root.join("lib/deep")).unwrap();
    fs::write(root.join("lib/m"), b"module").unwrap();
    if let Err(error) = dir("lib/deep", root.join("alias")) {
        #[cfg(windows)]
        if error.raw_os_error() == Some(1314) {
            eprintln!("ordinary symlink creation unavailable (Windows privilege 1314)");
            return;
        }
        panic!("cannot create directory symlink: {error}");
    }
    dir("alias/..", root.join("physical")).unwrap();
    file("physical/m", root.join("link")).unwrap();
    file("absent", root.join("dangling")).unwrap();
    file(".git/../lib/m", root.join("git")).unwrap();
    file("cycle", root.join("cycle")).unwrap();
    dir("..", root.join("out")).unwrap();
    let h = tmp.host();
    assert_eq!(h.stat(&p("link")).unwrap(), Some(Entry::Link));
    assert_eq!(h.canonical(&p("link")).unwrap(), Some(p("lib/m")));
    assert!(h.same_file(&p("link"), &p("lib/m")).unwrap());
    assert!(!h.same_file(&p("dangling"), &p("link")).unwrap());
    assert_eq!(h.same_file(&p("missing"), &p("out/m")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(h.same_file(&p("cycle"), &p("link")).unwrap_err().kind, Kind::LinkLoop);
    assert_eq!(&*h.read(&p("link")).unwrap().unwrap(), b"module");
    assert_eq!(h.read(&p("dangling")).unwrap(), None);
    assert_eq!(h.stat(&p("out")).unwrap(), Some(Entry::Link));
    assert_eq!(h.list(&p("out")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(h.read(&p("out/absent")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(h.canonical(&p("git")).unwrap_err().kind, Kind::Git);
    assert_eq!(h.canonical(&p("cycle")).unwrap_err().kind, Kind::LinkLoop);
    assert!(h.list(&p("")).unwrap().unwrap().contains(&("cycle".into(), Entry::Link)));
    for i in 0..41 {
        let target = if i == 0 { "lib/m".into() } else { format!("s{}", i - 1) };
        file(target, root.join(format!("s{i}"))).unwrap();
    }
    assert_eq!(h.canonical(&p("s39")).unwrap(), Some(p("lib/m")));
    assert_eq!(h.read(&p("s40")).unwrap_err().kind, Kind::LinkLoop);
}
