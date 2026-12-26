//! Capability closure (spec 3.6.1) as the host sees it: the core can name nothing outside its
//! roots, `.git` stays shut (4.2.3, 4.3.2, 12.2.2), and links are followed only inside a root.
//! W01 acceptance: "the in-memory host passes the 3.6.1 closure tests (refusing `..`, paths
//! outside the root, links pointing outside)".

use std::sync::Arc;

use laylark_diag::PathErrorKind;
use laylark_host::{Entry, Host, HostErrorKind, MemHost, Overlay, RootId, RootKind, VPath};

const WS: RootId = RootId(0);

fn p(rel: &str) -> VPath {
    VPath::new(WS, rel).unwrap()
}

/// A workspace root named `ws` with a small tree:
///
/// ```text
/// top.lyk                 "top"
/// lib/m.lyk               "module m"
/// lib/deep/n.lyk          "module n"
/// alias.lyk     -> lib/m.lyk
/// pkg           -> lib
/// up/link.lyk   -> ../lib/m.lyk
/// pkg_up        -> pkg/deep/..      (physically lib/deep/.. = lib)
/// dangling      -> nowhere.lyk
/// ```
fn sample() -> MemHost {
    let mut h = MemHost::new();
    assert_eq!(h.add_root(RootKind::Workspace, "ws"), WS);
    h.insert_file(&p("top.lyk"), "top").unwrap();
    h.insert_file(&p("lib/m.lyk"), "module m").unwrap();
    h.insert_file(&p("lib/deep/n.lyk"), "module n").unwrap();
    h.insert_link(&p("alias.lyk"), "lib/m.lyk").unwrap();
    h.insert_link(&p("pkg"), "lib").unwrap();
    h.insert_link(&p("up/link.lyk"), "../lib/m.lyk").unwrap();
    h.insert_link(&p("pkg_up"), "pkg/deep/..").unwrap();
    h.insert_link(&p("dangling"), "nowhere.lyk").unwrap();
    h
}

fn text(h: &dyn Host, rel: &str) -> Option<String> {
    h.read(&p(rel)).unwrap().map(|b| String::from_utf8(b.to_vec()).unwrap())
}

fn kind_of<T: std::fmt::Debug>(r: Result<T, laylark_host::HostError>) -> HostErrorKind {
    r.unwrap_err().kind
}

/// `..`, absolute paths and drive prefixes never become a path the host is asked for, and a
/// written path cannot climb above its root (spec 4.3.2, 12.2.2).
#[test]
fn dot_dot_and_absolute_paths_are_not_paths() {
    let kind = |rel| VPath::new(WS, rel).unwrap_err().kind;
    assert_eq!(kind("../x"), PathErrorKind::Dot);
    assert_eq!(kind("a/../../x"), PathErrorKind::Dot);
    assert_eq!(kind("/etc/passwd"), PathErrorKind::Absolute);
    assert_eq!(kind("C:/Windows"), PathErrorKind::Drive);
    assert_eq!(kind("a\\..\\x"), PathErrorKind::Backslash);
    assert_eq!(p("lib").resolve("../../x").unwrap_err().kind, PathErrorKind::Escapes);
    assert_eq!(p("lib").resolve("../top.lyk").unwrap(), p("top.lyk"));
}

#[test]
fn a_root_the_host_was_not_given_is_refused() {
    let h = sample();
    let other = VPath::new(RootId(7), "top.lyk").unwrap();
    assert_eq!(kind_of(h.read(&other)), HostErrorKind::NoSuchRoot);
    assert_eq!(kind_of(h.stat(&other)), HostErrorKind::NoSuchRoot);
    assert_eq!(kind_of(h.list(&VPath::root_dir(RootId(7)))), HostErrorKind::NoSuchRoot);
}

/// Missing is not an error: the core decides which language error it is.
#[test]
fn missing_is_none() {
    let h = sample();
    assert_eq!(h.read(&p("no.lyk")).unwrap(), None);
    assert_eq!(h.stat(&p("no/such/dir")).unwrap(), None);
    assert_eq!(h.list(&p("no")).unwrap(), None);
    assert_eq!(h.read(&p("top.lyk/x")).unwrap(), None, "a file is not a directory on the way");
    assert_eq!(h.canonical(&p("dangling")).unwrap(), None);
    assert_eq!(h.read(&p("dangling")).unwrap(), None);
    assert_eq!(kind_of(h.read(&p("lib"))), HostErrorKind::NotAFile);
    assert_eq!(kind_of(h.list(&p("top.lyk"))), HostErrorKind::NotADirectory);
}

#[test]
fn links_inside_the_root_are_followed() {
    let h = sample();
    assert_eq!(text(&h, "alias.lyk").as_deref(), Some("module m"));
    assert_eq!(text(&h, "pkg/m.lyk").as_deref(), Some("module m"));
    assert_eq!(text(&h, "pkg/deep/n.lyk").as_deref(), Some("module n"));
    assert_eq!(text(&h, "up/link.lyk").as_deref(), Some("module m"));
    assert_eq!(text(&h, "pkg_up/m.lyk").as_deref(), Some("module m"));
    // stat does not follow a link at the path itself; canonical does, all the way.
    assert_eq!(h.stat(&p("pkg")).unwrap(), Some(Entry::Link));
    assert_eq!(h.stat(&p("pkg/m.lyk")).unwrap(), Some(Entry::File { len: 8 }));
    assert_eq!(h.canonical(&p("pkg")).unwrap(), Some(p("lib")));
    assert_eq!(h.canonical(&p("pkg/deep/n.lyk")).unwrap(), Some(p("lib/deep/n.lyk")));
    assert_eq!(h.canonical(&p("up/link.lyk")).unwrap(), Some(p("lib/m.lyk")));
    assert_eq!(h.canonical(&p("pkg_up")).unwrap(), Some(p("lib")));
    assert_eq!(h.canonical(&p("top.lyk")).unwrap(), Some(p("top.lyk")));
    assert_eq!(h.canonical(&VPath::root_dir(WS)).unwrap(), Some(VPath::root_dir(WS)));
    let names: Vec<_> = h.list(&p("pkg")).unwrap().unwrap().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["deep", "m.lyk"]);
}

/// Physical, not lexical: `..` in a link's text goes up from where the link really is.
#[test]
fn dot_dot_in_a_link_goes_up_from_the_real_place() {
    let mut h = sample();
    h.insert_link(&p("a/b/c"), "../../lib/deep").unwrap();
    h.insert_link(&p("x/y"), "../a/b/c/..").unwrap();
    // Lexically `x/../a/b/c/..` is `a/b`; physically `a/b/c` is `lib/deep`, so `..` is `lib`.
    assert_eq!(h.canonical(&p("x/y")).unwrap(), Some(p("lib")));
    assert_eq!(text(&h, "x/y/m.lyk").as_deref(), Some("module m"));
}

#[test]
fn link_targets_cannot_traverse_a_file_as_a_directory() {
    let mut h = sample();
    for (link, target) in [
        ("current", "top.lyk/."),
        ("parent", "top.lyk/../lib/m.lyk"),
        ("file_slash", "top.lyk/"),
        ("chain", "alias.lyk/../lib/m.lyk"),
        ("missing_parent", "missing/../top.lyk"),
    ] {
        let path = p(link);
        h.insert_link(&path, target).unwrap();
        assert_eq!(h.stat(&path).unwrap(), Some(Entry::Link));
        assert_eq!(h.read(&path).unwrap(), None, "{target}");
        assert_eq!(h.canonical(&path).unwrap(), None, "{target}");
        assert_eq!(h.list(&path).unwrap(), None, "{target}");
        assert_eq!(h.stat(&path.join("m.lyk").unwrap()).unwrap(), None, "{target}");
    }

    h.insert_link(&p("dir_slash"), "lib//deep//../").unwrap();
    assert_eq!(h.canonical(&p("dir_slash")).unwrap(), Some(p("lib")));
    assert_eq!(text(&h, "dir_slash/m.lyk").as_deref(), Some("module m"));
}

#[test]
fn normalized_paths_read_and_canonicalize_consistently() {
    let mut h = sample();
    h.insert_file(&p("lib/c:notes"), "nested").unwrap();
    let resolved = p("lib/deep").resolve(".././c:notes").unwrap();
    assert_eq!(resolved, p("lib/c:notes"));
    assert_eq!(h.read(&resolved).unwrap().as_deref(), Some(b"nested".as_slice()));
    assert_eq!(h.canonical(&resolved).unwrap(), Some(resolved));
    assert_eq!(p("lib").resolve("../c:notes").unwrap_err().kind, PathErrorKind::Drive);
}

#[test]
fn links_out_of_the_root_are_refused() {
    let mut h = sample();
    h.insert_link(&p("abs"), "/etc/passwd").unwrap();
    h.insert_link(&p("drive"), "C:/Windows/win.ini").unwrap();
    h.insert_link(&p("lib/up2"), "../../outside").unwrap();
    h.insert_link(&p("lib/outdir"), "../..").unwrap();
    h.insert_link(&p("bs"), "..\\x").unwrap();
    for link in ["abs", "drive", "lib/up2", "bs"] {
        assert_eq!(h.stat(&p(link)).unwrap(), Some(Entry::Link), "{link}: shown, not followed");
        assert_eq!(kind_of(h.read(&p(link))), HostErrorKind::Escapes, "{link}");
        assert_eq!(kind_of(h.canonical(&p(link))), HostErrorKind::Escapes, "{link}");
    }
    // Through a directory link that leads out, and in the middle of a path.
    assert_eq!(kind_of(h.list(&p("lib/outdir"))), HostErrorKind::Escapes);
    assert_eq!(kind_of(h.read(&p("lib/outdir/etc/passwd"))), HostErrorKind::Escapes);
    assert_eq!(kind_of(h.stat(&p("lib/outdir/x"))), HostErrorKind::Escapes);
    // The error names the link.
    let e = h.read(&p("lib/up2")).unwrap_err();
    assert_eq!(e.detail, "lib/up2 -> ../../outside");
}

#[test]
fn git_is_refused_by_path_and_through_links() {
    let mut h = sample();
    h.insert_file(&p(".git/config"), "[core]").unwrap();
    h.insert_file(&p("sub/.git/HEAD"), "ref").unwrap();
    h.insert_link(&p("cfg"), ".git/config").unwrap();
    h.insert_link(&p("gitdir"), ".git").unwrap();
    h.insert_link(&p("sub/back"), "../.git/config").unwrap();
    for path in [".git/config", ".git", "sub/.git/HEAD", "no/.git/x"] {
        assert_eq!(kind_of(h.read(&p(path))), HostErrorKind::Git, "{path}");
        assert_eq!(kind_of(h.stat(&p(path))), HostErrorKind::Git, "{path}");
    }
    assert_eq!(kind_of(h.list(&p(".git"))), HostErrorKind::Git);
    for link in ["cfg", "gitdir", "sub/back"] {
        assert_eq!(kind_of(h.read(&p(link))), HostErrorKind::Git, "{link}");
        assert_eq!(kind_of(h.canonical(&p(link))), HostErrorKind::Git, "{link}");
    }
    assert_eq!(kind_of(h.read(&p("gitdir/config"))), HostErrorKind::Git);
    assert_eq!(h.read(&p("sub/back")).unwrap_err().detail, "sub/back -> ../.git/config");
}

#[test]
fn link_cycles_are_refused() {
    let mut h = sample();
    h.insert_link(&p("a"), "b").unwrap();
    h.insert_link(&p("b"), "a").unwrap();
    h.insert_link(&p("self"), "self").unwrap();
    h.insert_link(&p("lib/loop"), ".").unwrap();
    assert_eq!(kind_of(h.read(&p("a"))), HostErrorKind::LinkLoop);
    assert_eq!(kind_of(h.canonical(&p("b"))), HostErrorKind::LinkLoop);
    assert_eq!(kind_of(h.read(&p("self"))), HostErrorKind::LinkLoop);
    // A link to its own directory is a directory cycle, not an error for the host: the core
    // finds it with `canonical` (spec 4.2.3), and a path through it a few times still works.
    assert_eq!(h.canonical(&p("lib/loop")).unwrap(), Some(p("lib")));
    assert_eq!(text(&h, "lib/loop/loop/loop/m.lyk").as_deref(), Some("module m"));
}

/// Listings are sorted by the UTF-8 bytes of the names, and show links without following them.
#[test]
fn listings_are_sorted_by_bytes() {
    let mut h = MemHost::new();
    h.add_root(RootKind::Workspace, "");
    for name in ["b", "B", "a.b", "a-b", "é", "a", "_", "10", "9"] {
        h.insert_file(&p(name), name).unwrap();
    }
    h.insert_dir(&p("d")).unwrap();
    h.insert_link(&p("l"), "a").unwrap();
    let got = h.list(&VPath::root_dir(WS)).unwrap().unwrap();
    let names: Vec<_> = got.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["10", "9", "B", "_", "a", "a-b", "a.b", "b", "d", "l", "é"]);
    assert_eq!(got[0].1, Entry::File { len: 2 });
    assert_eq!(got[10].1, Entry::File { len: 2 }, "é is two bytes");
    assert_eq!(got[8].1, Entry::Dir);
    assert_eq!(got[9].1, Entry::Link);
}

#[test]
fn read_range_reads_a_part() {
    let mut h = MemHost::new();
    h.add_root(RootKind::GdsSearch, "gds");
    h.insert_file(&p("x.gds"), b"0123456789").unwrap();
    let range = |o, l| h.read_range(&p("x.gds"), o, l).unwrap().unwrap().to_vec();
    assert_eq!(range(2, 3), b"234");
    assert_eq!(range(8, 10), b"89");
    assert_eq!(range(10, 1), b"");
    assert_eq!(range(u64::MAX, u64::MAX), b"");
    assert_eq!(h.read_range(&p("no.gds"), 0, 1).unwrap(), None);
}

#[test]
fn building_a_tree() {
    let mut h = sample();
    assert_eq!(kind_of(h.insert_file(&p("top.lyk/x"), "")), HostErrorKind::NotADirectory);
    assert_eq!(kind_of(h.insert_file(&p("pkg/x"), "")), HostErrorKind::NotADirectory);
    assert_eq!(kind_of(h.insert_file(&VPath::root_dir(WS), "")), HostErrorKind::NotAFile);
    let elsewhere = VPath::new(RootId(3), "x").unwrap();
    assert_eq!(kind_of(h.insert_file(&elsewhere, "")), HostErrorKind::NoSuchRoot);
    // A directory already there keeps what it holds; a file replaces it with all it holds.
    h.insert_dir(&p("lib")).unwrap();
    assert_eq!(text(&h, "lib/m.lyk").as_deref(), Some("module m"));
    h.insert_file(&p("lib"), "now a file").unwrap();
    assert_eq!(h.stat(&p("lib/m.lyk")).unwrap(), None);
    assert_eq!(h.read(&p("alias.lyk")).unwrap(), None, "the link now dangles");
    assert!(h.remove(&p("lib")));
    assert!(!h.remove(&p("lib")));
    let blob: Arc<[u8]> = Arc::from(&b"shared"[..]);
    h.insert_blob(&p("s.bin"), Arc::clone(&blob)).unwrap();
    assert!(Arc::ptr_eq(&h.read(&p("s.bin")).unwrap().unwrap(), &blob), "not copied");
    assert!(h.remove(&VPath::root_dir(WS)));
    assert_eq!(h.list(&VPath::root_dir(WS)).unwrap(), Some(vec![]));
}

#[test]
fn deep_directories_are_released_by_drop_remove_and_replacement() {
    let mut h = MemHost::new();
    h.add_root(RootKind::Workspace, "");
    let subtree = p("tree");
    let leaf = p(&format!("tree/{}leaf", "d/".repeat(24_000)));
    let sibling = p("tree/z");
    let data: Arc<[u8]> = Arc::from(b"leaf".as_slice());
    let populate = |h: &mut MemHost| {
        h.insert_blob(&leaf, data.clone()).unwrap();
        h.insert_blob(&sibling, data.clone()).unwrap();
        assert_eq!(h.read(&leaf).unwrap().as_deref(), Some(data.as_ref()));
    };

    populate(&mut h);
    assert!(h.remove(&subtree));
    assert_eq!(Arc::strong_count(&data), 1);
    assert_eq!(h.read(&leaf).unwrap(), None);

    populate(&mut h);
    assert!(h.remove(&p("")));
    assert_eq!(Arc::strong_count(&data), 1);
    assert_eq!(h.stat(&subtree).unwrap(), None);

    populate(&mut h);
    h.insert_file(&subtree, b"replacement").unwrap();
    assert_eq!(Arc::strong_count(&data), 1);
    assert_eq!(h.read(&subtree).unwrap().as_deref(), Some(b"replacement".as_slice()));
    assert!(h.remove(&subtree));

    populate(&mut h);
    drop(h);
    assert_eq!(Arc::strong_count(&data), 1);
}

#[test]
fn paths_are_shown_with_the_root_name() {
    let mut h = MemHost::new();
    let ws = h.add_root(RootKind::Workspace, "chip/");
    let anon = h.add_root(RootKind::Other, "");
    assert_eq!(h.display(&VPath::new(ws, "a/b.lyk").unwrap()), "chip/a/b.lyk");
    assert_eq!(h.display(&VPath::root_dir(ws)), "chip/");
    assert_eq!(h.display(&VPath::new(anon, "a/b.lyk").unwrap()), "a/b.lyk");
    assert_eq!(h.display(&VPath::root_dir(anon)), ".");
    assert_eq!(h.roots().len(), 2);
    assert_eq!(h.roots()[1].kind, RootKind::Other);
}

/// Unsaved buffers over the disk: the upper layer wins name by name, listings merge, links
/// stay in their layer, the roots are the lower layer's.
#[test]
fn an_overlay_prefers_the_upper_layer() {
    let mut disk = MemHost::new();
    disk.add_root(RootKind::Workspace, "ws");
    let pkgs = disk.add_root(RootKind::PackageSearch, "pkgs");
    disk.insert_file(&p("src/a.lyk"), "a on disk").unwrap();
    disk.insert_file(&p("src/b.lyk"), "b on disk").unwrap();
    disk.insert_file(&VPath::new(pkgs, "std/x.lyk").unwrap(), "x").unwrap();
    let mut buffers = MemHost::new();
    buffers.add_root(RootKind::Workspace, "buffers");
    buffers.insert_file(&p("src/a.lyk"), "a edited").unwrap();
    buffers.insert_file(&p("src/c.lyk"), "c new").unwrap();
    let h = Overlay::new(Arc::new(buffers), Arc::new(disk));
    assert_eq!(text(&h, "src/a.lyk").as_deref(), Some("a edited"));
    assert_eq!(text(&h, "src/b.lyk").as_deref(), Some("b on disk"));
    assert_eq!(text(&h, "src/c.lyk").as_deref(), Some("c new"));
    assert_eq!(h.read(&p("src/d.lyk")).unwrap(), None);
    let listed = h.list(&p("src")).unwrap().unwrap();
    let want = [
        ("a.lyk".to_string(), Entry::File { len: 8 }),
        ("b.lyk".to_string(), Entry::File { len: 9 }),
        ("c.lyk".to_string(), Entry::File { len: 5 }),
    ];
    assert_eq!(listed, want);
    // A root the upper layer leaves out is read from below.
    let x = VPath::new(pkgs, "std/x.lyk").unwrap();
    assert_eq!(h.read(&x).unwrap().as_deref(), Some(&b"x"[..]));
    assert_eq!(h.list(&VPath::new(pkgs, "std").unwrap()).unwrap().unwrap().len(), 1);
    assert_eq!(h.display(&x), "pkgs/std/x.lyk");
    assert_eq!(h.roots().len(), 2);
    assert_eq!(h.read_range(&p("src/a.lyk"), 2, 6).unwrap().as_deref(), Some(&b"edited"[..]));
    assert_eq!(h.canonical(&p("src/b.lyk")).unwrap(), Some(p("src/b.lyk")));
}

#[test]
fn an_overlay_lists_the_upper_directory_when_the_lower_entry_is_a_file() {
    let mut lower = sample();
    lower.insert_file(&p("mixed"), "lower file").unwrap();
    let mut upper = MemHost::new();
    upper.add_root(RootKind::Workspace, "");
    upper.insert_file(&p("mixed/child"), "upper child").unwrap();
    let h = Overlay::new(Arc::new(upper), Arc::new(lower));

    assert_eq!(h.stat(&p("mixed")).unwrap(), Some(Entry::Dir));
    assert_eq!(kind_of(h.read(&p("mixed"))), HostErrorKind::NotAFile);
    assert_eq!(h.list(&p("mixed")).unwrap(), Some(vec![("child".into(), Entry::File { len: 11 })]));
    assert_eq!(text(&h, "mixed/child").as_deref(), Some("upper child"));
    assert_eq!(text(&h, "top.lyk").as_deref(), Some("top"));
}

/// A host is shared by parallel generations.
#[test]
fn hosts_are_shared_across_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<MemHost>();
    shared::<Overlay>();
    shared::<Arc<dyn Host>>();
}

/// A walk of the sample tree, recorded for the native/wasm32 comparison.
#[test]
fn a_walk_is_the_same_everywhere() -> std::io::Result<()> {
    let h = sample();
    let mut out = String::new();
    let mut todo = vec![VPath::root_dir(WS)];
    while let Some(dir) = todo.pop() {
        for (name, e) in h.list(&dir).unwrap().unwrap() {
            let path = dir.join(&name).unwrap();
            let real = match h.canonical(&path) {
                Ok(Some(r)) => r.rel().to_string(),
                Ok(None) => "(missing)".to_string(),
                Err(e) => format!("({e})"),
            };
            out.push_str(&format!("{} {e:?} -> {real}\n", h.display(&path)));
            if e == Entry::Dir {
                todo.push(path);
            }
        }
    }
    assert!(out.contains("ws/pkg Link -> lib\n"), "{out}");
    laylark_testkit::record_equal!("walk/sample.txt", out.as_bytes())
}

#[test]
fn overlay_follows_the_selected_layer_for_identity_and_target_metadata() {
    let mut lower = sample();
    let mut upper = sample();
    lower.insert_file(&p("shadow"), "lower").unwrap();
    lower.insert_link(&p("main"), "shadow").unwrap();
    upper.insert_file(&p("shadow"), "edited").unwrap();
    lower.insert_hard_link(&p("alias"), &p("shadow")).unwrap();
    upper.insert_link(&p("alias"), "missing").unwrap();
    lower.insert_link(&p("bad"), "../outside").unwrap();
    upper.insert_link(&p("git"), ".git/config").unwrap();
    let overlay = Overlay::new(Arc::new(upper), Arc::new(lower));
    let target = Some((p("shadow"), Entry::File { len: 5 }));
    assert_eq!(overlay.resolve_entry(&p("main")).unwrap(), target);
    assert_eq!(text(&overlay, "main").as_deref(), Some("lower"));
    assert_eq!(text(&overlay, "alias").as_deref(), Some("lower"));
    assert!(overlay.same_file(&p("main"), &p("alias")).unwrap());
    assert!(!overlay.same_file(&p("main"), &p("shadow")).unwrap());
    for (path, other, kind) in
        [("bad", "shadow", HostErrorKind::Escapes), ("git", "main", HostErrorKind::Git)]
    {
        assert_eq!(kind_of(overlay.same_file(&p(path), &p(other))), kind);
        assert_eq!(kind_of(overlay.same_file(&p(other), &p(path))), kind);
    }
}
