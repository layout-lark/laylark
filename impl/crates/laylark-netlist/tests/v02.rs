#![forbid(unsafe_code)]
use laylark_diag::VPath;
use laylark_evidence::{Md5Digest, Md5State};
use laylark_host::{Host, MemHost, RootKind};
use laylark_netlist::{Dialect, Input, Limits, OpenError, Opened, Snapshots};
use laylark_num::Num;

fn root(h: &mut MemHost) -> VPath {
    VPath::root_dir(h.add_root(RootKind::NetlistSearch, "grant"))
}
fn put(h: &mut MemHost, root: &VPath, path: &str, text: &str) {
    h.insert_file(&root.join(path).unwrap(), text).unwrap();
}
fn hex(s: &str) -> Md5Digest {
    Md5Digest::from_hex(s).unwrap()
}

#[test]
fn appendix_e3_h_nl_md5() {
    const TOP: &str = r#"* top.sp
.include "sub.sp"
.subckt amp_top INP INN OUT VDD VSS
X1 OUT INP VSS VSS nmos_unit w=2u nf=4
XU<0:1> N0,N1 VSS unit_cap
.ends amp_top
"#;
    const SUB: &str = r#"* sub.sp
.subckt nmos_unit d g s b w=2u nf=4
M0 d g s b nmos_mock w=w nf=nf
.ends nmos_unit
.subckt unit_cap a b c=1p
C0 a b cap_mock c=c
.ends unit_cap
"#;
    let expected = hex("60b14fe480cdaeb99e34e66a9f09e0c6");
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "netlist/top.sp", TOP);
    put(&mut h, &roots[0], "netlist/sub.sp", SUB);
    let mut input = Input::new(&roots, "netlist/top.sp");
    input.dialect = Some(Dialect::Cdl);
    let opened = Snapshots::new(&h).open(input).unwrap();
    assert_eq!(opened.manifest()[0].md5, hex("b02f5256a5566ddbedf17e608dbe617b"));
    assert_eq!(opened.manifest()[1].md5, hex("c1456ba832d39e247e92dd4efe1418ed"));
    let mut independent = Md5State::new().unwrap();
    for part in
        ["cdl\0\0", "0\0netlist/top.sp\0\0", "143\0", TOP, "0\0netlist/sub.sp\0\0", "153\0", SUB]
    {
        independent.update(part.as_bytes()).unwrap();
    }
    assert_eq!(independent.finish().unwrap(), expected);
    assert_eq!(opened.h_nl, expected);
    assert_eq!(
        Opened::replay(&opened.snapshot("main"), None, Limits::default()).unwrap().h_nl,
        expected
    );
}

#[test]
fn aliases_and_ambiguity_for_both_searches() {
    let mut h = MemHost::new();
    let roots = [root(&mut h), root(&mut h), root(&mut h)];
    for (file, body) in [("dir/main", ".inc fallback"), ("fallback", ".param x=2")] {
        put(&mut h, &roots[1], file, body);
        let a = roots[1].join(file).unwrap();
        let b = roots[2].join(file).unwrap();
        h.insert_hard_link(&b, &a).unwrap();
        assert!(h.same_file(&a, &b).unwrap());
    }
    let mut input = Input::new(&roots, "dir/main");
    input.dialect = Some(Dialect::Spice);
    let mut cache = Snapshots::new(&h);
    let opened = cache.open(input).unwrap();
    assert_eq!(opened.root_file_root_index, 1);
    assert_eq!(opened.manifest()[1].root_index, 1);
    assert_eq!(
        opened.include_map[&((1, "dir/main".into()), "fallback".into())],
        (1, "fallback".into())
    );
    let mut other = input;
    other.roots = &roots[2..];
    assert_ne!(cache.open(other).unwrap().h_nl, opened.h_nl);
    assert_eq!(cache.reads().count(), 2);
    for (path, text) in [("dir/main", ".inc fallback"), ("fallback", ".param x=2")] {
        let mut different = h.clone();
        put(&mut different, &roots[2], path, text);
        let Err(OpenError::Diagnostic(d)) = Snapshots::new(&different).open(input) else {
            panic!()
        };
        assert_eq!(d.code.as_str(), "E14-1");
    }
}

#[test]
fn offline_same_relative_name_and_authoritative_include_map() {
    let bundle = {
        let mut h = MemHost::new();
        let roots = [root(&mut h), root(&mut h)];
        put(&mut h, &roots[0], "left", ".inc params\n.inc right");
        put(&mut h, &roots[1], "right", ".inc params");
        put(&mut h, &roots[0], "params", ".param a=3");
        put(&mut h, &roots[1], "params", ".param b=4");
        let mut input = Input::new(&roots, "left");
        input.dialect = Some(Dialect::Spice);
        Snapshots::new(&h).open(input).unwrap().snapshot("main")
    };
    assert_eq!(bundle.files.len(), 4);
    let opened = Opened::replay(&bundle, None, Limits::default()).unwrap();
    let nl = opened.single().unwrap().root();
    assert_eq!(nl.param("a").unwrap(), 3.into());
    assert_eq!(nl.param("b").unwrap(), 4.into());
    let mut tampered = bundle;
    tampered.include_map.insert(((1, "right".into()), "params".into()), (0, "params".into()));
    assert!(Opened::replay(&tampered, None, Limits::default()).is_err());
}

#[test]
fn offline_demand_only_diagnostics_and_rounding() {
    let bundle = {
        let mut h = MemHost::new();
        let roots = [root(&mut h)];
        put(
            &mut h,
            &roots[0],
            "main",
            "*.MEGA\n.param bad=gone diff=1M x='sqrt(2)' y='sqrt(9/4)'\n.subckt t a b\nm1 a b a b nch m=0\n.ends",
        );
        Snapshots::new(&h).open(Input::new(&roots, "main")).unwrap().snapshot("sch")
    };
    let opened = Opened::replay(&bundle, None, Limits::default()).unwrap();
    for (key, code) in [("bad", "E14-6"), ("diff", "E14-7"), ("x", "E14-6")] {
        assert_eq!(
            opened
                .read(key, |nl| Ok((nl.root().loc().clone(), nl.root().param(key)?)))
                .unwrap_err()
                .code
                .as_str(),
            code
        );
    }
    let err = opened
        .read("count", |nl| {
            let member = nl.subckt("t")?.member("m1", None)?;
            Ok((member.loc().clone(), member.count()?))
        })
        .unwrap_err();
    assert_eq!(err.code.as_str(), "spice:bad-multiplier");
    let grid = Num::ratio(1, 10).unwrap();
    let rounded = Opened::replay(&bundle, Some(&grid), Limits::default()).unwrap();
    for (key, want) in [("x", Num::ratio(14, 10).unwrap()), ("y", Num::ratio(3, 2).unwrap())] {
        assert_eq!(
            rounded.read(key, |nl| Ok((nl.root().loc().clone(), nl.root().param(key)?))).unwrap(),
            want
        );
    }
}

#[test]
fn netlist_map_is_preflighted_and_replaces_whole_entries() {
    use laylark_diag::{Context, PreflightStage};
    use std::collections::BTreeMap;
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "actual", ".param x=1");
    let mut source = Input::new(&roots, "/invalid");
    source.dialect = Some(Dialect::Cdl);
    source.md5 = Some("invalid");
    source.section = Some("absent");
    let mut cache = Snapshots::new(&h);
    let declared = BTreeMap::from([("sch".into(), source)]);
    let mut overrides = BTreeMap::from([
        ("sch".into(), Input::new(&roots, "actual")),
        ("unused/~".into(), Input::new(&[], "missing")),
    ]);
    let Err(OpenError::Diagnostic(d)) = cache.open_declared(&BTreeMap::new(), &overrides) else {
        panic!()
    };
    assert_eq!(
        d.context,
        Some(Context::ConfigPreflight {
            stage: PreflightStage::NetlistMap,
            json_pointer: "/netlist_map/unused~1~0/roots".into()
        })
    );
    assert_eq!(cache.reads().count(), 0);
    overrides.get_mut("unused/~").unwrap().roots = &roots;
    let nets = cache.open_declared(&declared, &overrides).unwrap();
    assert_eq!(nets.len(), 1);
    assert_eq!(nets["sch"].dialect, None);
    assert_eq!(nets["sch"].section, None);
}

#[test]
fn omitted_format_hashes_spectre_only_transitive_input_and_replays_it() {
    let open = |body: &str| {
        let mut h = MemHost::new();
        let roots = [root(&mut h)];
        put(&mut h, &roots[0], "main", "include \"extra.scs\"");
        put(&mut h, &roots[0], "extra.scs", body);
        Snapshots::new(&h).open(Input::new(&roots, "main")).unwrap()
    };
    let a = open("parameters x=1");
    let b = open("parameters y=2");
    let read = |o: &Opened| {
        o.read("x", |nl| Ok((nl.root().loc().clone(), nl.root().param("x")?))).unwrap_err()
    };
    assert_eq!(read(&a).code.as_str(), "E14-7");
    assert_eq!(read(&b).code.as_str(), "E14-5");
    assert_eq!(a.manifests().map(|(_, m)| m.len()).collect::<Vec<_>>(), [1, 1, 2]);
    assert_eq!(a.manifest().len(), 2);
    assert_eq!(a.files().len(), 2);
    assert_eq!(a.include_map.len(), 1);
    assert_ne!(a.h_nl, b.h_nl);
    let mut hash = Md5State::new().unwrap();
    for part in [
        "\0\0",
        "0\0main\0\0",
        "19\0",
        "include \"extra.scs\"",
        "0\0extra.scs\0\0",
        "14\0",
        "parameters x=1",
    ] {
        hash.update(part.as_bytes()).unwrap();
    }
    assert_eq!(a.h_nl, hash.finish().unwrap());
    let mut bundle = a.snapshot("sch");
    assert_eq!(
        read(&Opened::replay(&bundle, None, Limits::default()).unwrap()).code.as_str(),
        "E14-7"
    );
    bundle.files = b.snapshot("sch").files;
    assert!(Opened::replay(&bundle, None, Limits::default()).is_err());
}

fn expect_path_error(result: Result<Opened, OpenError>) {
    let Err(OpenError::Diagnostic(err)) = result else { panic!("{result:?}") };
    assert_eq!(err.code.as_str(), "E14-1");
}

#[test]
fn spectre_only_includes_cannot_evade_path_checks() {
    let mut h = MemHost::new();
    let roots = [root(&mut h), root(&mut h)];
    for r in &roots {
        put(&mut h, r, "extra.scs", "parameters x=1");
    }
    for path in ["missing.scs", "/extra.scs", ".git/extra.scs", "../../extra.scs", "extra.scs"] {
        put(&mut h, &roots[0], "dir/main", &format!("include \"{path}\""));
        expect_path_error(Snapshots::new(&h).open(Input::new(&roots, "dir/main")));
    }
}

#[test]
fn overlay_lookups_use_original_name_and_canonical_provenance() {
    use laylark_host::Overlay;
    use std::sync::Arc;
    let mut lower = MemHost::new();
    let roots = [root(&mut lower), root(&mut lower)];
    let mut upper = MemHost::new();
    root(&mut upper);
    root(&mut upper);
    let shadow = roots[0].join("shadow").unwrap();
    lower.insert_link(&roots[0].join("main").unwrap(), "shadow").unwrap();
    lower.insert_file(&shadow, ".param x=1").unwrap();
    upper.insert_file(&shadow, ".param x=22").unwrap();
    let alias = roots[1].join("main").unwrap();
    lower.insert_hard_link(&alias, &shadow).unwrap();
    upper.insert_link(&alias, "dangling").unwrap();
    for (name, target) in [("bad", "../outside"), ("git", ".git/file")] {
        put(&mut upper, &roots[0], name, "");
        lower.insert_link(&roots[1].join(name).unwrap(), target).unwrap();
    }
    let host = Overlay::new(Arc::new(upper), Arc::new(lower));
    let mut cache = Snapshots::new(&host);
    for (name, value) in [("shadow", 22), ("main", 1)] {
        let mut input = Input::new(&roots, name);
        input.dialect = Some(Dialect::Spice);
        let opened = cache.open(input).unwrap();
        assert_eq!(opened.manifest()[0].path, shadow);
        assert_eq!(opened.single().unwrap().root().param("x").unwrap(), value.into());
    }
    assert_eq!(cache.reads().count(), 2);
    for name in ["bad", "git"] {
        expect_path_error(cache.open(Input::new(&roots, name)));
    }
}

#[test]
fn rounding_is_observable_only_for_ordinary_demanded_operations() {
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(
        &mut h,
        &roots[0],
        "main",
        ".subckt t a b\nm1 a b a b nch p='sqrt(2)' q='sqrt(4)' m='ceil(sqrt(2))'\n.ends",
    );
    let grid = Num::ratio(1, 10).unwrap();
    let mut input = Input::new(&roots, "main");
    input.rounding = Some(&grid);
    let opened = Snapshots::new(&h).open(input).unwrap();
    let mut events = Vec::new();
    opened.cache_keys(|nl| nl.subckt("t")?.member("m1", None)?.cache_key()).unwrap();
    let value = opened
        .read_with_events("p", &mut events, |nl, log| {
            let m = nl.subckt("t")?.member("m1", None)?;
            m.controlled_param("p")?;
            m.controlled_count()?;
            assert_eq!(m.param_with_events("q", log)?, 2.into());
            assert!(log.is_empty());
            Ok((m.loc().clone(), m.param_with_events("p", log)?))
        })
        .unwrap();
    assert_eq!(value, Num::ratio(7, 5).unwrap());
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.rounded, value);
    assert_eq!(event.file.rel(), "main");
    assert_eq!(event.line, 2);
    assert_eq!(event.instance_path, "t/m1");
    assert_eq!(event.param, "p");
    let count = opened
        .read_with_events("count", &mut events, |nl, log| {
            let m = nl.subckt("t")?.member("m1", None)?;
            Ok((m.loc().clone(), m.count_with_events(log)?))
        })
        .unwrap();
    assert_eq!(count, 2.into());
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].param, "m");
}

#[test]
fn replay_repeats_excluded_attempts_with_their_own_includes() {
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "main", "include \"extra.scs\"");
    put(&mut h, &roots[0], "extra.scs", "subckt broken (a)");
    let opened = Snapshots::new(&h).open(Input::new(&roots, "main")).unwrap();
    let mut bundle = opened.snapshot("sch");
    assert_eq!(bundle.participating_dialects, ["spice", "cdl"]);
    assert_eq!(bundle.files.len(), 2);
    assert_eq!(bundle.include_map.len(), 1);
    let replayed = Opened::replay(&bundle, None, Limits::default()).unwrap();
    assert!(opened.dialects().eq(replayed.dialects()));
    assert_eq!(replayed.excluded[0].0, Dialect::Spectre);
    let tiny = Limits { files: 1, ..Limits::default() };
    let Err(OpenError::Diagnostic(err)) = Opened::replay(&bundle, None, tiny) else { panic!() };
    assert_eq!(err.kind, laylark_diag::Kind::ResourceAbort);
    let mut missing = bundle.clone();
    missing.include_map.clear();
    expect_path_error(Opened::replay(&missing, None, Limits::default()));
    bundle.participating_dialects.push("spectre".into());
    expect_path_error(Opened::replay(&bundle, None, Limits::default()));
}

#[test]
fn replay_derives_the_dialects_before_checking_the_reported_set() {
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "main", "*.MEGA\n.param diff=1M\n");
    let live = Snapshots::new(&h).open(Input::new(&roots, "main")).unwrap();
    let check = |opened: &Opened| {
        assert_eq!(opened.dialects().collect::<Vec<_>>(), [Dialect::Spice, Dialect::Cdl]);
        let err = opened
            .read("diff", |nl| Ok((nl.root().loc().clone(), nl.root().param("diff")?)))
            .unwrap_err();
        assert_eq!(err.code.as_str(), "E14-7");
    };
    check(&live);
    let mut bundle = live.snapshot("sch");
    bundle.participating_dialects.reverse();
    check(&Opened::replay(&bundle, None, Limits::default()).unwrap());
    for names in [vec!["spice"], vec!["spice", "spectre"], vec!["spice", "spice"]] {
        bundle.participating_dialects = names.into_iter().map(String::from).collect();
        assert_eq!(bundle.h_nl_md5, live.h_nl);
        expect_path_error(Opened::replay(&bundle, None, Limits::default()));
    }
}

#[test]
fn ordinary_reads_retain_rounding_before_an_undefined_dependency() {
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "main", ".param broken='sqrt(2) + gone'\n");
    let grid = Num::ratio(1, 10).unwrap();
    let mut input = Input::new(&roots, "main");
    input.rounding = Some(&grid);
    let live = Snapshots::new(&h).open(input).unwrap();
    let replayed = Opened::replay(&live.snapshot("sch"), Some(&grid), Limits::default()).unwrap();
    for opened in [&live, &replayed] {
        let mut events = Vec::new();
        let error = opened
            .read_with_events("broken", &mut events, |nl, log| {
                Ok((nl.root().loc().clone(), nl.root().param_with_events("broken", log)?))
            })
            .unwrap_err();
        assert_eq!(error.code.as_str(), "E14-6");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].param, "broken");
        assert_eq!(events[0].rounded, Num::ratio(7, 5).unwrap());
    }
}

#[test]
fn replay_has_the_bytes_that_failed_lexing_during_a_probe() {
    let mut h = MemHost::new();
    let roots = [root(&mut h)];
    put(&mut h, &roots[0], "main", "include \"extra.scs\"");
    put(&mut h, &roots[0], "extra.scs", "include \"invalid.scs\"");
    h.insert_file(&roots[0].join("invalid.scs").unwrap(), [0xff]).unwrap();
    let live = Snapshots::new(&h).open(Input::new(&roots, "main")).unwrap();
    let mut bundle = live.snapshot("sch");
    assert_eq!(bundle.files.len(), 3);
    assert_eq!(bundle.include_map.len(), 2);
    let replay = Opened::replay(&bundle, None, Limits::default()).unwrap();
    assert!(replay.dialects().eq(live.dialects()));
    assert_eq!(replay.excluded[0].1.code, live.excluded[0].1.code);
    bundle.files.remove(&(0, "invalid.scs".into()));
    expect_path_error(Opened::replay(&bundle, None, Limits::default()));
}
