//! Relative cell identity and suppressed speculative failures (14.2.5, 14.4.1).
use laylark_diag::{Kind, RootId, VPath};
use laylark_host::{MemHost, RootKind};
use laylark_netlist::{Collection, Controlled, Dialect::Spice, Input, Netlist, Snapshots, parse};
fn net(text: &str) -> Netlist {
    parse(VPath::new(RootId(0), "top.spi").unwrap(), text.as_bytes(), Spice).unwrap()
}

#[test]
fn instance_identity_is_relative_and_ordered() {
    let nl = net(
        ".subckt t a b\nX1 a u w=2 z=7\nX2 b u z=7 w=1+1\nX3 a u w=3 z=7\n.ends\n.subckt u p w=0\n.ends",
    );
    let t = nl.subckt("t").unwrap();
    let one = t.member("x1", None).unwrap();
    let two = t.member("x2", None).unwrap();
    let three = t.member("x3", None).unwrap();
    assert_eq!(one.cache_key().unwrap(), two.cache_key().unwrap());
    assert_ne!(one.cache_key().unwrap(), three.cache_key().unwrap());
    assert_eq!(
        one.collection_key(Collection::Devices).unwrap(),
        two.collection_key(Collection::Devices).unwrap()
    );
    assert_ne!(
        one.collection_key(Collection::Instances).unwrap(),
        one.collection_key(Collection::Devices).unwrap()
    );
    assert_eq!(nl.root().cache_key().unwrap_err().code.as_str(), "E5-1");
    assert_eq!(nl.root().collection_key(Collection::Params).unwrap_err().code.as_str(), "E5-1");
}

#[test]
fn local_nets_and_group_indices_matter() {
    let nl = net(
        ".subckt s a b\nM1 a g s b n w=2u l=.18u\nM2 b g s b n w=2u l=.18u\nM3 a g s b n l=.18u w=2u\nXx<3:1> a mock\nXy<3:1> a mock\nXz<1:3> a mock\n.ends",
    );
    let s = nl.subckt("s").unwrap();
    let key = |k| s.member(k, None).unwrap().cache_key().unwrap();
    assert_eq!(key("m1"), key("m3"));
    assert_ne!(key("m1"), key("m2"));
    assert_eq!(s.group_key("xx").unwrap(), s.group_key("xy").unwrap());
    assert_ne!(s.group_key("xx").unwrap(), s.group_key("xz").unwrap());
    assert_eq!(s.group_key("m1").unwrap_err().code.as_str(), "E14-5");
}

#[test]
fn controlled_failures_keep_dependencies_and_do_not_poison_reads() {
    let nl = net(
        ".subckt top a b\nX1 a u k=gone\nX2 b u k=gone\nX3 a u k=other\n.ends\n.subckt u p k=1\nM1 p p p p n w=k m=0\n.ends",
    );
    let top = nl.subckt("top").unwrap();
    let dev = |k| top.member(k, None).unwrap().member("m1", None).unwrap();
    let x = dev("x1");
    let before = x.param("w").unwrap_err();
    assert!(matches!(x.controlled_param("w").unwrap(), Controlled::Uneval(_)));
    assert!(matches!(x.controlled_count().unwrap(), Controlled::Uneval(_)));
    assert_eq!(x.cache_key().unwrap(), dev("x2").cache_key().unwrap());
    assert_ne!(x.cache_key().unwrap(), dev("x3").cache_key().unwrap());
    assert_eq!(x.param("w").unwrap_err(), before);
    assert_eq!(x.count().unwrap_err().code.as_str(), "spice:bad-multiplier");
    assert_eq!(x.controlled_param("absent").unwrap_err().code.as_str(), "E14-5");
    let huge = net(".subckt s w=2^65536\n.ends");
    assert_eq!(huge.subckt("s").unwrap().cache_key().unwrap_err().kind, Kind::ResourceAbort);
}

#[test]
fn transitive_changes_invalidate_the_owner() {
    let key = |width| {
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, "test"));
        host.insert_file(&root.join("top.spi").unwrap(), ".inc sub.spi").unwrap();
        host.insert_file(
            &root.join("sub.spi").unwrap(),
            format!(".subckt s a\nM0 a a a a n w={width}u\n.ends"),
        )
        .unwrap();
        let opened = Snapshots::new(&host).open(Input::new(&[root], "top.spi")).unwrap();
        opened.cache_keys(|nl| nl.subckt("s")?.cache_key()).unwrap()
    };
    assert_eq!(key(1).len(), 2);
    assert_eq!(key(1), key(1));
    assert_ne!(key(1), key(2));
}

#[test] // 14.2.1, 14.2.5. The byte-only and explicit host paths agree.
fn keys_match_across_entry_points_and_preserve_unread_differences() {
    let mut host = MemHost::new();
    let root = VPath::root_dir(host.add_root(RootKind::Workspace, "test"));
    let source = ".subckt s a\nm1 a a a a n w=1u $W=2u\n.ends";
    host.insert_file(&root.join("top.spi").unwrap(), source).unwrap();
    let roots = [root];
    let mut cache = Snapshots::new(&host);
    let mut input = Input::new(&roots, "top.spi");
    let opened = cache.open(input).unwrap();
    let keys = opened.cache_keys(|n| n.subckt("s")?.member("m1", None)?.cache_key()).unwrap();
    assert_ne!(keys[0].1, keys[1].1);
    let err = opened
        .read("s/m1/w", |n| {
            let m = n.subckt("s")?.member("m1", None)?;
            Ok((m.loc().clone(), m.param("w")?))
        })
        .unwrap_err();
    assert_eq!(err.code.as_str(), "E14-7");
    input.dialect = Some(Spice);
    input.limits = laylark_netlist::Limits { files: u64::MAX, depth: u64::MAX, bytes: u64::MAX };
    let explicit = cache.open(input).unwrap();
    assert_eq!(
        explicit.single().unwrap().subckt("s").unwrap().cache_key().unwrap(),
        net(source).subckt("s").unwrap().cache_key().unwrap()
    );
}

#[test] // 14.1.4, 14.2.1. Evidence and all keys cover the participating readers.
fn secondary_reader_inputs_invalidate_cache_keys() {
    let load = |extra: &str| {
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, "test"));
        host.insert_file(&root.join("main").unwrap(),"include \"extra\"\nsimulator lang=spectre\nsubckt t (a)\nM0 (a a a a) nch w=2u\nends t").unwrap();
        host.insert_file(&root.join("extra").unwrap(), extra).unwrap();
        Snapshots::new(&host).open(Input::new(&[root], "main")).unwrap()
    };
    let a = load("");
    let b = load("model nch bsim4");
    assert_eq!(a.manifests().map(|(_, m)| m.len()).collect::<Vec<_>>(), [1, 1, 2]);
    assert_ne!(a.h_nl, b.h_nl);
    let keys = |opened: &laylark_netlist::Opened| {
        opened.cache_keys(|nl| nl.subckt("t")?.cache_key()).unwrap()
    };
    assert_ne!(keys(&a)[..2], keys(&b)[..2]);
    assert_ne!(keys(&a)[2], keys(&b)[2]);
    let width = |n: &Netlist| {
        let dev = n.subckt("t")?.member("M0", None)?;
        Ok((dev.loc().clone(), dev.param("w")?))
    };
    assert_eq!(a.read("M0.w", width).unwrap().to_string(), "0.000002");
    assert_eq!(b.read("M0.w", width).unwrap_err().code.as_str(), "E14-7");
}

#[test] // G.5.3. Only relevant ancestor declarations affect a descendant default.
fn descendant_conflicts_are_relative() {
    let nl = net(
        ".subckt u a w=1\n.ends\n.subckt mid a\nX0 a u\n.ends\n.subckt p a w=2\nX1 a mid\n.ends\n.subckt q a\nX2 a mid\n.ends\n.subckt r a w=9 extra=3\nX3 a mid\n.ends\n.subckt plain a unrelated=1\nX4 a mid\n.ends",
    );
    let mid = |p, x| nl.subckt(p).unwrap().member(x, None).unwrap();
    let a = mid("p", "x1");
    let b = mid("q", "x2");
    assert_eq!(
        a.member("x0", None).unwrap().param("w").unwrap_err().code.as_str(),
        "spice:variant-divergence"
    );
    assert_eq!(b.member("x0", None).unwrap().param("w").unwrap(), 1.into());
    assert_ne!(a.cache_key().unwrap(), b.cache_key().unwrap());
    assert_ne!(
        a.collection_key(Collection::Instances).unwrap(),
        b.collection_key(Collection::Instances).unwrap()
    );
    assert_eq!(a.cache_key().unwrap(), mid("r", "x3").cache_key().unwrap());
    assert_eq!(b.cache_key().unwrap(), mid("plain", "x4").cache_key().unwrap());
}

#[test] // G.2.2, H.2.2. Exact values do not erase key lookup semantics.
fn successful_parameters_keep_case_rules() {
    let nl = net(
        ".subckt u a w=1\n.ends\n.subckt p a\nX1 a u w=1\nsimulator lang=spectre\nX2 (a) u w=1\nends",
    );
    let p = nl.subckt("p").unwrap();
    let a = p.member("x1", None).unwrap();
    let b = p.member("X2", None).unwrap();
    assert_eq!(a.param("W").unwrap(), 1.into());
    assert_eq!(b.param("W").unwrap_err().code.as_str(), "E14-5");
    assert_ne!(a.cache_key().unwrap(), b.cache_key().unwrap());
    assert_ne!(
        a.collection_key(Collection::Params).unwrap(),
        b.collection_key(Collection::Params).unwrap()
    );
}

#[test] // 14.2.5. This regression is also run under a 16 MiB WASI memory cap.
fn group_shares_unresolved_program() {
    let nl = net(&format!(".subckt t a\nXarr<0:1023> a box k=gone{}\n.ends", "+1".repeat(1024)));
    let s = nl.subckt("t").unwrap();
    let key = s.group_key("xarr").unwrap();
    assert_eq!(key, s.group_key("xarr").unwrap());
    assert_eq!(
        s.member("xarr", Some(&1023.into())).unwrap().param("k").unwrap_err().code.as_str(),
        "E14-6"
    );
}

#[test] // 3.6.2. Reject an oversized group key before cloning local nets.
fn group_key_budget_is_checked() {
    let nl = net(&format!(".subckt t a\nXarr<0:1023> {} box\n.ends", "a".repeat(8192)));
    let err = nl.subckt("t").unwrap().group_key("xarr").unwrap_err();
    assert_eq!(err.kind, Kind::ResourceAbort);
    assert_eq!(err.code.as_str(), "limit:netlist-memory");
}

#[test] // 14.2.5. The large common program is independent of the element count.
fn full_width_group_with_long_expression() {
    let nl = net(&format!(".subckt t a\nXarr<0:65535> a box k=gone{}\n.ends", "+1".repeat(2048)));
    assert!(nl.subckt("t").unwrap().group_key("xarr").is_ok());
}

#[test] // 14.2.5. Subcircuit bindings are external. Leaf terminals are local.
fn group_identity_retains_only_observable_connections() {
    let nl = net(
        ".subckt t a b\nX1<1:0> a,b box\nX2<1:0> b,a box\nX3<1:0> a,b u\nX4<1:0> b,a u\n.ends\n.subckt u p\n.ends",
    );
    let t = nl.subckt("t").unwrap();
    assert_ne!(t.group_key("x1").unwrap(), t.group_key("x2").unwrap());
    assert_eq!(t.group_key("x3").unwrap(), t.group_key("x4").unwrap());
}
