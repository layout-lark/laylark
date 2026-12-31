use laylark_diag::VPath;
use laylark_eval::{Config, EvalError, GenerateOptions, ReplayError, record, replay};
use laylark_host::{MemHost, RootKind};
use laylark_record::{
    graph::ENTRY,
    sidecar::{ExportId, Sidecar},
};
use laylark_testkit::record_equal;

const SOURCE: &str = r#"from __future__ import laylark_0_2
A=layer(1,0)
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="leaf",tech=T)
def leaf():
    set_bbox(box((0,0),(2,2)))
    place(box((0,0),(1,1)),layer=A)
    assert_width(A,1)
    print("debug")
    int(1.0)
@cell(name="unit",tech=T)
def unit():
    place(leaf(), x=3)
@cell(name="top",tech=T)
def top(arg):
    b=arg[0].bbox()
    place(arg[0])
    place(unit(),x=4)
    place(unit(),x=8)
    place(unit(),flatten=True)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top([leaf()]))
"#;
#[test]
fn bound_recording_and_verified_replay() -> std::io::Result<()> {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "main.lyk").unwrap();
    let cfg = Config::new(path.clone());
    host.insert_file(&path, SOURCE).unwrap();
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let hot =
        replay(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }, &cold).unwrap();
    assert!(hot.generated.cache_hits >= 2);
    assert_eq!(hot.generated.evaluation.warnings.len(), 4);
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let sidecar = Sidecar::open(&bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    index.validate(&sidecar).unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();
    let routes = stored.event_routes(limit).unwrap().unwrap();
    let graph = stored.graph();
    assert_eq!(graph.node(ENTRY).unwrap().logical_generations, 9);
    let root = ids.rows[&ExportId::Generation(0)];
    assert_eq!(root.cold, Some(2));
    assert_eq!(index.structures.len(), 3);
    assert_eq!(graph.read_backs(root.node).unwrap().len(), 2);
    assert_eq!(ids.rows[&ExportId::Generation(2)].node, ids.rows[&ExportId::Generation(4)].node);
    assert_ne!(ids.rows[&ExportId::Generation(2)].cold, ids.rows[&ExportId::Generation(4)].cold);
    assert_eq!(graph.root_generation(0), root.cold);
    assert_eq!(ids.rows[&ExportId::Trial(7)].legacy_seal, Some(7));
    assert!(routes.events.values().any(|r| r.slot == Some(0)));
    assert!(routes.events.values().any(|r| r.donor_element == Some(0)));
    for row in ids.rows.values() {
        let node = graph.node(row.node).unwrap();
        let seg = index.load_segment(&sidecar, node.segment.unwrap(), limit).unwrap();
        assert_eq!(seg.element_count(), node.counts.iter().sum::<u64>());
        for (i, page) in seg.directory().iter().enumerate() {
            let data = index.packed_bytes(&sidecar, page.hash, limit).unwrap();
            let rebuilt = index
                .rebuild_gds_page(
                    row.node,
                    i,
                    &seg,
                    &cold.generated.gds.as_slice(),
                    &laylark_record::blob::MemoryBlobStore::default(),
                )
                .unwrap();
            assert_eq!(data, rebuilt);
        }
        for page in graph.reference_pages(row.node).unwrap() {
            stored.placements(row.node, page.page, &seg, limit).unwrap().unwrap();
        }
    }
    host.insert_file(&path, format!("{SOURCE}# changed\n")).unwrap();
    assert!(matches!(replay(&host, &cfg, &Default::default(), &cold), Err(ReplayError::Mismatch)));
    record_equal!("evaluation.llrec", bytes)
}

#[test]
fn recording_budgets_and_integrity() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(&path, SOURCE).unwrap();
    for cache in [false, true] {
        let opts = GenerateOptions { cache, ..Default::default() };
        let mut cfg = Config::new(path.clone());
        let mut prior = record(&host, &cfg, &opts).unwrap();
        let used = prior.generated.evaluation.usage;
        cfg.limits.memory_bytes = used.memory_bytes;
        cfg.limits.steps = used.steps;
        prior = record(&host, &cfg, &opts).unwrap();
        cfg.limits.memory_bytes -= 1;
        assert!(
            matches!(record(&host,&cfg,&opts),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="limit:memory")
        );
        cfg.limits.memory_bytes += 1;
        cfg.limits.steps -= 1;
        assert!(
            matches!(record(&host,&cfg,&opts),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="limit:steps")
        );
        cfg.limits.steps += 1;
        prior.sidecar[0] ^= 1;
        assert!(matches!(replay(&host, &cfg, &opts, &prior), Err(ReplayError::Mismatch)));
    }
}

#[test]
fn external_mounts_and_signed_layers() -> std::io::Result<()> {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |s: &str| VPath::new(root, s).unwrap();
    let cfg = Config::new(path("main.lyk"));
    host.insert_file(&cfg.entry_path().unwrap(), SOURCE).unwrap();
    let library = laylark_eval::generate(&host, &cfg, &Default::default()).unwrap().gds;
    host.insert_file(&path("a.gds"), library).unwrap();
    let body = r#"@cell(name="wrapper",tech=T)
def wrapper():
    place(box((0,0),(1,1)),layer=layer(-1,0))
    place(gds_file("a.gds",prefix="M_",layers={(1,0):A}))
    set_bbox(box((0,0),(5,5)))
    set_bbox(box((0,0),(6,6)))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    x=wrapper()
    place(wrapper())
"#;
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{}{body}", SOURCE.split_once("@cell").unwrap().0),
    )
    .unwrap();
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let hot =
        replay(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }, &cold).unwrap();
    assert_eq!(hot.generated.evaluation.usage.steps, cold.generated.evaluation.usage.steps);
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let file = Sidecar::open(&bytes, limit).unwrap();
    let reader = file.load_graph(limit).unwrap();
    let node = reader.graph().roots()[0];
    let index = file.content_index(limit).unwrap().unwrap();
    let payload = index
        .packed_bytes(&file, reader.graph().node(node).unwrap().annotations.unwrap(), limit)
        .unwrap();
    let data = String::from_utf8(payload).unwrap();
    assert!(data.contains("\"special_layer_shapes\":[{\"datatype\":0,\"layer\":-1"));
    record_equal!("mount.llrec", bytes)
}

#[test]
fn complete_interval_matches_the_requested_occurrence() -> std::io::Result<()> {
    use laylark_eval::{TraceRequest, replay_interval};
    use laylark_record::{
        Hash,
        prov::{CompleteProvenance, RerunIdentity},
    };
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let cfg = Config::new(VPath::new(root, "scene.lyk").unwrap());
    let body = r#"def draw(x):
    place(box((0,0),(1,1)),x=x,layer=A)
@cell(name="unit",tech=T)
def unit():
    for j in range(3):
        draw(j)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    first=unit()
    last=unit()
    place(last)
"#;
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{}{body}", SOURCE.split_once("@cell").unwrap().0),
    )
    .unwrap();
    let opts = GenerateOptions { cache: true, ..Default::default() };
    let recording = record(&host, &cfg, &opts).unwrap();
    assert_eq!(recording.generated.cache_hits, 1);
    let bytes = recording.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let sidecar = Sidecar::open(&bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let node = stored.graph().roots()[0];
    let expected = RerunIdentity {
        segment: stored.graph().node(node).unwrap().segment.unwrap(),
        default_provenance: Hash::of(
            &sidecar.block_bytes(index.provenance[&node] as usize, limit).unwrap(),
        ),
    };
    let query = |cold, expected| {
        replay_interval(
            &host,
            &cfg,
            &opts,
            &recording,
            TraceRequest { node, cold, elements: 1..2, expected },
        )
    };
    let trace = query(2, expected).unwrap();
    let page = trace.encode().unwrap();
    let decoded = CompleteProvenance::decode(&page, node, 1..2, expected).unwrap();
    assert!(decoded.entry(0).is_none() && decoded.entry(2).is_none());
    let row = decoded.entry(1).unwrap();
    assert_eq!(row.loops[0].iteration, 1);
    assert!(std::str::from_utf8(&row.loops[0].bindings).unwrap().contains("\"j\""));
    assert!(std::str::from_utf8(&row.arguments).unwrap().contains("\"layer\""));
    assert!(matches!(query(3, expected), Err(ReplayError::Mismatch)));
    let bad = RerunIdentity { segment: Hash::of(b"wrong"), ..expected };
    assert!(matches!(query(2, bad), Err(ReplayError::Mismatch)));
    record_equal!("complete.lltrace", &page)
}

#[test]
fn recorded_mounted_and_netlist_dependencies() -> std::io::Result<()> {
    use laylark_record::graph::DependencyKind;
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |s: &str| VPath::new(root, s).unwrap();
    let mut cfg = Config::new(path("main.lyk"));
    cfg.roots.insert("p".into(), laylark_eval::MountedRoot::new(path("lib/p")));
    cfg.roots.get_mut("workspace").unwrap().mounts.insert("lib".into(), "p".into());
    let marker = "from __future__ import laylark_0_2\n";
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!(
            r#"{marker}load("@lib/pkg.lyk","T","draw")
@entry(tech=T,dbu=nm,grid=nm,netlists={{"sch":{{"path":"main.sp","format":"spice"}}}})
def main():
    sub=netlist("sch").subckts["top"]
    place(draw(sub))
"#
        ),
    )
    .unwrap();
    host.insert_file(
        &path("lib/p/pkg.lyk"),
        format!(
            r#"{marker}
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="device",tech=T)
def draw(sub):
    set_bbox(box((0,0),(5,5)))
    assert_width(layer(1,0),1)
"#
        ),
    )
    .unwrap();
    host.insert_file(&path("main.sp"), ".include \"child.sp\"\n").unwrap();
    host.insert_file(&path("child.sp"), ".subckt top d g s b\nM1 d g s b nmos\n.ends\n").unwrap();
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    replay(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }, &cold).unwrap();
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let sidecar = Sidecar::open(&bytes, limit).unwrap();
    let reader = sidecar.load_graph(limit).unwrap();
    let graph = reader.graph();
    let node = graph.node(graph.roots()[0]).unwrap();
    let deps = graph.dependencies(node.dependencies.unwrap()).unwrap();
    for (path, kind) in [
        ("p/pkg.lyk", DependencyKind::Source),
        ("sch/0/child.sp", DependencyKind::External),
        ("sch/0/main.sp", DependencyKind::External),
    ] {
        assert!(deps.iter().any(|d| d.logical_path == path && d.kind == kind), "{deps:?}");
    }
    assert_eq!(node.semantics.unwrap().declarations.len(), 1);
    assert!(sidecar.header.libname.is_some());
    record_equal!("mounted-net.llrec", bytes)
}

fn scene(body: &str) -> (MemHost, Config) {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let cfg = Config::new(VPath::new(root, "scene.lyk").unwrap());
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{}{body}", SOURCE.split_once("@cell").unwrap().0),
    )
    .unwrap();
    (host, cfg)
}
fn unit(body: &str) -> (MemHost, Config) {
    scene(&format!(
        "@cell(name='unit',tech=T)\ndef unit():\n    {body}\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(unit())\n"
    ))
}
fn request(
    recording: &laylark_eval::Recording,
    cold: u64,
    element: u64,
) -> laylark_eval::TraceRequest {
    let bytes = recording.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let sidecar = Sidecar::open(&bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let node = stored.graph().cold_owner(cold).unwrap();
    let expected = laylark_record::prov::RerunIdentity {
        segment: stored.graph().node(node).unwrap().segment.unwrap(),
        default_provenance: laylark_record::Hash::of(
            &sidecar.block_bytes(index.provenance[&node] as usize, limit).unwrap(),
        ),
    };
    laylark_eval::TraceRequest { node, cold, elements: element..element + 1, expected }
}

fn binding_scene(source: &str) -> (MemHost, Config) {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |name| VPath::new(root, name).unwrap();
    host.insert_file(&path("main.lyk"), source).unwrap();
    host.insert_file(&path("data.sp"), include_str!("bindings/data.sp")).unwrap();
    (host, Config::new(path("main.lyk")))
}

#[test]
fn cached_bindings_preserve_index_order_per_placement() {
    let source = include_str!("bindings/reg.lyk");
    // The sibling argument forces wrap to run again before trial hits.
    // Also publish both wrappers to check that each keeps its own order.
    for (body, expected) in [
        (source.to_owned(), vec![[1, 0]]),
        (source.replace("place(result)", "place(w2)\n    place(result)"), vec![[0, 1], [1, 0]]),
    ] {
        let (host, cfg) = binding_scene(&body);
        let run = check_cached_replay(host, cfg, 5, 1);
        let orders = run.evidence.fields()["generations"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g.get("placements").unwrap().as_array().unwrap())
            .map(|p| {
                let maps = p.get("correspondence").unwrap().get("element_netmaps").unwrap();
                maps.as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m.get("index").unwrap().as_array().unwrap()[0].as_u64().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(orders, expected);
    }
}

#[test]
fn cached_bindings_separate_root_and_instance_rows() {
    // A root and a placement can bind the very same view. Their normalized
    // bytes agree, but their evidence has different fields.
    let source = include_str!("bindings/dreg.lyk")
        .replace(r#"subs["middle"]"#, r#"subs["parent"].instances["x1"]"#);
    let (host, cfg) = binding_scene(&source);
    let run = check_cached_replay(host, cfg, 5, 1);
    let fields = run.evidence.fields();
    let root = fields["logical_roots"].as_array().unwrap()[0].get("top_netlist_binding").unwrap();
    assert_eq!(root.get("subckt").unwrap().as_str(), Some("unit"));
    let placement = &fields["generations"].as_array().unwrap()[1]
        .get("placements")
        .unwrap()
        .as_array()
        .unwrap()[0];
    let inst = placement.get("correspondence").unwrap().get("inst").unwrap();
    assert_eq!(inst.get("path").unwrap().as_str(), Some("parent/x1"));
}

#[test]
fn cached_bindings_report_reachable_hcell_sites() {
    use laylark_diag::Loc;
    let (host, cfg) = binding_scene(include_str!("bindings/dreg.lyk"));
    let run = |cache| {
        let opts = GenerateOptions { cache, ..Default::default() };
        let delivery = laylark_eval::deliver(&host, &cfg, &opts).unwrap();
        let Err(EvalError::Diagnostic(d)) = delivery.outcome else { panic!("expected conflict") };
        assert_eq!(d.code.as_str(), "E11-7");
        let Some(Loc::Text(site)) = &d.loc else { panic!("placement site") };
        let Loc::Text(earlier) = &d.related[0].loc else { panic!("root site") };
        assert_eq!((site.start.line, site.start.col), (13, 5));
        assert_eq!((earlier.start.line, earlier.start.col), (18, 5));
        delivery.report
    };
    assert_eq!(run(false), run(true));
}

fn check_netlist_cache(body: &str, expected: &[(&str, &str)], occurrences: u64, hits: u64) {
    let (mut host, cfg) = scene(body);
    host.insert_file(
        &cfg.roots["workspace"].host_root.join("main.sp").unwrap(),
        ".subckt unit a\nM1 a a 0 0 nmos\n.ends\n\
         .subckt parent a b\nX1 a unit\nX2 b unit\n.ends\n\
         .subckt array a b\nXrow<0:1> a,b unit\n.ends\n\
         .subckt mid a\nXi a unit\n.ends\n\
         .subckt outer a b\nX1 a mid\nX2 b mid\n.ends\n",
    )
    .unwrap();
    let run = check_cached_replay(host, cfg, occurrences, hits);
    let inputs = run.report.fields()["inputs"].get("netlists").unwrap().as_array().unwrap();
    let digest = inputs[0].get("h_nl_md5").unwrap();
    assert!(inputs.iter().all(|n| n.get("h_nl_md5") == Some(digest)));
    let targets = run.evidence.fields()["generations"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g.get("devices").unwrap().as_array().unwrap())
        .map(|d| {
            let target = &d.get("netlist_dev").unwrap().as_array().unwrap()[0];
            (
                target.get("netlist").unwrap().as_str().unwrap(),
                target.get("path").unwrap().as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(targets, expected);
}

fn check_cached_replay(
    host: MemHost,
    cfg: Config,
    occurrences: u64,
    hits: u64,
) -> laylark_eval::Recording {
    let off = GenerateOptions::default();
    let on = GenerateOptions { cache: true, ..Default::default() };
    let cold = record(&host, &cfg, &off).unwrap();
    let hot = record(&host, &cfg, &on).unwrap();
    assert_eq!(hot.generated.cache_hits, hits);
    assert_eq!(hot.generated.gds, cold.generated.gds);
    assert_eq!(hot.manifest, cold.manifest);
    assert_eq!(hot.evidence, cold.evidence);
    assert_eq!(hot.report, cold.report);
    assert_eq!(hot.sidecar, cold.sidecar);
    let delivered = laylark_eval::deliver(&host, &cfg, &on).unwrap();
    assert_eq!(delivered.outcome.unwrap().cache_hits, hits);
    assert_eq!(delivered.evidence.unwrap(), cold.evidence);
    assert_eq!(delivered.report, cold.report);
    replay(&host, &cfg, &on, &cold).unwrap();
    replay(&host, &cfg, &off, &hot).unwrap();
    for n in 1..=occurrences {
        let interval = |run, options| {
            laylark_eval::replay_interval(&host, &cfg, options, run, request(run, n, 0))
                .unwrap()
                .encode()
                .unwrap()
        };
        assert_eq!(interval(&hot, &on), interval(&cold, &off));
    }
    hot
}

#[test]
fn cached_netlist_aliases() {
    check_netlist_cache(
        r#"@cell(name="draw",tech=T)
def draw(s):
    place(box((0,0),(1,1)),layer=A)
    device("q","mos",netlist_dev=s.devices["m1"])
@entry(tech=T,dbu=nm,grid=nm,netlists={"A":{"path":"main.sp","format":"spice"},"B":{"path":"main.sp","format":"spice"}})
def main():
    place(draw(netlist("A").subckts["unit"]))
    place(draw(netlist("B").subckts["unit"]))
"#,
        &[("A", "unit/m1"), ("B", "unit/m1")],
        2,
        0,
    );
}

#[test]
fn cached_netlist_siblings() {
    check_netlist_cache(
        r#"@cell(name="draw",tech=T)
def draw(s):
    place(box((0,0),(1,1)),layer=A)
    device("q","mos",netlist_dev=s.devices["m1"])
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    p=netlist("sch").subckts["parent"]
    place(draw(p.instances["x1"]))
    place(draw(p.instances["x2"]))
"#,
        &[("sch", "parent/x1/m1"), ("sch", "parent/x2/m1")],
        2,
        0,
    );
}

#[test]
fn cached_netlist_nested_views() {
    check_netlist_cache(
        r#"@cell(name="draw",tech=T)
def draw(s):
    place(box((0,0),(1,1)),layer=A)
    device("q","mos",netlist_dev=s["devices"][0]["m1"])
@cell(name="wrapper",tech=T)
def wrapper(s):
    sub=s[0]["instances"]["xi"]
    place(draw({"devices":[sub.devices]}))
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    p=netlist("sch").subckts["outer"]
    for name in ["x1","x2","x2"]:
        place(wrapper([{"instances":p.instances[name].instances}]))
"#,
        &[("sch", "outer/x1/xi/m1"), ("sch", "outer/x2/xi/m1"), ("sch", "outer/x2/xi/m1")],
        6,
        1,
    );
}

#[test]
fn cached_netlist_descendant_recipes() {
    // Only the child's frozen arguments retain the indexed device path.
    // The child can share geometry because register supplies fresh arguments.
    check_netlist_cache(
        r#"@cell(name="draw",tech=T)
def draw(dev):
    place(box((0,0),(dev.count,1)),layer=A)
@cell(name="wrapper",tech=T)
def wrapper(s):
    place(draw(s.devices["m1"]))
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    rows=netlist("sch").subckts["array"].instances["xrow"]
    place(wrapper(rows[0]))
    place(wrapper(rows[1]))
"#,
        &[],
        4,
        1,
    );
}

#[test]
fn cached_netlist_placement_bindings() {
    // Both calls receive the same structure. Only the bound instance and
    // devmap distinguish the saved correspondences.
    check_netlist_cache(
        r#"@cell(name="leaf",tech=T)
def leaf():
    place(box((0,0),(1,1)),layer=A)
@cell(name="wrapper",tech=T)
def wrapper(child,s):
    sub=s.instances["xi"]
    place(child,inst=sub,devmap={"q":sub.devices["m1"]})
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    p=netlist("sch").subckts["outer"]
    child=leaf()
    place(wrapper(child,p.instances["x1"]))
    place(wrapper(child,p.instances["x2"]))
"#,
        &[],
        3,
        0,
    );
}

#[test]
fn cached_netlist_assertion_targets() {
    check_netlist_cache(
        r#"@cell(name="check",tech=T)
def check(s):
    place(box((0,0),(1,1)),layer=A)
    assert_param_match("q",target_netlist_dev=s.devices["m1"])
@entry(tech=T,dbu=nm,grid=nm,netlists={"sch":{"path":"main.sp","format":"spice"}})
def main():
    p=netlist("sch").subckts["parent"]
    place(check(p.instances["x1"]))
    place(check(p.instances["x2"]))
"#,
        &[],
        2,
        0,
    );
}

#[test]
fn copied_references_use_the_copy_index() {
    let (host, cfg) = scene(SOURCE.split_once("grid=nm\n").unwrap().1);
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let file = Sidecar::open(&bytes, limit).unwrap();
    let index = file.content_index(limit).unwrap().unwrap();
    let stored = file.load_graph(limit).unwrap();
    let graph = stored.graph();
    let root = graph.roots()[0];
    let seg = index.load_segment(&file, graph.node(root).unwrap().segment.unwrap(), limit).unwrap();
    let page = stored.placements(root, 0, &seg, limit).unwrap().unwrap();
    let copied = page.iter().find(|p| p.place_seq == Some(3)).unwrap();
    assert_eq!(copied.origin, laylark_record::graph::PlacementOrigin::FlattenCopy(0));
}
#[test]
fn templates_belong_to_the_call() -> std::io::Result<()> {
    let (host, cfg) = scene(
        r#"def label(x):return int(1.0)
@cell(name="leaf",tech=T)
def leaf():place(box((0,0),(1,1)),layer=A)
@cell(name="Mid_{label(leaf())}",tech=T)
def mid():place(box((0,0),(1,1)),layer=A)
@cell(name="Top_{label(mid())}",tech=T)
def top():place(box((0,0),(1,1)),layer=A)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    a=top()
    b=top()
    place(b)
"#,
    );
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let bytes = cold.sidecar.as_slice();
    let file = Sidecar::open(&bytes, bytes.len() as u64).unwrap();
    let stored = file.load_graph(bytes.len() as u64).unwrap();
    assert_eq!(stored.graph().root_generation(0), Some(4));
    use laylark_record::sidecar::Json;
    let Json::String(hash) = &file.header.extensions["w15_events_v1"] else { panic!("events") };
    let index = file.content_index(bytes.len() as u64).unwrap().unwrap();
    let hash = index.packed.keys().find(|h| h.to_string() == *hash).unwrap();
    let events = index.packed_bytes(&file, *hash, bytes.len() as u64).unwrap();
    let Json::Object(data) = Json::parse(std::str::from_utf8(&events).unwrap()).unwrap() else {
        panic!("event payload")
    };
    let Json::Array(events) = &data["events"] else { panic!("event rows") };
    let owners = events
        .iter()
        .map(|v| {
            let Json::Object(row) = v else { panic!("row") };
            row["cold"].encode().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(owners, ["2", "1", "5", "4"]);
    for n in 1..=6 {
        laylark_eval::replay_interval(
            &host,
            &cfg,
            &Default::default(),
            &cold,
            request(&cold, n, 0),
        )
        .unwrap();
    }
    let hot =
        replay(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }, &cold).unwrap();
    assert_eq!(hot.generated.cache_hits, 1);
    assert_eq!(hot.generated.evaluation.usage.steps, cold.generated.evaluation.usage.steps);
    record_equal!("template.llrec", bytes)
}

#[test]
fn while_and_filtered_comprehension_bindings() -> std::io::Result<()> {
    let (host, cfg) = unit(
        "i=0\n    while i<3:\n        place(box((0,0),(1,1)),x=i,layer=A)\n        i+=1\n    xs=[place(box((0,0),(1,1)),x=x,y=y,layer=A) for x in range(3) if x>0 for y in range(2) if y]",
    );
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    for (seq, expected) in [(2, vec![2]), (4, vec![2, 1])] {
        let t = laylark_eval::replay_interval(
            &host,
            &cfg,
            &Default::default(),
            &cold,
            request(&cold, 1, seq),
        )
        .unwrap();
        record_equal!(&format!("loop-{seq}.lltrace"), &t.encode().unwrap())?;
        let loops = &t.entry(seq).unwrap().loops;
        assert_eq!(loops.iter().map(|v| v.iteration).collect::<Vec<_>>(), expected);
        if seq == 4 {
            for (l, name) in loops.iter().zip(["x", "y"]) {
                assert!(std::str::from_utf8(&l.bindings).unwrap().contains(&format!("\"{name}\"")));
            }
        }
    }
    Ok(())
}

#[test]
fn replay_binds_unused_redirects_even_when_products_match() {
    let (host, mut cfg) = unit("place(box((0,0),(1,1)),layer=A)");
    let opts = GenerateOptions::default();
    let key = laylark_eval::LoadOverride {
        caller_root: "workspace".into(),
        caller_file: None,
        from_path: "./a.lyk".into(),
        from_symbol: "A".into(),
        to_root: "workspace".into(),
        to_path: "b.lyk".into(),
        to_symbol: "B".into(),
    };
    cfg.load_overrides.push(key.clone());
    let prior = record(&host, &cfg, &opts).unwrap();
    let interval = |cfg: &Config| {
        laylark_eval::replay_interval(&host, cfg, &opts, &prior, request(&prior, 1, 0))
    };
    replay(&host, &cfg, &opts, &prior).unwrap();
    interval(&cfg).unwrap();
    for targets in [vec![], vec![laylark_eval::LoadOverride { to_symbol: "C".into(), ..key }]] {
        let mut changed = cfg.clone();
        changed.load_overrides = targets;
        let other = record(&host, &changed, &opts).unwrap();
        assert_eq!(prior.generated.gds, other.generated.gds);
        assert_ne!(prior.sidecar, other.sidecar);
        assert!(matches!(replay(&host, &changed, &opts, &prior), Err(ReplayError::Mismatch)));
        assert!(matches!(interval(&changed), Err(ReplayError::Mismatch)));
    }
}

#[test]
fn replay_rejects_policy_and_product_changes() {
    let (host, mut cfg) = unit("place(box((0,0),(1,1)),layer=A)");
    let mut prior = record(&host, &cfg, &Default::default()).unwrap();
    cfg.extra_builtins = true;
    assert!(matches!(replay(&host, &cfg, &Default::default(), &prior), Err(ReplayError::Mismatch)));
    assert!(matches!(
        laylark_eval::replay_interval(
            &host,
            &cfg,
            &Default::default(),
            &prior,
            request(&prior, 1, 0)
        ),
        Err(ReplayError::Mismatch)
    ));
    cfg.extra_builtins = false;
    let rejected = |cfg: &Config, r: &laylark_eval::Recording| {
        assert!(matches!(replay(&host, cfg, &Default::default(), r), Err(ReplayError::Mismatch)));
        assert!(matches!(
            laylark_eval::replay_interval(&host, cfg, &Default::default(), r, request(r, 1, 0)),
            Err(ReplayError::Mismatch)
        ));
    };
    for change in [
        (|c: &mut Config| c.entry_root = "missing".into()) as fn(&mut Config),
        |c| c.limits.steps -= 1,
        |c| c.extra_builtins = true,
        |c| c.entry_file = "other.lyk".into(),
    ] {
        let mut other = cfg.clone();
        change(&mut other);
        rejected(&other, &prior);
    }
    let roots = std::mem::take(&mut prior.generated.roots);
    rejected(&cfg, &prior);
    prior.generated.roots = roots;
    let names = std::mem::take(&mut prior.generated.structures);
    rejected(&cfg, &prior);
    prior.generated.structures = names;
    let placements = std::mem::take(&mut prior.generated.placements);
    rejected(&cfg, &prior);
    prior.generated.placements = placements;
    prior.generated.cache_hits += 1;
    rejected(&cfg, &prior);
    prior.generated.cache_hits -= 1;
    prior.generated.evaluation.usage.steps += 1;
    rejected(&cfg, &prior);
    prior.generated.evaluation.usage.steps -= 1;
    prior.generated.evaluation.events.push(laylark_eval::Event::Print("changed".into()));
    rejected(&cfg, &prior);
}
#[test]
fn imported_argument_has_slot_and_origin() {
    let (mut host, cfg) = scene(
        r#"@cell(name="wrap",tech=T)
def wrap(xs): place(xs[0])
@entry(tech=T,dbu=nm,grid=nm)
def main():
    x=gds_file("m.gds",prefix="X",layers={(1,0):A})
    place(wrap([x]))
"#,
    );
    let (seed, config) = unit("place(box((0,0),(1,1)),layer=A)");
    let gds = laylark_eval::generate(&seed, &config, &Default::default()).unwrap().gds;
    host.insert_file(&VPath::new(cfg.entry_path().unwrap().root(), "m.gds").unwrap(), gds).unwrap();
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let file = Sidecar::open(&bytes, limit).unwrap();
    let index = file.content_index(limit).unwrap().unwrap();
    let stored = file.load_graph(limit).unwrap();
    let graph = stored.graph();
    let root = graph.roots()[0];
    let seg = index.load_segment(&file, graph.node(root).unwrap().segment.unwrap(), limit).unwrap();
    let page = stored.placements(root, 0, &seg, limit).unwrap().unwrap();
    let p = &page[0];
    let bytes = file.block_bytes(index.provenance[&p.child] as usize, limit).unwrap();
    let d = laylark_record::prov::DefaultProvenance::decode(&bytes, 1).unwrap();
    assert_eq!(
        (p.origin, d.origins(0).unwrap().origin.position.is_some()),
        (laylark_record::graph::PlacementOrigin::Argument, true)
    );
}

#[test]
fn empty_events_keep_logical_fields() -> std::io::Result<()> {
    let (host, cfg) = scene(
        r#"@cell(name="leaf",tech=T)
def leaf():pass
def flatten():
    place(leaf(),x=2,flatten=True)
@cell(name="top",tech=T)
def top():
    flatten()
    place(box((0,0),(1,1)),layer=A)
    place(box((0,0),(1,1)),layer=A.neg)
@entry(tech=T,dbu=nm,grid=nm)
def main():place(top())
"#,
    );
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let f = Sidecar::open(&bytes, limit).unwrap();
    let index = f.content_index(limit).unwrap().unwrap();
    let stored = f.load_graph(limit).unwrap();
    let graph = stored.graph();
    let root = graph.roots()[0];
    let data =
        index.packed_bytes(&f, graph.node(root).unwrap().annotations.unwrap(), limit).unwrap();
    use laylark_record::sidecar::Json;
    let Json::Object(fields) = Json::parse(std::str::from_utf8(&data).unwrap()).unwrap() else {
        panic!("annotations")
    };
    let Json::Array(events) = &fields["empty_events"] else { panic!("empty events") };
    assert_eq!(events.len(), 3);
    for (seq, row) in events.iter().enumerate() {
        let Json::Object(item) = row else { panic!("row") };
        assert_eq!(item["seq"].encode().unwrap(), seq.to_string());
        assert_ne!(item["position"], Json::Null);
        assert_eq!(item["offset"].encode().unwrap(), "0");
        if seq == 0 {
            assert_ne!(item["stack"].encode().unwrap(), "0");
            let Json::Object(t) = &item["transform"] else { panic!("flatten transform") };
            let Json::Array(coords) = &t["origin"] else { panic!("origin") };
            assert_eq!(coords.len(), 2);
            for (coord, want) in coords.iter().zip(["2", "0"]) {
                let Json::Object(n) = coord else { panic!("exact number") };
                assert_eq!(n["num"], Json::String(want.into()));
                assert_eq!(n["den"], Json::String("1".into()));
            }
        } else {
            assert_eq!(item["layer"].encode().unwrap(), if seq == 1 { "[1,0]" } else { "[1,-1]" });
        }
    }
    record_equal!("empty-events.llrec", bytes)
}

#[test]
fn packed_dictionary_and_wire_both_consume_budget() {
    let cost = |n| {
        let (host, cfg) = unit(&format!("place(text((0,0),'t'*{n}),layer=A)"));
        let opts = Default::default();
        let base = laylark_eval::deliver(&host, &cfg, &opts)
            .unwrap()
            .outcome
            .unwrap()
            .evaluation
            .usage
            .memory_bytes;
        let bundle = record(&host, &cfg, &opts).unwrap();
        bundle.generated.evaluation.usage.memory_bytes - base
    };
    let small = cost(1000);
    for n in [8000, 60000] {
        let delta = cost(n) - small;
        assert!(delta >= 2 * (n - 1000), "{n} bytes, delta {delta}");
    }
}
#[test]
fn root_ids_are_local_to_the_host() {
    let (host, cfg) = unit("int(1.0)\n    place(box((0,0),(1,1)),layer=A)");
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    let mut new = MemHost::new();
    new.add_root(RootKind::Workspace, "unused");
    let root = new.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "scene.lyk").unwrap();
    new.insert_file(&path,format!("{}@cell(name='unit',tech=T)\ndef unit():\n    int(1.0)\n    place(box((0,0),(1,1)),layer=A)\n@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(unit())\n",SOURCE.split_once("@cell").unwrap().0)).unwrap();
    replay(&new, &Config::new(path), &Default::default(), &cold).unwrap();
}
#[test]
fn unused_loop_payloads_do_not_consume_trace_budget() {
    let (host, mut cfg) =
        unit("place(box((0,0),(1,1)),layer=A)\n    s='x'*20000\n    for value in [s]*120: pass");
    cfg.limits.memory_bytes = 2_000_000;
    let cold = record(&host, &cfg, &Default::default()).unwrap();
    laylark_eval::replay_interval(&host, &cfg, &Default::default(), &cold, request(&cold, 1, 0))
        .unwrap();
}

fn loop_snapshot(body: &str) -> String {
    let (host, cfg) = unit(body);
    let opts = Default::default();
    let prior = record(&host, &cfg, &opts).unwrap();
    let trace =
        laylark_eval::replay_interval(&host, &cfg, &opts, &prior, request(&prior, 1, 0)).unwrap();
    String::from_utf8(trace.entry(0).unwrap().loops[0].bindings.clone()).unwrap()
}
#[test]
fn unpacked_loop_slots_do_not_alias_the_iterable() -> std::io::Result<()> {
    let snapshot = loop_snapshot(
        "pairs=[[7,11]]\n    for a,b in pairs:\n        pairs[0][0]=91\n        place(box((0,0),(1,1)),layer=A,x=a,y=b)\n        a=93",
    );
    assert!(
        snapshot.contains("\"formals\":[\"a\",\"b\"]")
            && snapshot.contains("\"num\":\"7\"")
            && snapshot.contains("\"num\":\"11\"")
            && !snapshot.contains("91"),
        "{snapshot}"
    );
    record_equal!("unpacked-loop.json", snapshot.as_bytes())
}
#[test]
fn typed_loop_snapshot_uses_the_promoted_slot() {
    let snapshot =
        loop_snapshot("x: num=0\n    for x in [1]:\n        place(box((0,0),(1,1)),layer=A,x=x)");
    assert!(snapshot.contains("\"type\":\"num\""), "{snapshot}");
}
#[test]
fn typed_subscript_targets_capture_stored_values() {
    for (target, input, x, count) in [
        ("xs[0]", "1", "xs[0]", 1),
        ("d['a']", "1", "d['a']", 1),
        ("xs[0], d['b']", "(1,2)", "xs[0]", 2),
    ] {
        let snapshot = loop_snapshot(&format!(
            "xs: list[num] = [0]\n    d: dict[str,num] = {{'a':0}}\n    for {target} in [{input}]:\n        place(box((0,0),(1,1)),layer=A,x={x})"
        ));
        assert_eq!(snapshot.matches("\"type\":\"num\"").count(), count, "{snapshot}");
    }
}
#[test]
fn attribute_loop_target_respects_class_freeze() {
    let (host, cfg) = unit("for T.grid in [1]:\n        pass");
    assert!(
        matches!(record(&host,&cfg,&Default::default()),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E2-6")
    );
}
#[test]
fn mutable_loop_value_is_frozen_at_placement() {
    let snapshot = loop_snapshot(
        "for x in [[7]]:\n        place(box((0,0),(1,1)),layer=A,x=x[0])\n        x[0]=91\n        x=[92]",
    );
    assert!(
        snapshot.contains("\"num\":\"7\"") && !snapshot.contains("91") && !snapshot.contains("92"),
        "{snapshot}"
    );
}
#[test]
fn inline_loop_annotations_are_not_part_of_the_grammar() {
    let (host, cfg) = unit("for x: num in [1]:\n        place(box((0,0),(1,1)),layer=A,x=x)");
    assert!(
        matches!(record(&host,&cfg,&Default::default()),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E1-3")
    );
}

fn mounted(padding: usize) -> (MemHost, Config) {
    let mut host = MemHost::new();
    for _ in 0..padding {
        host.add_root(RootKind::Other, "padding");
    }
    let ws = host.add_root(RootKind::Workspace, "");
    let mut cfg = Config::new(VPath::new(ws, "scene.lyk").unwrap());
    let marker = "from __future__ import laylark_0_2\n";
    let main = format!(
        "{marker}load('@lib/p/pkg.lyk','T','draw')\n@entry(tech=T,dbu=nm,grid=nm)\ndef main():place(draw())\n"
    );
    host.insert_file(&cfg.entry_path().unwrap(), main).unwrap();
    cfg.roots.get_mut("workspace").unwrap().mounts.insert("lib".into(), "a".into());
    for name in ["a", "b"] {
        let root = host.add_root(RootKind::Mounted, "");
        cfg.roots.insert(name.into(), laylark_eval::MountedRoot::new(VPath::root_dir(root)));
        let module = format!(
            r#"{marker}
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name='draw',tech=T)
def draw():
    int(1.0)
    place(box((0,0),(1,1)),layer=layer(1,0))
"#
        );
        host.insert_file(&VPath::new(root, "p/pkg.lyk").unwrap(), module).unwrap();
    }
    (host, cfg)
}
#[test]
fn search_root_aliasing_is_part_of_replay_policy() {
    let (host, cfg) = mounted(0);
    let opts = Default::default();
    let distinct = record(&host, &cfg, &opts).unwrap();
    for path in [&cfg.roots["a"], &cfg.roots["b"]] {
        let mut alias = cfg.clone();
        alias.roots.insert("a".into(), path.clone());
        alias.roots.insert("b".into(), path.clone());
        let repeated = record(&host, &alias, &opts).unwrap();
        for (prior, other) in [(&distinct, &alias), (&repeated, &cfg)] {
            assert!(matches!(replay(&host, other, &opts, prior), Err(ReplayError::Mismatch)));
            assert!(matches!(
                laylark_eval::replay_interval(&host, other, &opts, prior, request(prior, 1, 0)),
                Err(ReplayError::Mismatch)
            ));
        }
    }
}
#[test]
fn remount_preserves_exact_warning_budget() -> std::io::Result<()> {
    let opts = Default::default();
    let (a, mut ca) = mounted(0);
    let (b, mut cb) = mounted(32);
    let original = record(&a, &ca, &opts).unwrap();
    let remounted = record(&b, &cb, &opts).unwrap();
    for (host, cfg, prior) in [(&a, &ca, &remounted), (&b, &cb, &original)] {
        laylark_eval::replay_interval(host, cfg, &opts, prior, request(prior, 1, 0)).unwrap();
    }
    let bytes = original.generated.evaluation.usage.memory_bytes;
    assert_eq!(bytes, remounted.generated.evaluation.usage.memory_bytes);
    ca.limits.memory_bytes = bytes;
    cb.limits.memory_bytes = bytes;
    let prior = record(&a, &ca, &opts).unwrap();
    replay(&b, &cb, &opts, &prior).unwrap();
    record_equal!("remounted.llrec", &prior.sidecar)
}

#[test]
fn virtual_flatten_checks_sel_own_connectivity_and_provenance() {
    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
SPEC = layer(-1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)

@cell(name="donor", tech=T)
def donor():
    place(pin("A", layer=M1, shape=box((0, 0), (2, 2)), label_pos=(1, 1)))
    place(box((4, 0), (6, 2)), layer=M1, net="DONOR_NET")
    place(text((5, 1), "A"), layer=M1)
    place(box((0, 4), (2, 6)), layer=SPEC)
    assert_width(M1, 10)  # fails if donor assertions were mistakenly inherited

@cell(name="top", tech=T)
def top():
    d = donor()
    for i in range(4):
        place(d, x=i * 10, flatten=True)
    place(box((0, 10), (4, 14)), layer=M1, net="OWN_NET")
    assert_width(sel.own(M1), 2)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "vf.lyk").unwrap();
    let cfg = Config::new(path.clone());
    host.insert_file(&path, src).unwrap();

    // Verify recording produces compact VirtualSpan & VirtualFlattenRoute and matches replay.
    let rec = record(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }).unwrap();
    replay(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }, &rec).unwrap();

    let side_bytes = rec.sidecar.as_slice();
    let limit = side_bytes.len() as u64;
    let sidecar = Sidecar::open(&side_bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    index.validate(&sidecar).unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let graph = stored.graph();
    let routes = stored.event_routes(limit).unwrap().unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();

    // Top is the only output structure; donor is a trial and not in GDS structures.
    assert_eq!(rec.generated.structures, [b"top".to_vec()]);
    let top_id = ids.rows[&ExportId::Generation(0)];
    assert_eq!(graph.virtual_flattens(top_id.node).len(), 4);
    assert_eq!(routes.virtual_flattens.len(), 4);
    // 4 flattened copies of donor (3 surviving physical elements each = 12) + 1 own box = 13 total.
    let top_node = graph.node(top_id.node).unwrap();
    assert_eq!(top_node.counts.iter().sum::<u64>(), 13);
    // Donor's pin-label ordinal (1) is skipped in every virtual span.
    for span in graph.virtual_flattens(top_id.node) {
        assert_eq!(span.count, 3);
        assert_eq!(span.skipped_donor, [1]);
        assert!(span.flat_segment.is_some());
    }
    // Check evidence: top has 1 own net (OWN_NET, NOT DONOR_NET), 0 inherited pins, 1 assertion (NOT donor's),
    // and 4 special-layer shapes from virtual flatten.
    let top_ev = &rec.evidence.fields()["generations"].as_array().unwrap()[0];
    assert_eq!(top_ev.get("pins").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(top_ev.get("net_declarations").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(
        top_ev.get("net_declarations").unwrap().as_array().unwrap()[0]
            .get("net")
            .and_then(|v| v.as_str()),
        Some("OWN_NET")
    );
    assert_eq!(top_ev.get("assertions").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(
        top_ev.get("special_layer_shapes").unwrap().as_array().unwrap()[0]
            .get("shapes")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // GDS bytes and MD5 must match an equivalent directly drawn top cell (without flatten).
    let flat_src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
SPEC = layer(-1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="top", tech=T)
def top():
    for i in range(4):
        place(box((i * 10, 0), (i * 10 + 2, 2)), layer=M1)
        place(box((i * 10 + 4, 0), (i * 10 + 6, 2)), layer=M1)
        place(text((i * 10 + 5, 1), "A"), layer=M1)
        place(box((i * 10, 4), (i * 10 + 2, 6)), layer=SPEC)
    place(box((0, 10), (4, 14)), layer=M1, net="OWN_NET")
    assert_width(sel.own(M1), 2)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let flat_path = VPath::new(root, "flat.lyk").unwrap();
    host.insert_file(&flat_path, flat_src).unwrap();
    let flat_rec = record(&host, &Config::new(flat_path), &Default::default()).unwrap();
    assert_eq!(rec.generated.gds, flat_rec.generated.gds);
    assert_eq!(rec.generated.gds_md5, flat_rec.generated.gds_md5);
    assert_eq!(rec.generated.gds_length, flat_rec.generated.gds_length);
}

#[test]
fn review_2b_m1_unfielded_text_rec_rotated_flatten_parity() {
    let make_src = |force_physical: bool| {
        let neg_line = if force_physical {
            "    place(box((100, 100), (102, 102)), layer=M1.neg)\n"
        } else {
            ""
        };
        format!(
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="donor", tech=T)
def donor():
    place(box((0, 0), (2, 2)), layer=M1)
    place(text_rec((1, 2), "A"), layer=M1)
    place(text((3, 4), "B"), layer=M1)
@cell(name="top", tech=T)
def top():
{neg_line}    d = donor()
    place(d, x=10, y=0, angle=90, flatten=True)
    place(d, x=20, y=0, reflect=True, flatten=True)
    place(d, x=30, y=0, reflect=True, angle=90, flatten=True)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#
        )
    };
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let p_virt = VPath::new(root, "virt.lyk").unwrap();
    let p_phys = VPath::new(root, "phys.lyk").unwrap();
    host.insert_file(&p_virt, &make_src(false)).unwrap();
    host.insert_file(&p_phys, &make_src(true)).unwrap();
    let r_virt = record(&host, &Config::new(p_virt), &Default::default()).unwrap();
    let r_phys = record(&host, &Config::new(p_phys), &Default::default()).unwrap();
    assert_eq!(r_virt.generated.gds, r_phys.generated.gds, "M1: text_rec rotated/mirrored flatten GDS must match physical");
    assert_eq!(r_virt.generated.gds_md5, r_phys.generated.gds_md5);
}

#[test]
fn review_2b_s1_special_order_kind_and_s6_integrity_streamed() {
    let src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
SPEC = layer(-1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="donor", tech=T)
def donor():
    place(box((0, 0), (1, 1)), layer=M1)
    place(box((10, 0), (12, 2)), layer=SPEC)
    place(polygon([(20, 0), (23, 0), (20, 3)]), layer=SPEC)
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (1, 1)), layer=SPEC)
    place(donor(), x=100, flatten=True)
    place(box((50, 0), (51, 1)), layer=SPEC)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "s1s6.lyk").unwrap();
    host.insert_file(&path, src).unwrap();
    let cfg = Config::new(path);

    let mut rec = record(&host, &cfg, &Default::default()).unwrap();
    // S1: special_layer_shapes must preserve interleaved order: direct(0..1), virtual(110..112), virtual(120..123), direct(50..51).
    let top_ev = &rec.evidence.fields()["generations"].as_array().unwrap()[0];
    let spec_shapes = top_ev.get("special_layer_shapes").unwrap().as_array().unwrap()[0]
        .get("shapes")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(spec_shapes.len(), 4);
    let xs: Vec<String> = spec_shapes
        .iter()
        .map(|s| format!("{s:?}"))
        .collect();
    assert!(xs[0].contains("0") && !xs[0].contains("110"), "first should be direct box at x=0: {}", xs[0]);
    assert!(xs[1].contains("110"), "second should be virtual box at x=110: {}", xs[1]);
    assert!(xs[2].contains("120"), "third should be virtual polygon at x=120: {}", xs[2]);
    assert!(xs[3].contains("50"), "fourth should be direct box at x=50: {}", xs[3]);

    // S1: empty_events in node annotations must preserve concrete kinds ("Box", "Polygon"), not "Shape".
    let side_bytes = rec.sidecar.as_slice();
    let limit = side_bytes.len() as u64;
    let sidecar = Sidecar::open(&side_bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let top_node = stored.graph().roots()[0];
    let ann_hash = stored.graph().node(top_node).unwrap().annotations.unwrap();
    let ann_bytes = index.packed_bytes(&sidecar, ann_hash, limit).unwrap();
    let ann_str = std::str::from_utf8(&ann_bytes).unwrap();
    assert!(ann_str.contains(r#""kind":"Polygon""#), "S1: expected concrete Polygon kind in empty_events: {ann_str}");
    assert!(!ann_str.contains(r#""kind":"Shape""#), "S1: must not emit generic Shape kind: {ann_str}");

    // S6: clearing gds on a non-streamed recording must be rejected by verify/replay,
    // while a genuinely streamed recording via record_to passes verify/replay!
    replay(&host, &cfg, &Default::default(), &rec).unwrap();
    rec.generated.gds.clear();
    assert!(
        replay(&host, &cfg, &Default::default(), &rec).is_err(),
        "S6: non-streamed recording with cleared gds must fail integrity check"
    );
    let mut sink = std::io::sink();
    let streamed = laylark_eval::record_to(&host, &cfg, &Default::default(), &mut sink).unwrap();
    assert!(streamed.generated.gds.is_empty());
    replay(&host, &cfg, &Default::default(), &streamed).unwrap();
}

#[test]
fn record_spilled_with_options_skip_placements_replays_and_respects_cache() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "main.lyk").unwrap();
    let cfg = Config::new(path.clone());
    host.insert_file(&path, SOURCE).unwrap();

    let spill = laylark_eval::SpillConfig { memory_threshold_bytes: 1, ..Default::default() };

    let mut sink = std::io::sink();
    let rec = laylark_eval::record_spilled_with_options(
        &host,
        &cfg,
        &GenerateOptions { cache: false, ..Default::default() },
        spill,
        laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::ALL,
            skip_placements: true,
            allow_missing_netlists: false,
        },
        Some(&mut sink),
    )
    .unwrap();
    assert!(rec.generated.placements.is_empty(), "skip_placements should omit Generated::placements");
    assert!(rec.generated.cache_hits >= 2, "delivery.cache=true should override options.cache");

    // replay() must inherit skip_placements from Integrity and pass verify().
    let replayed = replay(&host, &cfg, &Default::default(), &rec).unwrap();
    assert!(replayed.generated.placements.is_empty());
    assert_eq!(replayed.generated.gds_md5, rec.generated.gds_md5);

    // replay_interval() must also inherit skip_placements and pass verify().
    assert!(rec.sidecar_store().is_some(), "expected spilled sidecar store");
    let bytes = rec.read_sidecar_all().unwrap();
    let slice = bytes.as_slice();
    let limit = slice.len() as u64;
    let sidecar = Sidecar::open(&slice, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();
    let root_row = ids.rows[&ExportId::Generation(0)];
    let expected = laylark_record::prov::RerunIdentity {
        segment: stored.graph().node(root_row.node).unwrap().segment.unwrap(),
        default_provenance: laylark_record::Hash::of(
            &sidecar.block_bytes(index.provenance[&root_row.node] as usize, limit).unwrap(),
        ),
    };
    let complete = laylark_eval::replay_interval(
        &host,
        &cfg,
        &Default::default(),
        &rec,
        laylark_eval::TraceRequest {
            node: root_row.node,
            cold: root_row.cold.unwrap(),
            elements: 0..1,
            expected,
        },
    )
    .unwrap();
    assert!(complete.entry(0).is_some());
}

#[test]
fn record_spilled_light_and_config_light_parity_and_replay() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let helper_path = VPath::new(root, "helper.lyk").unwrap();
    let main_path = VPath::new(root, "main.lyk").unwrap();
    host.insert_file(
        &helper_path,
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity(conductors=[M1])
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (1, 1)), layer=M1)
"#,
    )
    .unwrap();
    host.insert_file(
        &main_path,
        r#"from __future__ import laylark_0_2
load("./helper.lyk", "M1", "T", "leaf")
@cell(name="top", tech=T)
def top():
    for i in range(4):
        place(leaf(), x=i * 2, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();

    // Build matching typed Config & E.5 eval-config.json (both using root "workspace").
    let mut cfg = Config::default();
    cfg.roots.insert("workspace".into(), laylark_eval::MountedRoot::new(VPath::root_dir(root)));
    cfg.entry_root = "workspace".into();
    cfg.entry_file = "main.lyk".into();
    let opts = GenerateOptions { cache: true, ..Default::default() };
    let spill = laylark_eval::SpillConfig { memory_threshold_bytes: 1, ..Default::default() };

    let mut full_gds = Vec::new();
    let full =
        laylark_eval::record_spilled_to(&host, &cfg, &opts, spill.clone(), &mut full_gds).unwrap();

    // Extract expected metadata from full Recording's JSON documents.
    let expected_sources: Vec<(String, String)> = full.evidence.fields()["source_inputs"]
        .get("sources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s.get("root").unwrap().as_str().unwrap().to_owned(),
                s.get("file").unwrap().as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let expected_gen_ids: Vec<u64> = full.evidence.fields()["generations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.get("gen_id").unwrap().as_str().unwrap().strip_prefix("gen:").unwrap().parse().unwrap())
        .collect();
    let expected_logical_roots: Vec<String> = full.manifest.fields()["logical_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.get("logical_root_id").unwrap().as_str().unwrap().to_owned())
        .collect();
    let expected_entry_target = full.report.fields()["entry"]
        .get("target")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let expected_has_connectivity =
        full.evidence.fields().get("connectivity_md5").and_then(|v| v.as_str()).is_some();
    assert!(expected_has_connectivity);
    assert_eq!(expected_sources, vec![("workspace".into(), "main.lyk".into()), ("workspace".into(), "helper.lyk".into())]);
    assert_eq!(expected_entry_target.as_deref(), Some("main"));

    let light_delivery = laylark_eval::DeliveryOptions {
        cache: true,
        artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
        skip_placements: true,
        allow_missing_netlists: false,
    };

    // 1. Typed record_spilled_light with GDS_ONLY.
    let mut light_gds = Vec::new();
    let light = laylark_eval::record_spilled_light(
        &host,
        &cfg,
        &GenerateOptions { cache: false, ..Default::default() },
        spill.clone(),
        light_delivery,
        Some(&mut light_gds),
    )
    .unwrap();
    assert!(light.manifest.is_none());
    assert!(light.evidence.is_none());
    assert!(light.report.is_none());
    assert!(light.generated.placements.is_empty());
    assert_eq!(light_gds, full_gds);
    assert_eq!(light.generated.gds_md5, full.generated.gds_md5);
    assert_eq!(light.sidecar_len(), full.sidecar_len());
    assert_eq!(light.sidecar_hash().unwrap(), full.sidecar_hash().unwrap());
    assert_eq!(light.read_sidecar_all().unwrap(), full.read_sidecar_all().unwrap());
    assert_eq!(light.meta.sources, expected_sources);
    assert_eq!(light.meta.gen_ids, expected_gen_ids);
    assert_eq!(light.meta.logical_roots, expected_logical_roots);
    assert_eq!(light.meta.entry_target, expected_entry_target);
    assert_eq!(light.meta.has_connectivity, expected_has_connectivity);

    // 2. Single-pass E.5 record_config_spilled_light with GDS_ONLY.
    let cfg_json = br#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"workspace":{"path":"."}},"entry_root":"workspace","entry_file":"main.lyk"}"#;
    let resolve = |_: &str| Some(VPath::root_dir(root));
    let mut cfg_light_gds = Vec::new();
    let cfg_light = laylark_eval::record_config_spilled_light(
        &host,
        cfg_json,
        &resolve,
        spill.clone(),
        light_delivery,
        Some(&mut cfg_light_gds),
    )
    .unwrap();
    assert!(cfg_light.manifest.is_none());
    assert!(cfg_light.evidence.is_none());
    assert!(cfg_light.report.is_none());
    assert_eq!(cfg_light_gds, full_gds);
    assert_eq!(cfg_light.generated.gds_md5, full.generated.gds_md5);
    assert_eq!(cfg_light.sidecar_hash().unwrap(), full.sidecar_hash().unwrap());
    assert!(cfg_light.sidecar_eq(&light).unwrap());
    assert_eq!(cfg_light.meta, light.meta);

    // 3. replay_light and replay_interval_light succeed against LightRecording.
    let replayed = laylark_eval::replay_light(&host, &cfg, &opts, &cfg_light).unwrap();
    assert!(replayed.manifest.is_none());
    assert!(replayed.evidence.is_none());
    assert!(replayed.report.is_none());
    assert_eq!(replayed.meta, cfg_light.meta);
    assert!(replayed.sidecar_eq(&cfg_light).unwrap());

    let src = cfg_light.sidecar_source();
    let limit = cfg_light.sidecar_len();
    let sidecar = Sidecar::open(&src, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();
    let root_row = ids.rows[&ExportId::Generation(0)];
    let expected = laylark_record::prov::RerunIdentity {
        segment: stored.graph().node(root_row.node).unwrap().segment.unwrap(),
        default_provenance: laylark_record::Hash::of(
            &sidecar.block_bytes(index.provenance[&root_row.node] as usize, limit).unwrap(),
        ),
    };
    let complete = laylark_eval::replay_interval_light(
        &host,
        &cfg,
        &opts,
        &cfg_light,
        laylark_eval::TraceRequest {
            node: root_row.node,
            cold: root_row.cold.unwrap(),
            elements: 0..1,
            expected,
        },
    )
    .unwrap();
    assert!(complete.entry(0).is_some());

    // 4. ArtifactMask::ALL through record_config_spilled_light populates all docs too.
    let full_via_light = laylark_eval::record_config_spilled_light(
        &host,
        cfg_json,
        &resolve,
        spill,
        laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::ALL,
            skip_placements: false,
            allow_missing_netlists: false,
        },
        None,
    )
    .unwrap();
    assert!(full_via_light.manifest.is_some());
    assert!(full_via_light.evidence.is_some());
    assert!(full_via_light.report.is_some());
    assert_eq!(full_via_light.meta, cfg_light.meta);
    assert_eq!(full_via_light.generated.gds, full_gds);

    // 5. Source mutation triggers ReplayError::Mismatch on replay_light.
    host.insert_file(
        &main_path,
        r#"from __future__ import laylark_0_2
load("./helper.lyk", "M1", "T", "leaf")
@cell(name="top", tech=T)
def top():
    place(leaf(), x=0, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    assert!(matches!(
        laylark_eval::replay_light(&host, &cfg, &opts, &cfg_light),
        Err(ReplayError::Mismatch)
    ));
}

#[test]
fn record_config_spilled_light_netlist_map_and_no_connectivity() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let main_path = VPath::new(root, "main.lyk").unwrap();
    let nl_path = VPath::new(root, "top.sp").unwrap();
    host.insert_file(&nl_path, ".subckt TOP A B\nR1 A B 1k\n.ends\n").unwrap();
    host.insert_file(
        &main_path,
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="TOP", tech=T)
def top():
    place(box((0, 0), (1, 1)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm, netlists={"nl": "missing.sp"})
def main():
    nl = netlist("nl")
    place(top(), subckt=nl.subckts["TOP"])
"#,
    )
    .unwrap();

    let cfg_json = br#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"workspace":{"path":"."}},"entry_root":"workspace","entry_file":"main.lyk","netlist_map":{"nl":{"path":"top.sp","format":"spice"}}}"#;
    let resolve = |_: &str| Some(VPath::root_dir(root));
    let spill = laylark_eval::SpillConfig::default();
    let delivery = laylark_eval::DeliveryOptions {
        cache: true,
        artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
        skip_placements: true,
        allow_missing_netlists: false,
    };

    let mut light_gds = Vec::new();
    let light = laylark_eval::record_config_spilled_light(
        &host,
        cfg_json,
        &resolve,
        spill.clone(),
        delivery,
        Some(&mut light_gds),
    )
    .unwrap();
    assert!(light.manifest.is_none());
    assert!(light.evidence.is_none());
    assert!(light.report.is_none());
    assert!(!light.meta.has_connectivity);
    assert_eq!(light.meta.entry_target.as_deref(), Some("main"));
    assert_eq!(light.meta.sources, vec![("workspace".into(), "main.lyk".into())]);
    assert_eq!(light.meta.gen_ids, vec![0]);
    assert_eq!(light.meta.logical_roots, vec!["root:0".to_owned()]);

    // Matching typed Config with netlist_map must produce identical Sidecar and pass replay_light.
    let mut cfg = Config::default();
    cfg.roots.insert("workspace".into(), laylark_eval::MountedRoot::new(VPath::root_dir(root)));
    cfg.entry_root = "workspace".into();
    cfg.entry_file = "main.lyk".into();
    cfg.netlist_map.insert(
        "nl".into(),
        laylark_eval::NetlistOverride {
            path: "top.sp".into(),
            format: Some("spice".into()),
            md5: None,
            section: None,
            roots: None,
        },
    );
    let opts = GenerateOptions { cache: true, ..Default::default() };
    let mut full_gds = Vec::new();
    let full = laylark_eval::record_spilled_to(&host, &cfg, &opts, spill, &mut full_gds).unwrap();
    assert_eq!(light_gds, full_gds);
    assert_eq!(light.sidecar_hash().unwrap(), full.sidecar_hash().unwrap());
    laylark_eval::replay_light(&host, &cfg, &opts, &light).unwrap();

    // Deferred step-6 invalid netlist_map still produces E14-1.
    let bad_json = br#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"workspace":{"path":"."}},"entry_root":"workspace","entry_file":"main.lyk","netlist_map":{"nl":{"path":"top.sp","format":"bogus"}}}"#;
    let err = laylark_eval::record_config_spilled_light(
        &host,
        bad_json,
        &resolve,
        laylark_eval::SpillConfig::default(),
        delivery,
        None,
    )
    .unwrap_err();
    assert!(matches!(err, EvalError::Diagnostic(d) if d.code.as_str() == "E14-1"));
}

#[test]
fn ephemeral_place_does_not_truncate_lazy_anchor_resolution() {
    let src = r#"from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (1, 1)), layer=A)
    anchor("p", (3, 4))
@cell(name="top", tech=T)
def top():
    b = box((0, 0), (1, 1))
    a = leaf().anchors
    place(b, layer=A, net="%s" % a)
    padding = (1000, 2000)
    place(b, layer=A, x=a["p"][0], y=a["p"][1])
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let expected_src = src.replace("x=a[\"p\"][0], y=a[\"p\"][1]", "x=3, y=4");
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let main_path = VPath::new(root, "main.lyk").unwrap();
    let ref_path = VPath::new(root, "ref.lyk").unwrap();
    host.insert_file(&main_path, src).unwrap();
    host.insert_file(&ref_path, expected_src).unwrap();

    let cfg = Config::new(main_path);
    let opts = GenerateOptions { cache: true, ..Default::default() };
    let expected = laylark_eval::generate(&host, &Config::new(ref_path), &opts).unwrap();
    let generated = laylark_eval::generate(&host, &cfg, &opts).unwrap();
    let rec = record(&host, &cfg, &opts).unwrap();
    let mut light_gds = Vec::new();
    let light = laylark_eval::record_spilled_light(
        &host,
        &cfg,
        &opts,
        laylark_eval::SpillConfig::default(),
        laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: false,
        },
        Some(&mut light_gds),
    )
    .unwrap();

    assert_eq!(generated.gds, expected.gds, "lazy anchor point must not be corrupted by truncation");
    assert_eq!(rec.generated.gds, expected.gds);
    assert_eq!(light_gds, expected.gds);
    assert_eq!(generated.gds_md5, expected.gds_md5);
    assert_eq!(rec.generated.gds_md5, expected.gds_md5);
    assert_eq!(light.generated.gds_md5, expected.gds_md5);
}

#[test]
fn literal_cache_does_not_inject_spurious_ref_aliases() {
    let src = r#"from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="C_{arg_hash()}", tech=T)
def C(xs):
    place(box((0, 0), (1, 1)), layer=A)
@cell(name="top", tech=T)
def top():
    place(C(["X" for i in (0, 1)]), x=0)
    place(C([1000 for i in (0, 1)]), x=10)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = VPath::new(root, "alias.lyk").unwrap();
    host.insert_file(&path, src).unwrap();
    let cfg = Config::new(path);
    let cold = record(&host, &cfg, &GenerateOptions { cache: false, ..Default::default() }).unwrap();
    let warm = record(&host, &cfg, &GenerateOptions { cache: true, ..Default::default() }).unwrap();
    assert_eq!(cold.sidecar, warm.sidecar);

    let bytes = cold.sidecar.as_slice();
    let limit = bytes.len() as u64;
    let sidecar = Sidecar::open(&bytes, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let graph = stored.graph();
    let ids = stored.identities(limit).unwrap().unwrap();
    let mut checked = 0usize;
    for row in ids.rows.values() {
        let node = graph.node(row.node).unwrap();
        if !node.name.starts_with(b"C_") {
            continue;
        }
        let raw = match &node.arguments {
            laylark_record::graph::Arguments::Inline(bytes) => bytes.clone(),
            laylark_record::graph::Arguments::External { hash, .. } => {
                index.packed_bytes(&sidecar, *hash, limit).unwrap()
            }
        };
        let payload = std::str::from_utf8(&raw).unwrap();
        assert!(
            !payload.contains("\"ref\""),
            "literal evaluation must not emit spurious ref aliases: {payload}"
        );
        checked += 1;
    }
    assert_eq!(checked, 2, "expected both C(...) argument payloads to be inspected");
}

#[test]
fn light_replay_detects_single_cell_netlist_binding_and_lenient_changes() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let cell_path = VPath::new(root, "unit.lyk").unwrap();
    let nl_path = VPath::new(root, "sch.sp").unwrap();
    host.insert_file(&nl_path, ".subckt sub1 A\n.ends\n.subckt sub2 A\n.ends\n").unwrap();
    host.insert_file(
        &cell_path,
        r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="UNIT", tech=T)
def unit():
    place(box((0, 0), (1, 1)), layer=M1)
"#,
    )
    .unwrap();

    let mut cfg = Config::default();
    cfg.roots.insert("workspace".into(), laylark_eval::MountedRoot::new(VPath::root_dir(root)));

    let make_opts = |subckt: &str, lenient: bool| GenerateOptions {
        cache: true,
        lenient,
        single_cell: Some(laylark_eval::SingleCell {
            root: "workspace".into(),
            file: "unit.lyk".into(),
            cell: "unit".into(),
            tech: laylark_eval::Tech {
                root: "workspace".into(),
                file: "unit.lyk".into(),
                class: "T".into(),
            },
            netlist_binding: Some(laylark_eval::NetlistBinding {
                netlist: "sch".into(),
                subckt: subckt.into(),
                netmap: None,
                devmap: None,
            }),
            name: None,
            dbu: laylark_num::Num::ratio(1, 1000).unwrap(),
            grid: laylark_num::Num::ratio(1, 1000).unwrap(),
            libname: None,
            units: None,
            gds_header: None,
            netlists: Some(laylark_eval::ArgumentValue::Dict(vec![(
                laylark_eval::ArgumentValue::String("sch".into()),
                laylark_eval::ArgumentValue::String("sch.sp".into()),
            )])),
            args: vec![],
            kwargs: vec![],
        }),
        ..Default::default()
    };

    let opts_sub1 = make_opts("sub1", false);
    let mut gds = Vec::new();
    let light = laylark_eval::record_spilled_light(
        &host,
        &cfg,
        &opts_sub1,
        laylark_eval::SpillConfig::default(),
        laylark_eval::DeliveryOptions {
            cache: true,
            artifacts: laylark_eval::ArtifactMask::GDS_ONLY,
            skip_placements: true,
            allow_missing_netlists: false,
        },
        Some(&mut gds),
    )
    .unwrap();
    assert!(light.manifest.is_none() && light.evidence.is_none() && light.report.is_none());

    // Identical options replay cleanly.
    laylark_eval::replay_light(&host, &cfg, &opts_sub1, &light).unwrap();

    // Prepare a valid TraceRequest for replay_interval_light.
    let src = light.sidecar_source();
    let limit = light.sidecar_len();
    let sidecar = Sidecar::open(&src, limit).unwrap();
    let index = sidecar.content_index(limit).unwrap().unwrap();
    let stored = sidecar.load_graph(limit).unwrap();
    let ids = stored.identities(limit).unwrap().unwrap();
    let root_row = ids.rows[&ExportId::Generation(0)];
    let expected = laylark_record::prov::RerunIdentity {
        segment: stored.graph().node(root_row.node).unwrap().segment.unwrap(),
        default_provenance: laylark_record::Hash::of(
            &sidecar.block_bytes(index.provenance[&root_row.node] as usize, limit).unwrap(),
        ),
    };
    let req = || laylark_eval::TraceRequest {
        node: root_row.node,
        cold: root_row.cold.unwrap(),
        elements: 0..1,
        expected,
    };
    laylark_eval::replay_interval_light(&host, &cfg, &opts_sub1, &light, req()).unwrap();

    // Changing sub1 -> sub2 must be rejected even under GDS_ONLY.
    let opts_sub2 = make_opts("sub2", false);
    assert!(matches!(
        laylark_eval::replay_light(&host, &cfg, &opts_sub2, &light),
        Err(ReplayError::Mismatch)
    ));
    assert!(matches!(
        laylark_eval::replay_interval_light(&host, &cfg, &opts_sub2, &light, req()),
        Err(ReplayError::Mismatch)
    ));

    // Changing lenient mode must also be rejected.
    let opts_lenient = make_opts("sub1", true);
    assert!(matches!(
        laylark_eval::replay_light(&host, &cfg, &opts_lenient, &light),
        Err(ReplayError::Mismatch)
    ));
}
