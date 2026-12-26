//! Host snapshots and logical netlist expansion (14.1.3-4, 14.2.1, 14.6.1).
use laylark_diag::{Kind, Loc, VPath};
use laylark_host::{Blob, Entry, Host, HostError, MemHost, Root, RootKind};
use laylark_netlist::{Dialect::*, Input, Snapshots, parse};
use laylark_num::Num;
use std::sync::atomic::{AtomicU32, Ordering};

fn workspace(files: &[(&str, &str)]) -> (MemHost, VPath) {
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "workspace"));
    for (name, bytes) in files {
        host.insert_file(&root.join(name).unwrap(), bytes).unwrap();
    }
    (host, root)
}

#[test] // G.4.1, G.6.2, H.4.1, H.6.2
fn subcircuits_must_close_in_their_own_expansion() {
    for (main, path, body, line) in [
        (
            ".lib corners.lib S1\n.param leaked=99\n.lib corners.lib S2",
            "corners.lib",
            ".lib S1\n.subckt broken a\n.endl\n.lib S2\n.ends broken\n.endl",
            2,
        ),
        (".include \"sub.spi\"\nV1 a 0 1", "sub.spi", ".subckt inner a", 1),
    ] {
        let (host, root) = workspace(&[("main.spi", main), (path, body)]);
        let roots = [root];
        let mut input = Input::new(&roots, "main.spi");
        input.dialect = Some(Spice);
        let err = Snapshots::new(&host).open(input).map_err(diagnostic).unwrap_err();
        assert_eq!(err.code.as_str(), "spice:unclosed-subckt");
        let Some(Loc::Text(loc)) = err.loc else { panic!() };
        assert_eq!((loc.path.rel(), loc.start.line, loc.start.col), (path, line, 1));
    }
}

#[test] // G.4.1, G.6.1
fn body_include_preserves_the_callers_subcircuit() {
    let (host, root) = workspace(&[
        ("main.spi", ".subckt s a b\n.include body.spi\n.ends s"),
        ("body.spi", ".param width=2u\nM1 a b a a nch w=width"),
    ]);
    let roots = [root];
    let mut input = Input::new(&roots, "main.spi");
    input.dialect = Some(Spice);
    let opened = Snapshots::new(&host).open(input).unwrap();
    let sub = opened.single().unwrap().subckt("s").unwrap();
    assert_eq!(sub.member("m1", None).unwrap().param("w").unwrap(), 2.into());
}

use laylark_host::HostErrorKind;
struct Counting(MemHost, AtomicU32, Option<(&'static str, HostErrorKind)>);
impl Counting {
    fn fault(&self, p: &VPath, operation: &str) -> Result<(), HostError> {
        if let Some((op, kind)) = self.2
            && op == operation
            && p.rel() == "lib"
        {
            return Err(HostError::new(kind, p, "injected failure"));
        }
        Ok(())
    }
}
impl Host for Counting {
    fn roots(&self) -> &[Root] {
        self.0.roots()
    }
    fn stat(&self, p: &VPath) -> Result<Option<Entry>, HostError> {
        self.fault(p, "stat")?;
        self.0.stat(p)
    }
    fn canonical(&self, p: &VPath) -> Result<Option<VPath>, HostError> {
        self.fault(p, "canonical")?;
        self.0.canonical(p)
    }
    fn list(&self, p: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        self.0.list(p)
    }
    fn read(&self, p: &VPath) -> Result<Option<Blob>, HostError> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.fault(p, "read")?;
        self.0.read(p)
    }
}

#[test] // 14.1.3, 14.2.1, G.6
fn cache_is_shared_but_each_expansion_is_recorded() {
    let (mut host, root) = workspace(&[
        ("design/main", ".include \"sub/first\"\n.inc alias\n.inc sub/first"),
        ("design/sub/first", ".inc second\n.inc fallback"),
        ("design/sub/second", ".param x=1"),
        ("design/second", ".param x=2"),
        ("design/fallback", ".param y=3"),
    ]);
    host.insert_link(&root.join("design/alias").unwrap(), "sub/first").unwrap();
    let host = Counting(host, AtomicU32::new(0), None);
    let roots = [root.join("design").unwrap()];
    let mut cache = Snapshots::new(&host);
    let input = Input::new(&roots, "main");
    let opened = cache.open(input).unwrap();
    assert_eq!(opened.dialects().collect::<Vec<_>>(), [Spice, Cdl]);
    assert_eq!(opened.excluded[0].0, Spectre);
    assert_eq!(
        opened.manifest().iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(),
        [
            "main",
            "sub/first",
            "sub/second",
            "fallback",
            "sub/first",
            "sub/second",
            "fallback",
            "sub/first",
            "sub/second",
            "fallback"
        ]
    );
    for (key, want) in [("x", 1), ("y", 3)] {
        let value = opened
            .read(key, |n| Ok((n.root().parameter(key)?.loc.clone(), n.root().param(key)?)))
            .unwrap();
        assert_eq!(value, want.into());
    }
    let again = cache.open(input).unwrap();
    assert_eq!(again.h_nl, opened.h_nl);
    assert_eq!(host.1.load(Ordering::Relaxed), 4);
    assert_eq!(cache.reads().count(), 4);
}

#[test] // 14.6.1. A canonical link must remain within the configured directories.
fn path_boundaries_and_ambiguity() {
    let (mut host, root) = workspace(&[
        ("a/main", ".inc lib"),
        ("a/sub/amb", ".inc lib"),
        ("a/lib", ""),
        ("b/lib", ""),
        ("outside", ""),
        ("a/escape", ".inc ../outside"),
        ("a/link", ".inc secret"),
        ("a/missing", ".inc nofile"),
        ("a/broken", ".inc loop"),
    ]);
    host.insert_link(&root.join("a/secret").unwrap(), "../outside").unwrap();
    host.insert_link(&root.join("a/loop").unwrap(), "loop").unwrap();
    let roots = [root.join("a").unwrap(), root.join("b").unwrap()];
    let mut cache = Snapshots::new(&host);
    for path in [
        "lib",
        "sub/amb",
        "missing",
        "link",
        "broken",
        "escape",
        "../outside",
        "/main",
        "C:/main",
        "a\\main",
        ".git/../main",
        "none",
    ] {
        let mut input = Input::new(&roots, path);
        input.dialect = Some(Spice);
        let err = cache.open(input).map_err(diagnostic).unwrap_err();
        assert_eq!(err.code.as_str(), "E14-1", "{path}");
        if path == "missing" {
            assert!(matches!(err.loc, Some(Loc::Text(_))))
        }
    }
    // Relative hits take priority over fallback roots.
    assert!(cache.open(Input::new(&roots, "main")).is_ok());
}

#[test] // G.6.2-4, H.6.2-3
fn sections_are_local_and_cycles_include_the_section() {
    let (host, root) = workspace(&[
        ("main", ".lib \"corners.lib\" TT"),
        (
            "corners.lib",
            ".param outside=9\n.lib TT\n.lib corners.lib common\n.param chosen=v\n.endl tt\n.lib COMMON\n.param v=2\n.endl\n.lib FF\n.inc missing\n.endl",
        ),
        ("spectre", "library demo\nsection TT\nparameters tag=1M\nendsection TT\nendlibrary demo"),
    ]);
    let roots = [root];
    let mut cache = Snapshots::new(&host);
    let mut input = Input::new(&roots, "main");
    input.dialect = Some(Spice);
    let opened = cache.open(input).unwrap();
    let nl = opened.single().unwrap();
    assert_eq!(nl.root().param("chosen").unwrap(), 2.into());
    assert!(nl.root().param("outside").is_err());
    assert_eq!(
        opened.manifest().iter().map(|f| f.section.as_deref()).collect::<Vec<_>>(),
        [None, Some("tt"), Some("common")]
    );
    assert_eq!(nl.root().parameter("v").unwrap().loc.start.line, 7);
    input.path = "spectre";
    input.section = Some("TT");
    input.dialect = Some(Spectre);
    assert_eq!(
        cache.open(input).unwrap().single().unwrap().root().param("tag").unwrap(),
        1_000_000.into()
    );
    input.section = Some("tt");
    assert_eq!(
        cache.open(input).map_err(diagnostic).unwrap_err().code.as_str(),
        "spectre:section-not-found"
    );
}

#[test] // G.11.1, H.11.1
fn section_diagnostics() {
    for (d, text, section, code) in [
        (Spice, ".lib TT\n.endl", None, "spice:section-required"),
        (Cdl, ".lib \"file\"", None, "cdl:lib-without-section"),
        (Spice, ".lib TT\n.endl\n.lib tt\n.endl", Some("TT"), "spice:duplicate-section"),
        (Spice, ".lib TT", Some("TT"), "spice:unclosed-section"),
        (Spice, ".lib TT\n.endl FF", None, "spice:section-mismatch"),
        (Spice, ".inc main", None, "spice:include-cycle"),
        (Spice, ".inc lib", None, "spice:include-with-sections"),
        (Spice, ".param x=2", Some("TT"), "spice:section-without-sections"),
        (Spectre, "section TT\nsection FF", None, "spectre:nested-section"),
        (
            Spectre,
            "section TT\nendsection\nsection TT\nendsection",
            None,
            "spectre:duplicate-section",
        ),
        (
            Spectre,
            "section TT\ninclude \"main\" section=TT\nendsection",
            Some("TT"),
            "spectre:include-cycle",
        ),
        (Spectre, "include \"other\"", None, "spectre:include-cycle"),
        (Spectre, "include \"other\" section=TT", None, "spectre:section-not-found"),
    ] {
        let (host, root) =
            workspace(&[("main", text), ("lib", ".lib TT\n.endl"), ("other", "include \"main\"")]);
        let roots = [root];
        let mut input = Input::new(&roots, "main");
        input.dialect = Some(d);
        input.section = section;
        assert_eq!(
            Snapshots::new(&host).open(input).map_err(diagnostic).unwrap_err().code.as_str(),
            code
        );
    }
}

#[test] // 14.1.4. Compare only what was actually requested.
fn undeclared_format() {
    let (host, root) = workspace(&[
        (
            "main",
            "*.MEGA\n.param z=1M a=7 bad=gone\n.subckt t a b\nm1 a b a b nch w=1u $W=2u $L=1u\n.ends",
        ),
        ("none", ".if 1"),
    ]);
    let roots = [root];
    let mut cache = Snapshots::new(&host);
    let opened = cache.open(Input::new(&roots, "main")).unwrap();
    assert!(opened.single().is_none());
    let top = |key: &str| {
        opened.read(key, |n| Ok((n.root().parameter(key)?.loc.clone(), n.root().param(key)?)))
    };
    assert_eq!(top("a").unwrap(), 7.into());
    assert_eq!(top("z").unwrap_err().code.as_str(), "E14-7");
    let all = top("bad").unwrap_err();
    assert_eq!(all.code.as_str(), "E14-6");
    assert_eq!(all.related.len(), 1);
    for key in ["w", "l"] {
        let err = opened
            .read(&format!("t/m1/{key}"), |n| {
                let m = n.subckt("t")?.member("m1", None)?;
                Ok((m.parameter(key)?.loc.clone(), m.param(key)?))
            })
            .unwrap_err();
        assert_eq!(err.code.as_str(), "E14-7");
        assert_eq!(err.related.len(), 1);
        let Some(Loc::Text(loc)) = err.loc else { panic!() };
        assert_eq!(loc.start.line, 4);
    }
    let keys = opened.read("keys", |n| {
        let m = n.subckt("t")?.member("m1", None)?;
        Ok((m.loc().clone(), m.parameters().iter().map(|p| p.name.clone()).collect::<Vec<_>>()))
    });
    assert_eq!(keys.unwrap_err().code.as_str(), "E14-7");
    let err = cache.open(Input::new(&roots, "none")).map_err(diagnostic).unwrap_err();
    assert_eq!(err.code.as_str(), "E14-7");
    assert_eq!(err.related.len(), 3);
}

#[test] // 14.2.1, 14.6.1. Main MD5 and logical MD5 have different inputs.
fn digests_and_expansion_limits() {
    let (host, root) =
        workspace(&[("main", ".inc lib\n.inc lib"), ("lib", ".param p=1"), ("empty", "")]);
    let roots = [root];
    let mut cache = Snapshots::new(&host);
    let mut input = Input::new(&roots, "empty");
    input.md5 = Some("D41D8CD98F00B204E9800998ECF8427E");
    let unknown = cache.open(input).unwrap().h_nl;
    input.dialect = Some(Spice);
    assert_ne!(cache.open(input).unwrap().h_nl, unknown);
    for md5 in ["abcd", "00000000000000000000000000000000"] {
        input.md5 = Some(md5);
        assert_eq!(cache.open(input).map_err(diagnostic).unwrap_err().code.as_str(), "E14-1");
    }
    input = Input::new(&roots, "main");
    input.limits.depth = 1;
    assert_eq!(
        cache.open(input).map_err(diagnostic).unwrap_err().code.as_str(),
        "limit:netlist-depth"
    );
    input.limits.depth = 2;
    input.limits.files = 2;
    assert_eq!(
        cache.open(input).map_err(diagnostic).unwrap_err().code.as_str(),
        "limit:netlist-files"
    );
    input.limits.files = 3;
    input.limits.bytes = 36;
    let err = cache.open(input).map_err(diagnostic).unwrap_err();
    assert_eq!(err.kind, Kind::ResourceAbort);
    assert_eq!(err.code.as_str(), "limit:netlist-bytes");
    input.limits.bytes = 37;
    let old = cache.open(input).unwrap();
    let (changed, _) = workspace(&[("main", ".inc lib\n.inc lib"), ("lib", ".param p=2")]);
    let new = Snapshots::new(&changed).open(input).unwrap();
    assert_eq!(old.manifest()[0].md5, new.manifest()[0].md5);
    assert_ne!(old.h_nl, new.h_nl);
}

#[test] // G.2.6, H.2.5. Switching is local to the include.
fn source_dialects() {
    let (host, root) = workspace(&[
        (
            "main",
            "simulator lang=spectre\ninclude \"legacy\"\nparameters after=1M\nsubckt Case (a)\nends Case",
        ),
        (
            "legacy",
            "parameters inherited=1M\nsimulator lang=spice\n.subckt LOWER a\nM0 a a a a mos w=1u mult=2\n.ends\n.param inner=1M",
        ),
    ]);
    let roots = [root];
    let mut input = Input::new(&roots, "main");
    input.dialect = Some(Spice);
    let opened = Snapshots::new(&host).open(input).unwrap();
    let nl = opened.single().unwrap();
    for k in ["inherited", "after"] {
        assert_eq!(nl.root().param(k).unwrap(), 1_000_000.into())
    }
    assert_eq!(nl.root().param("INNER").unwrap(), Num::ratio(1, 1000).unwrap());
    assert!(nl.subckt("Case").is_ok());
    assert!(nl.subckt("case").is_err());
    assert_eq!(nl.subckt("LOWER").unwrap().member("M0", None).unwrap().count().unwrap(), 2.into());
    assert!(parse(roots[0].clone(), b".include lib", Spice).is_err());
    assert!(parse(roots[0].clone(), b"parameters x=1 \\\nsimulator lang=spice", Spectre).is_err());
}

#[test] // G.6.2, G.8.1, H.2.5. See ISSUES.md for prototype differences.
fn selected_directives_and_switched_multipliers() {
    let (host, root) = workspace(&[(
        "main",
        ".lib FF\n*.MEGA\n*.BUSDELIMITER []\n.endl\n.lib TT\n.param x=1M\n.subckt s a<1:0>\n.ends\n.endl",
    )]);
    let roots = [root];
    let mut input = Input::new(&roots, "main");
    input.dialect = Some(Cdl);
    input.section = Some("TT");
    let opened = Snapshots::new(&host).open(input).unwrap();
    let nl = opened.single().unwrap();
    assert_eq!(nl.root().param("x").unwrap(), Num::ratio(1, 1000).unwrap());
    assert_eq!(nl.subckt("s").unwrap().definition().unwrap().ports, ["a<1>", "a<0>"]);
    let switched = parse(
        roots[0].clone(),
        b"simulator lang=spice\n.subckt s a\nM1 a a a a nch m=2 mult=3\n.ends",
        Spectre,
    )
    .unwrap();
    assert_eq!(
        switched.subckt("s").unwrap().member("M1", None).unwrap().count().unwrap(),
        6.into()
    );
}

fn diagnostic(e: laylark_netlist::OpenError) -> Box<laylark_diag::Diagnostic> {
    match e {
        laylark_netlist::OpenError::Diagnostic(d) => d,
        _ => panic!("unexpected host failure {e:?}"),
    }
}

#[test] // I-01 section 3, 14.1.4. Infrastructure failures must end dialect selection.
fn host_failures_do_not_become_exclusions() {
    use HostErrorKind::*;
    for operation in ["read", "canonical", "stat"] {
        for kind in [Io, NoSuchRoot, Git, Escapes, LinkLoop, NotAFile, NotADirectory] {
            let (host, root) = workspace(&[("main", ".inc lib"), ("lib", ".param p=1")]);
            let host = Counting(host, AtomicU32::new(0), Some((operation, kind)));
            let roots = [root];
            for d in [None, Some(Spice)] {
                let mut input = Input::new(&roots, "main");
                input.dialect = d;
                let e = Snapshots::new(&host).open(input).unwrap_err();
                if matches!(kind, Io | NoSuchRoot) {
                    let laylark_netlist::OpenError::Host(host) = e else { panic!("{e:?}") };
                    assert_eq!(host.kind, kind);
                    assert_eq!(host.path.rel(), "lib");
                } else {
                    assert_eq!(diagnostic(e).code.as_str(), "E14-1");
                }
            }
        }
    }
}

#[test] // G.2.6, 14.3.5
fn recursion_uses_the_closing_edges_language() {
    let (host, root) = workspace(&[("main", "simulator lang=spice\n.subckt s a\nX1 a s\n.ends")]);
    let roots = [root];
    let mut input = Input::new(&roots, "main");
    input.dialect = Some(Spectre);
    assert_eq!(
        diagnostic(Snapshots::new(&host).open(input).unwrap_err()).code.as_str(),
        "spice:recursive-subckt"
    );
}

#[test] // G.1.3, H.11.1. Opaque bodies cannot span sections, switches or EOF.
fn simulation_blocks_must_close_at_boundaries() {
    for (d, section, text, line, code) in [
        (
            Spectre,
            None,
            "statistics {\nprocess { vary x }\nsubckt S (a)\nends S",
            1,
            "spectre:unclosed-brace",
        ),
        (Spectre, None, "model nch bsim4 {", 1, "spectre:unclosed-brace"),
        (Spice, None, ".control\ntran 1n 10n\n.subckt s a\n.ends s", 1, "spice:unclosed-control"),
        (
            Spectre,
            Some("TT"),
            "section TT\nstatistics {\nendsection TT\nsection SS\n}\nparameters ghost=9\nendsection",
            2,
            "spectre:unclosed-brace",
        ),
        (
            Spice,
            Some("TT"),
            ".lib TT\n.control\n.endl TT\n.lib SS\n.endc\n.param ghost=9\n.endl",
            2,
            "spice:unclosed-control",
        ),
        (
            Spectre,
            None,
            "statistics {\nsimulator lang=spice\n.subckt s a\n.ends",
            1,
            "spectre:unclosed-brace",
        ),
        (Cdl, None, ".control\nsimulator lang=spectre\nparameters y=1", 1, "cdl:unclosed-control"),
        (
            Spectre,
            None,
            "statistics {\nsimulator lang=spice\nsimulator lang=spectre\n}",
            1,
            "spectre:unclosed-brace",
        ),
    ] {
        let (host, root) = workspace(&[("main", text)]);
        let roots = [root];
        let mut input = Input::new(&roots, "main");
        input.dialect = Some(d);
        input.section = section;
        let err = diagnostic(Snapshots::new(&host).open(input).unwrap_err());
        assert_eq!(err.code.as_str(), code);
        let Some(Loc::Text(loc)) = err.loc else { panic!() };
        assert_eq!(loc.start.line, line);
    }
    let (host, root) = workspace(&[("main", "simulator lang=spectre\nstatistics {")]);
    let err = diagnostic(Snapshots::new(&host).open(Input::new(&[root], "main")).unwrap_err());
    assert_eq!(err.code.as_str(), "E14-7");
    assert_eq!(err.related.len(), 3);
}

#[test]
fn validate_all_effective_roots_and_preserve_infrastructure_errors() {
    use laylark_netlist::OpenError;
    use std::collections::BTreeMap;
    let (h, root) = workspace(&[("main", ".param x=1")]);
    let roots = [root.clone(), root.join("lib").unwrap()];
    let declared = BTreeMap::from([("sch".into(), Input::new(&roots, "main"))]);
    let mut cache = Snapshots::new(&h);
    let err = cache.open_declared(&declared, &BTreeMap::new()).unwrap_err();
    assert_eq!(diagnostic(err).code.as_str(), "E14-1");
    assert_eq!(cache.reads().count(), 0);
    let valid = BTreeMap::from([("sch".into(), Input::new(&roots[..1], "main"))]);
    cache.open_declared(&declared, &valid).unwrap();
    for kind in [HostErrorKind::Io, HostErrorKind::NoSuchRoot] {
        let host = Counting(h.clone(), AtomicU32::new(0), Some(("stat", kind)));
        for (source, external) in [(&declared, &BTreeMap::new()), (&valid, &declared)] {
            let Err(OpenError::Host(e)) = Snapshots::new(&host).open_declared(source, external)
            else {
                panic!()
            };
            assert_eq!(e.kind, kind);
            assert_eq!(e.path, roots[1]);
        }
    }
}
