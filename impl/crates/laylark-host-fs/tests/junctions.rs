//! Junctions exercise real reparse points without privileged symlink creation.
#![cfg(windows)]

use laylark_host::{Entry, Host, HostErrorKind as Kind, RootId, RootKind, VPath};
use laylark_host_fs::FsHost;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{fs, process::Command};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("laylark-junctions-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for link in ["back", "inside", "out", "git"] {
            let _ = fs::remove_dir(self.0.join("root").join(link));
        }
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("removing junction fixture: {error}");
        }
    }
}

// Spawn this same test binary as the independent lock owner. The ready
// marker follows the first toggle, and the timeout also bounds orphan runs.
fn toggle(dir: PathBuf) {
    let files = ["y0", "y4"].map(|name| fs::File::open(dir.join("root/lib").join(name)).unwrap());
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut rounds = 0;
    loop {
        for file in &files {
            file.try_lock_shared().unwrap();
            file.unlock().unwrap();
        }
        rounds += 1;
        if rounds == 1 {
            fs::write(dir.join("ready"), []).unwrap();
        }
        if rounds % 128 == 0 {
            if dir.join("stop").exists() {
                break;
            }
            assert!(Instant::now() < deadline);
        }
    }
}

#[test]
fn concurrent_identity_ignores_cross_process_locks() {
    const CHILD: &str = "LAYLARK_LOCK_TEST_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        return toggle(dir.into());
    }
    let fixture = Fixture::new();
    let root = fixture.0.join("root");
    let lib = root.join("lib");
    fs::create_dir_all(&lib).unwrap();
    for n in [0, 4] {
        let y = lib.join(format!("y{n}"));
        fs::write(lib.join(format!("x{n}")), vec![1; n]).unwrap();
        fs::write(&y, vec![1; n]).unwrap();
        fs::hard_link(&y, lib.join(format!("link{n}"))).unwrap();
    }
    let mut host = FsHost::new();
    host.add_root(RootKind::Workspace, &root).unwrap();
    let setup = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ErrorAction Stop -ItemType Junction -Path inside -Target (Resolve-Path lib).Path"])
        .current_dir(&root).output().unwrap();
    assert!(setup.status.success(), "{}", String::from_utf8_lossy(&setup.stderr));
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "concurrent_identity_ignores_cross_process_locks"])
        .env(CHILD, &fixture.0)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !fixture.0.join("ready").exists() {
        assert!(child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(10));
    }
    let barrier = std::sync::Barrier::new(8);
    let passed = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let p = |s: &str| VPath::new(RootId(0), s).unwrap();
                    barrier.wait();
                    for n in [0, 4] {
                        let x = p(&format!("lib/x{n}"));
                        let y = p(&format!("lib/y{n}"));
                        let link = p(&format!("inside/link{n}"));
                        for _ in 0..625 {
                            assert!(!host.same_file(&x, &y).unwrap());
                            assert!(host.same_file(&link, &y).unwrap());
                        }
                    }
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join()).filter(Result::is_ok).count()
    });
    assert!(child.try_wait().unwrap().is_none());
    fs::write(fixture.0.join("stop"), []).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(passed, 8);
}

#[test]
fn junctions_are_visible_but_do_not_extend_the_grant() {
    let fixture = Fixture::new();
    let tmp = fs::canonicalize(&fixture.0).unwrap();
    let root = tmp.join("root");
    for sub in ["root/lib", "root/.git", "outside"] {
        fs::create_dir_all(tmp.join(sub)).unwrap();
        fs::write(tmp.join(sub).join("item"), b"value").unwrap();
    }
    // All targets, including the one outside the granted root, belong to this fixture.
    let setup = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"$ErrorActionPreference='Stop'
        Set-Location -LiteralPath $env:LAYLARK_TEST_DIR
        New-Item -ItemType Junction -Path root/inside -Target (Resolve-Path root/lib).Path
        New-Item -ItemType Junction -Path root/out -Target (Resolve-Path outside).Path
        New-Item -ItemType Junction -Path root/git -Target (Resolve-Path root/.git).Path
        New-Item -ItemType Junction -Path root/back -Target (Resolve-Path root).Path"#,
        ])
        // Windows PowerShell expects a DOS path, not the verbatim prefix.
        .env("LAYLARK_TEST_DIR", tmp.to_str().unwrap().trim_start_matches(r"\\?\"))
        .output()
        .unwrap();
    assert!(setup.status.success(), "{}", String::from_utf8_lossy(&setup.stderr));
    let mut host = FsHost::new();
    host.add_root(RootKind::Workspace, &root).unwrap();
    let p = |s: &str| VPath::new(RootId(0), s).unwrap();
    assert_eq!(host.stat(&p("out")).unwrap(), Some(Entry::Link));
    assert!(host.list(&p("")).unwrap().unwrap().contains(&("out".into(), Entry::Link)));
    assert_eq!(host.canonical(&p("inside/item")).unwrap(), Some(p("lib/item")));
    assert!(host.same_file(&p("inside/item"), &p("lib/item")).unwrap());
    assert_eq!(host.same_file(&p("missing"), &p("out/item")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(host.same_file(&p("git/item"), &p("lib/item")).unwrap_err().kind, Kind::Git);
    assert_eq!(&*host.read(&p("inside/item")).unwrap().unwrap(), b"value");
    assert_eq!(host.list(&p("out")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(host.read(&p("out/item")).unwrap_err().kind, Kind::Escapes);
    assert_eq!(host.stat(&p("git/item")).unwrap_err().kind, Kind::Git);
    assert_eq!(host.canonical(&p("back/".repeat(40).trim_end_matches('/'))).unwrap(), Some(p("")));
    assert_eq!(
        host.canonical(&p("back/".repeat(41).trim_end_matches('/'))).unwrap_err().kind,
        Kind::LinkLoop
    );
    drop(fixture);
    assert!(!tmp.exists());
}
