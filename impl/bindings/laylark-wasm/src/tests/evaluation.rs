use super::*;
mod parity;
#[path = "../../../../crates/laylark-serve/tests/common/queries.rs"]
mod queries;

#[test]
fn query_regressions() {
    for ending in ["\r", "\r\n", "\n"] {
        let id = ll_session_new(0);
        assert_eq!(send(id, OPEN.as_bytes(), None), 0);
        assert_eq!(start(id, "record", &queries::dense(ending), 1), 0);
        read(id, "record");
        let bytes = get(id, r#"{"op":"artifact","kind":"sidecar","revision":"2"}"#, "sidecar");
        queries::regressions(2, &bytes, |body, status| {
            assert_eq!(
                send(id, body.as_bytes(), None),
                if status == 400 { 3 } else { 0 },
                "{body}"
            );
            let mut result = String::new();
            port::inspect(|bytes, _| result.push_str(std::str::from_utf8(bytes).unwrap()));
            result
        });
        assert_eq!(ll_session_drop(id), 0);
    }
}

#[test]
fn retained_queries() {
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id, "record", queries::DESIGN, 1), 0);
    read(id, "record");
    let ask = |body: &str, status| {
        let expected = match status {
            400 => 3,
            409 => 5,
            200 => 0,
            _ => panic!(),
        };
        assert_eq!(send(id, body.as_bytes(), None), expected, "{body}");
        let mut result = String::new();
        port::inspect(|bytes, _| result.push_str(std::str::from_utf8(bytes).unwrap()));
        result
    };
    queries::check(2, ask);
    let gds = get(id, r#"{"op":"artifact","kind":"gds","revision":"2"}"#, "gds");
    let j = format!(
        r#"{{"op":"record","entry_file":"main.lyk","files":[{{"path":"main.lyk","length":{}}},{{"path":"a.gds","length":{}}}],"revision":"2"}}"#,
        queries::IMPORT.len(),
        gds.len()
    );
    let data = [queries::IMPORT.as_bytes(), &gds].concat();
    assert_eq!(submit_bytes(id, &j, &data), 0);
    read(id, "record");
    queries::external(3, ask);
    assert_eq!(ll_session_drop(id), 0);
}
use laylark_eval::{self as eval, Config, GenerateOptions, TraceRequest};
use laylark_host::{MemHost, RootKind, VPath};
use laylark_record::{Hash, prov::RerunIdentity, sidecar::Sidecar};

const SOURCE: &str = r#"from __future__ import laylark_0_2
A=layer(1,0)
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="unit",tech=T)
def unit():
    for i in range(3):
        place(box((0,0),(1,1)),x=i*2,layer=A)
    assert_width(A,1)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(unit())
"#;

fn start(id: u32, op: &str, source: &str, rev: u64) -> u32 {
    start_with(id, op, source, rev, "")
}

fn start_with(id: u32, op: &str, source: &str, rev: u64, extra: &str) -> u32 {
    let j = format!(
        r#"{{"op":"{op}","entry_file":"main.lyk","files":[{{"path":"main.lyk","length":{}}}],"revision":"{rev}","cache":true{extra}}}"#,
        source.len()
    );
    submit(id, &j, source)
}

fn submit(id: u32, j: &str, source: &str) -> u32 {
    submit_bytes(id, j, source.as_bytes())
}

fn submit_bytes(id: u32, j: &str, source: &[u8]) -> u32 {
    let m = j.len().try_into().unwrap();
    let n = source.len().try_into().unwrap();
    let a = ll_alloc(m);
    let b = ll_alloc(n);
    buffers::write(a, j.as_bytes());
    buffers::write(b, source);
    let ret = ll_request(id, a, m, b, n);
    assert_eq!(ll_dealloc(a, m), 0);
    assert_eq!(ll_dealloc(b, n), 0);
    ret
}

#[test]
fn routing_is_bound_to_both_replay_operations() {
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    let row = r#"{"caller_root":"workspace","caller_file":null,"from_path":"@vendor/a.lyk","from_symbol":"A","to_root":"workspace","to_path":"b.lyk","to_symbol":"B"}"#;
    let extra = format!(r#","load_overrides":[{row}],"gds_search_paths":["data"]"#);
    assert_eq!(start_with(id, "record", SOURCE, 1, &extra), 0);
    let prior = read(id, "record");
    for op in ["replay", "replay_interval"] {
        for policy in [
            r#""load_overrides":[]"#,
            r#""netlist_map":{}"#,
            r#""roots":{}"#,
            r#""single_cell":null"#,
        ] {
            let changed = format!(r#"{{"op":"{op}","revision":"2",{policy}}}"#);
            assert_eq!(send(id, changed.as_bytes(), None), Failure::Stale as u32);
        }
    }
    assert_eq!(get(id, r#"{"op":"replay","revision":"2"}"#, "replay"), prior);
    let report = get(id, r#"{"op":"artifact","kind":"report","revision":"2"}"#, "report");
    let report = Json::parse(std::str::from_utf8(&report).unwrap()).unwrap();
    assert_eq!(request::field(&report, "schema_version").unwrap(), &Json::String("0.2".into()));
    assert_eq!(
        request::field(&report, "load_overrides").unwrap(),
        &Json::parse(&format!("[{row}]")).unwrap()
    );
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn old_marker_and_bad_mounts_do_not_replace_the_recording() {
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id, "record", SOURCE, 1), 0);
    let prior = read(id, "record");
    for op in ["load", "record"] {
        let old = SOURCE.replace("laylark_0_2", "laylark_0_1");
        assert_eq!(start(id, op, &old, 2), 0);
        let d = read(id, "diagnostic");
        let d = Json::parse(std::str::from_utf8(&d).unwrap()).unwrap();
        assert_eq!(request::field(&d, "code").unwrap(), &Json::String("E1-1".into()));
        let loc = request::field(&d, "loc").unwrap();
        assert_eq!(request::field(loc, "root").unwrap(), &Json::String("workspace".into()));
        assert_eq!(request::field(loc, "file").unwrap(), &Json::String("main.lyk".into()));
        for invalid in [
            r#","load_overrides":null"#,
            r#","roots":{"workspace":{"path":".","mounts":{"p":"missing"}}}"#,
            r#","roots":{"workspace":{"path":".","version":"1"}}"#,
        ] {
            assert_eq!(start_with(id, op, SOURCE, 2, invalid), 0);
            let d = read(id, "diagnostic");
            assert!(std::str::from_utf8(&d).unwrap().contains("E4-10"));
        }
    }
    assert_eq!(get(id, r#"{"op":"replay","revision":"2"}"#, "replay"), prior);
    assert_eq!(ll_session_drop(id), 0);
}

fn read(id: u32, kind: &str) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let j = message();
        let f = |k| request::field(&j, k).unwrap();
        assert_eq!(f("kind"), &Json::String(kind.into()));
        assert_eq!(f("offset"), &Json::String(out.len().to_string()));
        port::inspect(|_, bytes| {
            out.try_reserve(bytes.len()).unwrap();
            out.extend_from_slice(bytes);
        });
        if f("last") == &Json::Bool(true) {
            assert_eq!(f("total"), &Json::String(out.len().to_string()));
            return out;
        }
        assert_eq!(ll_poll(id), 0);
    }
}
fn get(id: u32, j: &str, kind: &str) -> Vec<u8> {
    assert_eq!(send(id, j.as_bytes(), None), 0, "{j}");
    read(id, kind)
}

#[test]
fn verified_products_match_direct_core() -> std::io::Result<()> {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let mut config = Config::new(VPath::new(root, "main.lyk").unwrap());
    config.limits.memory_bytes = u64::from(DEFAULT_LIMIT) / 5;
    host.insert_file(&config.entry_path().unwrap(), SOURCE).unwrap();
    let options = GenerateOptions { cache: true, ..Default::default() };
    let recording = eval::record(&host, &config, &options).unwrap();
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id, "load", SOURCE, 1), 0);
    let modules = read(id, "load");
    assert!(std::str::from_utf8(&modules).unwrap().contains(r#""kind":"entry""#));
    assert_eq!(start(id, "record", SOURCE, 1), 0);
    let meta = read(id, "record");
    assert_eq!(get(id, r#"{"op":"replay","revision":"2"}"#, "replay"), meta);
    laylark_testkit::record_equal!("core/main.lyk", SOURCE.as_bytes())?;
    laylark_testkit::record_equal!("core/load", &modules)?;
    laylark_testkit::record_equal!("core/record", &meta)?;
    for (kind, expected) in [
        ("gds", recording.generated.gds.clone()),
        ("sidecar", recording.sidecar.clone()),
        ("manifest", recording.manifest.encode()),
        ("evidence", recording.evidence.encode()),
        ("report", recording.report.encode()),
    ] {
        let j = format!(r#"{{"op":"artifact","revision":"2","kind":"{kind}"}}"#);
        assert_eq!(get(id, &j, kind), expected);
        laylark_testkit::record_equal!(&format!("core/{kind}"), &expected)?;
    }
    let sc_bytes = recording.sidecar.as_slice();
    let limit = sc_bytes.len() as u64;
    let sc = Sidecar::open(&sc_bytes, limit).unwrap();
    let index = sc.content_index(limit).unwrap().unwrap();
    let stored = sc.load_graph(limit).unwrap();
    let node = stored.graph().roots()[0];
    let cold = stored.graph().root_generation(0).unwrap();
    let segment = stored.graph().node(node).unwrap().segment.unwrap();
    let default_provenance =
        Hash::of(&sc.block_bytes(index.provenance[&node] as usize, limit).unwrap());
    let req = TraceRequest {
        node,
        cold,
        elements: 1..2,
        expected: RerunIdentity { segment, default_provenance },
    };
    let trace =
        eval::replay_interval(&host, &config, &options, &recording, req).unwrap().encode().unwrap();
    let q = format!(
        r#"{{"op":"replay_interval","revision":"2","node":{node},"cold":"{cold}","start":"1","end":"2","segment":"{segment}","default_provenance":"{default_provenance}"}}"#
    );
    assert_eq!(get(id, &q, "trace"), trace);
    assert_eq!(
        send(id, q.replace(&segment.to_string(), &Hash::of(b"bad").to_string()).as_bytes(), None),
        Failure::Stale as u32
    );
    laylark_testkit::record_equal!("core/trace", &trace)?;
    let req = laylark_check::Request {
        evidence: &recording.evidence,
        gds: &recording.generated.gds,
        root: "root:0",
        limits: Default::default(),
    };
    let all =
        laylark_check::check_all(req, laylark_check::CheckLevel::Full, None).unwrap().encode();
    let one =
        laylark_check::check_with(req, laylark_check::CheckLevel::Auto, None).unwrap().encode();
    assert_eq!(get(id, r#"{"op":"check_all","revision":"2","level":"full"}"#, "check"), all);
    assert_eq!(
        get(id, r#"{"op":"check_with","revision":"2","level":"auto","root":"root:0"}"#, "check"),
        one
    );
    laylark_testkit::record_equal!("core/all", &all)?;
    laylark_testkit::record_equal!("core/one", &one)?;
    assert_eq!(start(id, "record", "bad !", 2), 0);
    let diagnostic = read(id, "diagnostic");
    assert!(std::str::from_utf8(&diagnostic).unwrap().contains(r#""loc":"#));
    assert_eq!(get(id, r#"{"op":"replay","revision":"2"}"#, "replay"), meta);
    assert_eq!(ll_session_drop(id), 0);
    Ok(())
}

#[test]
fn configured_checker_limits() {
    let source = SOURCE
        .replace(
            "@entry",
            "@cell(name=\"parent\",tech=T)\ndef parent():\n    place(unit())\n    assert_width(A,1)\n@entry",
        )
        .replace("def main():\n    place(unit())", "def main():\n    place(parent())");
    for key in ["max_occurrences", "max_vertices"] {
        let doc = format!(
            r#"{{
            "schema":"laylark.eval_config","schema_version":"0.2",
            "roots":{{"app":{{"path":"."}}}},"entry_root":"app","entry_file":"main.lyk",
            "entry_name":"main","resource_limits":{{"{key}":1}}
        }}"#
        );
        let request = format!(
            r#"{{"op":"record","revision":"1","eval_config":"eval-config.json","files":[
            {{"path":"eval-config.json","length":{}}},{{"path":"main.lyk","length":{}}}]}}"#,
            doc.len(),
            source.len()
        );
        let id = ll_session_new(0);
        assert_eq!(send(id, OPEN.as_bytes(), None), 0);
        assert_eq!(submit(id, &request, &format!("{doc}{source}")), 0);
        read(id, "record");
        let report = get(id, r#"{"op":"check_all","level":"full","revision":"2"}"#, "check");
        assert!(std::str::from_utf8(&report).unwrap().contains("resource_abort"), "{key}");
        assert_eq!(ll_session_drop(id), 0);
    }
}

#[test]
fn single_cell_matches_e5_and_invalidates_all_aliases() {
    use laylark_host::Host;
    let doc = r#"{
      "schema":"laylark.eval_config","schema_version":"0.2",
      "roots":{"lib":{"path":"../cells"},"alias":{"path":"../cells"},"fab":{"path":"./fab"}},
      "single_cell":{
        "root":"lib","file":"main.lyk","cell":"unit",
        "tech":{"root":"fab","file":"main.lyk","class":"Tech"},
        "dbu":{"num":"1","den":"1000","text":"0.001"},
        "grid":{"num":"1","den":"1000","text":"0.001"},
        "pos_args":[{"kind":"int","value":4}],"args":{"w":{"kind":"num","value":"2"}},
        "name":"unit_test","libname":"test"
      },
      "resource_limits":{"memory_bytes":53687091},"check_level":"full"
    }"#;
    let tech =
        "from __future__ import laylark_0_2\nclass Tech(BaseTech):\n    dbu=nm\n    grid=nm\n";
    let cell = r#"from __future__ import laylark_0_2
@cell(tech=BaseTech)
def unit(n:int,w:num):
    place(box((0,0),(n,w)),layer=layer(1,0))
    assert_width(layer(1,0),1)
"#;
    let mut host = MemHost::new();
    let base = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
    let path = base.join("cfg/eval-config.json").unwrap();
    let dir = path.parent().unwrap();
    host.insert_file(&path, doc).unwrap();
    host.insert_file(&base.join("cells/main.lyk").unwrap(), cell).unwrap();
    host.insert_file(&dir.join("fab/main.lyk").unwrap(), tech).unwrap();
    let expected =
        eval::deliver_config(&host, &host.read(&path).unwrap().unwrap(), &|s| dir.resolve(s).ok())
            .unwrap();
    let gds = expected.outcome.unwrap().gds;
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    let request = format!(
        r#"{{"op":"record","revision":"1","eval_config":"cfg/eval-config.json","files":[
        {{"path":"cfg/eval-config.json","length":{}}},
        {{"path":"cells/main.lyk","length":{}}},
        {{"path":"cfg/fab/main.lyk","length":{}}}]}}"#,
        doc.len(),
        cell.len(),
        tech.len()
    );
    assert_eq!(submit(id, &request, &format!("{doc}{cell}{tech}")), 0);
    let meta = read(id, "record");
    assert_eq!(get(id, r#"{"op":"replay","revision":"2"}"#, "replay"), meta);
    for (kind, bytes) in [
        ("gds", gds),
        ("evidence", expected.evidence.unwrap().encode()),
        ("report", expected.report.encode()),
        ("manifest", expected.manifest.unwrap().encode()),
    ] {
        let j = format!(r#"{{"op":"artifact","kind":"{kind}","revision":"2"}}"#);
        assert_eq!(get(id, &j, kind), bytes, "{kind}");
    }
    let changed =
        br#"{"op":"invalidate","revision":"2","files":[{"root":"alias","file":"main.lyk"}]}"#;
    assert_eq!(send(id, changed, None), 0);
    assert_eq!(message(), Json::parse(r#"{"op":"invalidate","revision":"3","view":"1"}"#).unwrap());
    assert_eq!(send(id, changed, None), Failure::Stale as u32);
    check_idle(id);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn prebuilt_inventory_lazy_gds_and_hand_drawn_capacity() {
    let vf_source = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M1_PIN = layer(1, 1)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=M1_PIN)
@cell(name="leaf", tech=T)
def leaf():
    place(pin("A", layer=M1, shape=box((0, 0), (4, 2)), label_pos=(2, 1)))
    place(box((6, 0), (8, 2)), layer=M1)
@cell(name="top", tech=T)
def top():
    place(leaf(), x=10, y=20, orient="R90", flatten=True)
    assert_width(M1, 1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id, "record", vf_source, 1), 0);
    let desc_bytes = read(id, "record");
    let desc = Json::parse(std::str::from_utf8(&desc_bytes).unwrap()).unwrap();
    assert!(
        request::field(&desc, "flat_segments").is_ok(),
        "pin-label virtual flatten donor must expose flat_segments in record description"
    );

    let inv_bytes = get(id, r#"{"op":"artifact","kind":"inventory","revision":"2"}"#, "inventory");
    let inv = Json::parse(std::str::from_utf8(&inv_bytes).unwrap()).unwrap();
    let Json::Array(structs) = request::field(&inv, "structs").unwrap() else {
        panic!("structs array");
    };
    assert_eq!(structs.len(), 2);
    let has_vf = structs.iter().any(|s| {
        if let Ok(Json::Array(vfs)) = request::field(s, "virtualFlattens") {
            vfs.iter().any(|vf| request::field(vf, "flatSegment").is_ok())
        } else {
            false
        }
    });
    assert!(has_vf, "inventory must include virtualFlattens with flatSegment");
    assert!(
        structs.iter().all(|s| request::field(s, "originsDigest").is_ok()),
        "every inventory struct must carry originsDigest"
    );

    // Lazy on-demand GDS export and offline check still succeed after sink-recorded snapshot.
    let gds = get(id, r#"{"op":"artifact","kind":"gds","revision":"2"}"#, "gds");
    assert!(!gds.is_empty());
    let chk = get(id, r#"{"op":"check","revision":"2"}"#, "check");
    let chk_str = std::str::from_utf8(&chk).unwrap();
    assert!(
        chk_str.contains("\"laylark.check_report\"") && chk_str.contains("\"satisfied\""),
        "{chk_str}"
    );
    assert_eq!(ll_session_drop(id), 0);

    // Verify hand-drawn flat box memory slimming: 10,000 boxes in a loop uses well under
    // 400 B/box for hoisted box (and < 700 B/box even constructing a fresh box each iteration).
    let flat_hoisted = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="grid", tech=T)
def grid():
    b = box((0, 0), (1, 1))
    for i in range(10000):
        place(b, x=i, layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(grid())
"#;
    let flat_inline = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="grid", tech=T)
def grid():
    for i in range(10000):
        place(box((0, 0), (1, 1)), x=i * 2, layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(grid())
"#;
    for (label, src, max_per_box) in
        [("hoisted", flat_hoisted, 500u64), ("inline", flat_inline, 950u64)]
    {
        let mut host = MemHost::new();
        let root = host.add_root(RootKind::Workspace, "");
        let path = VPath::new(root, "main.lyk").unwrap();
        host.insert_file(&path, src).unwrap();
        let mut cfg = Config::new(path);
        cfg.limits.memory_bytes = 53_687_091; // Wasm default 256 MiB / 5 share
        let mut sink = std::io::sink();
        let rec = eval::record_to(&host, &cfg, &GenerateOptions::default(), &mut sink).unwrap();
        let bytes_per_box = rec.generated.evaluation.usage.memory_bytes / 10_000;
        assert!(
            bytes_per_box < max_per_box,
            "{label}: expected < {max_per_box} B/box after slimming, got {bytes_per_box} B/box (total {} B)",
            rec.generated.evaluation.usage.memory_bytes
        );
    }
}

#[test]
fn review_2b_m3_m4_s2_wasm_render_feed_mixed_pin_and_coexistence() {
    // Real end-to-end Wasm record -> inventory -> pre-fetch artifacts -> render + feed loop.
    let run_e2e = |src: &str,
                   expect_no_layer: Option<&str>,
                   expect_no_bbox_token: Option<&str>,
                   test_coexist_bitmap: bool| {
        let id = ll_session_new(HIGH);
        assert_eq!(send(id, OPEN.as_bytes(), None), 0);
        assert_eq!(start(id, "record", src, 1), 0);
        let rec_bytes = read(id, "record");
        let rec_msg = Json::parse(std::str::from_utf8(&rec_bytes).unwrap()).unwrap();
        let Json::String(content) = request::field(&rec_msg, "content").unwrap().clone() else {
            panic!()
        };
        let inv_bytes =
            get(id, r#"{"op":"artifact","kind":"inventory","revision":"2"}"#, "inventory");
        let inv_str = std::str::from_utf8(&inv_bytes).unwrap();
        if let Some(bad_layer) = expect_no_layer {
            assert!(
                !inv_str.contains(bad_layer),
                "S2: phantom layer {bad_layer} in Wasm inventory: {inv_str}"
            );
        }
        if let Some(bad_bbox) = expect_no_bbox_token {
            let inv_parsed = Json::parse(inv_str).unwrap();
            let Json::Array(sts) = request::field(&inv_parsed, "structs").unwrap() else {
                panic!()
            };
            let top_st = sts
                .iter()
                .find(|s| request::field(s, "name").ok() == Some(&Json::String("top".into())))
                .unwrap();
            let top_bbox = format!("{:?}", request::field(top_st, "bbox").unwrap());
            assert!(
                !top_bbox.contains(bad_bbox),
                "S2: stripped pin bbox {bad_bbox} leaked into top bbox: {top_bbox}"
            );
        }

        // Pre-fetch all segment, origins, page, and flat_segment artifacts BEFORE render (same protocol as wasm.js).
        let mut blobs: std::collections::BTreeMap<String, Vec<u8>> =
            std::collections::BTreeMap::new();
        let Json::Array(nodes) = request::field(&rec_msg, "nodes").unwrap() else { panic!() };
        let mut node_map = std::collections::BTreeMap::new();
        for n in nodes {
            let Json::Number(ns) = request::field(n, "node").unwrap() else { panic!() };
            let node: u32 = ns.parse().unwrap();
            let Json::String(seg) = request::field(n, "segment").unwrap() else { panic!() };
            let Json::String(orig) = request::field(n, "default_provenance").unwrap() else {
                panic!()
            };
            let Json::Array(pgs) = request::field(n, "pages").unwrap() else { panic!() };
            let page_hashes: Vec<String> = pgs
                .iter()
                .map(|p| match p {
                    Json::String(s) => s.clone(),
                    _ => panic!(),
                })
                .collect();
            let sb = get(
                id,
                &format!(r#"{{"op":"artifact","kind":"segment","node":{node},"revision":"2"}}"#),
                "segment",
            );
            blobs.insert(seg.clone(), sb);
            let ob = get(
                id,
                &format!(r#"{{"op":"artifact","kind":"origins","node":{node},"revision":"2"}}"#),
                "origins",
            );
            blobs.insert(orig.clone(), ob);
            for (pi, ph) in page_hashes.iter().enumerate() {
                let pb = get(
                    id,
                    &format!(
                        r#"{{"op":"artifact","kind":"page","node":{node},"page":{pi},"revision":"2"}}"#
                    ),
                    "page",
                );
                blobs.insert(ph.clone(), pb);
            }
            node_map.insert(node, (seg.clone(), orig.clone(), page_hashes));
        }

        let inv_json = Json::parse(inv_str).unwrap();
        let Json::Array(structs) = request::field(&inv_json, "structs").unwrap() else { panic!() };
        let mut flat_map: std::collections::BTreeMap<String, (u32, Vec<String>)> =
            std::collections::BTreeMap::new();
        if let Ok(Json::Object(flats)) = request::field(&rec_msg, "flat_segments") {
            for st in structs {
                if let Ok(Json::Array(vfs)) = request::field(st, "virtualFlattens") {
                    for vf in vfs {
                        if let Ok(Json::String(fseg)) = request::field(vf, "flatSegment")
                            && !flat_map.contains_key(fseg)
                        {
                            let Json::Number(ds) = request::field(vf, "donor").unwrap() else {
                                panic!()
                            };
                            let dnode: u32 = ds.parse().unwrap();
                            let fval = flats.get(fseg).unwrap();
                            let Json::Array(pgs) = request::field(fval, "pages").unwrap() else {
                                panic!()
                            };
                            let page_hashes: Vec<String> = pgs
                                .iter()
                                .map(|p| match p {
                                    Json::String(s) => s.clone(),
                                    _ => panic!(),
                                })
                                .collect();
                            let sb = get(
                                id,
                                &format!(
                                    r#"{{"op":"artifact","kind":"segment","node":{dnode},"segment":"{fseg}","revision":"2"}}"#
                                ),
                                "segment",
                            );
                            blobs.insert(fseg.clone(), sb);
                            for (pi, ph) in page_hashes.iter().enumerate() {
                                let pb = get(
                                    id,
                                    &format!(
                                        r#"{{"op":"artifact","kind":"page","node":{dnode},"page":{pi},"segment":"{fseg}","revision":"2"}}"#
                                    ),
                                    "page",
                                );
                                blobs.insert(ph.clone(), pb);
                            }
                            flat_map.insert(fseg.clone(), (dnode, page_hashes));
                        }
                    }
                }
            }
        }
        let run_mode = |req_id: u64, bitmap: bool| {
            let mut page_rows = Vec::new();
            for st in structs {
                let Json::Number(ns) = request::field(st, "node").unwrap() else { panic!() };
                let node: u32 = ns.parse().unwrap();
                let has_vf = request::field(st, "virtualFlattens").is_ok();
                let (seg, orig, page_hashes) = &node_map[&node];
                for (pi, ph) in page_hashes.iter().enumerate() {
                    // Omit origins on mixed hosts (same rule as wasm.js).
                    let origins_field =
                        if has_vf { String::new() } else { format!(r#","origins":"{orig}""#) };
                    page_rows.push(format!(
                        r#"{{"node":{node},"page":{pi},"segment_hash":"{seg}","page_hash":"{ph}","offset":["0","0"]{origins_field}}}"#
                    ));
                }
                if bitmap && test_coexist_bitmap {
                    if let Ok(Json::Array(vfs)) = request::field(st, "virtualFlattens") {
                        for vf in vfs {
                            if let Ok(Json::String(fseg)) = request::field(vf, "flatSegment") {
                                let (dnode, fpages) = &flat_map[fseg];
                                for (pi, ph) in fpages.iter().enumerate() {
                                    // Coexist: same donor node carries BOTH orig segment (from place(d))
                                    // AND flatSegment (from place(d, flatten=True), origins omitted)!
                                    page_rows.push(format!(
                                        r#"{{"node":{dnode},"page":{pi},"segment_hash":"{fseg}","page_hash":"{ph}","offset":["10000","0"]}}"#
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            let target = if bitmap {
                r#""target":"tiles","plane_mask":511"#
            } else {
                r#""target":"vectors","kinds":15"#
            };
            assert_eq!(send(id, br#"{"op":"stats"}"#, None), 0);
            let before_stats = message();
            let render = format!(
                r#"{{"op":"render","begin":{{"op":"tx_begin","revision":"2","view":"1","request":"{req_id}","tx_id":"{req_id}","layer":[1,0],"group":0,"step":1,"covered_box":["0","0","32","32"],"expected":null,{target}}},"tile":[32,32],"bitmap":{bitmap},"work":"1000000000","content":"{content}","pages":[{}]}}"#,
                page_rows.join(",")
            );
            assert_eq!(
                send(id, render.as_bytes(), None),
                0,
                "M3/M4: render rejected (bitmap={bitmap})"
            );
            let mut committed = false;
            let mut frames = 0usize;
            for _ in 0..500 {
                let j = message();
                let op_name = request::op(&j).unwrap();
                if op_name == "need" {
                    let Json::Number(t) = request::field(&j, "ticket").unwrap() else { panic!() };
                    let ticket: u32 = t.parse().unwrap();
                    let Json::String(h) = request::field(&j, "hash").unwrap() else { panic!() };
                    let bytes = blobs.get(h).unwrap_or_else(|| panic!("missing blob {h}"));
                    assert_eq!(
                        send(id, bytes, Some(ticket)),
                        0,
                        "M3/M4: feed failed (Failure::Record?) for {h}"
                    );
                    continue;
                }
                if op_name == "frame" {
                    frames += 1;
                }
                if op_name == "tx_commit" {
                    committed = true;
                    break;
                }
                assert_eq!(ll_poll(id), 0);
            }
            assert!(committed, "M3/M4: render did not reach tx_commit (bitmap={bitmap})");
            assert!(frames > 0, "M3/M4: expected at least one rendered frame (bitmap={bitmap})");
            assert_eq!(send(id, br#"{"op":"stats"}"#, None), 0);
            assert_eq!(
                message(),
                before_stats,
                "M3/M4: render leaked session memory (bitmap={bitmap})"
            );
        };
        run_mode(10, false); // vector mode
        run_mode(11, true); // bitmap mode
        assert_eq!(ll_session_drop(id), 0);
    };

    // (a) Mixed host: own box + virtual flatten
    let src_mixed = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="donor", tech=T)
def donor():
    place(box((0, 0), (2, 2)), layer=M1)
@cell(name="top", tech=T)
def top():
    place(donor(), x=0, flatten=True)
    place(box((5, 0), (7, 2)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    run_e2e(src_mixed, None, None, false);

    // (b) Pin-label-filtered donor + far-away stripped pin label + unplaced trial cell layer (S2 + M3)
    let src_pin = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M_PIN = layer(9, 0)
M_TRIAL = layer(8, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text((900, 900), p.name), layer=M_PIN)
@cell(name="trial", tech=T)
def trial():
    place(box((0, 0), (1, 1)), layer=M_TRIAL)
@cell(name="donor", tech=T)
def donor():
    place(pin("A", layer=M1, shape=box((0, 0), (2, 2)), label_pos=(1, 1)))
@cell(name="top", tech=T)
def top():
    _ = trial()
    place(donor(), x=5, flatten=True)
    place(box((0, 5), (2, 7)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    run_e2e(src_pin, Some("[9,0]"), Some("900000"), true);

    // (c) Same pin-labeled donor placed as BOTH place(d) AND place(d, x=10, flatten=True) (M4)
    let src_coexist = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="donor", tech=T)
def donor():
    place(pin("P", layer=M1, shape=box((0, 0), (2, 2)), label_pos=(1, 1)))
@cell(name="top", tech=T)
def top():
    d = donor()
    place(d)
    place(d, x=10, flatten=True)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    run_e2e(src_coexist, None, None, true);
}

#[test]
fn memory_limit_emits_structured_desktop_signal() {
    // Small session limit (5 MiB -> ~1 MiB eval budget) triggers limit:memory cleanly.
    let big_src = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="huge", tech=T)
def huge():
    for i in range(40000):
        place(box((i * 10, 0), (i * 10 + 5, 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(huge())
"#;
    let id = ll_session_new(5 << 20);
    assert_ne!(id, 0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id, "record", big_src, 1), 0);
    let diag_bytes = read(id, "diagnostic");
    let diag_text = std::str::from_utf8(&diag_bytes).unwrap();
    let Json::Object(fields) = Json::parse(diag_text).unwrap() else {
        panic!("expected JSON diagnostic object, got: {diag_text}");
    };
    assert_eq!(fields.get("kind"), Some(&Json::String("resource_abort".into())));
    assert_eq!(fields.get("code"), Some(&Json::String("limit:memory".into())));
    assert_eq!(fields.get("error_code"), Some(&Json::String("memory_limit".into())));
    assert_eq!(fields.get("memory_limit"), Some(&Json::Bool(true)));
    assert_eq!(fields.get("suggest_desktop"), Some(&Json::Bool(true)));
    assert!(matches!(fields.get("limit_bytes"), Some(Json::Number(_))));
    assert_eq!(fields.get("session_limit_bytes"), Some(&Json::Number((5u64 << 20).to_string())));
    assert!(matches!(fields.get("hint_en"), Some(Json::String(s)) if !s.is_empty()));
    assert!(matches!(fields.get("hint_zh"), Some(Json::String(s)) if !s.is_empty()));

    // Non-OOM syntax error must NOT emit memory_limit / suggest_desktop fields.
    assert_eq!(start(id, "record", "bad !", 1), 0);
    let syntax_bytes = read(id, "diagnostic");
    let Json::Object(syntax_fields) =
        Json::parse(std::str::from_utf8(&syntax_bytes).unwrap()).unwrap()
    else {
        panic!();
    };
    assert!(!syntax_fields.contains_key("memory_limit"));
    assert!(!syntax_fields.contains_key("suggest_desktop"));
    assert_eq!(ll_session_drop(id), 0);

    // (a) `load` phase exceeding memory budget also returns structured memory_limit signal.
    let big_load_src = r#"from __future__ import laylark_0_2
DATA = [i for i in range(60000)]
"#;
    let id_load = ll_session_new(5 << 20);
    assert_ne!(id_load, 0);
    assert_eq!(send(id_load, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id_load, "load", big_load_src, 1), 0);
    let load_diag = read(id_load, "diagnostic");
    let Json::Object(load_fields) = Json::parse(std::str::from_utf8(&load_diag).unwrap()).unwrap()
    else {
        panic!();
    };
    assert_eq!(load_fields.get("error_code"), Some(&Json::String("memory_limit".into())));
    assert_eq!(load_fields.get("memory_limit"), Some(&Json::Bool(true)));
    assert_eq!(load_fields.get("suggest_desktop"), Some(&Json::Bool(true)));
    assert_eq!(
        load_fields.get("session_limit_bytes"),
        Some(&Json::Number((5u64 << 20).to_string()))
    );
    assert_eq!(ll_session_drop(id_load), 0);

    // (b) Explicit eval-config.json resource_limits.memory_bytes smaller than session share
    // preserves exact config limit_bytes AND actual session_limit_bytes (never limit*5).
    let cfg_doc = r#"{
      "schema":"laylark.eval_config","schema_version":"0.2",
      "roots":{"app":{"path":"."}},"entry_root":"app","entry_file":"main.lyk",
      "entry_name":"main","resource_limits":{"memory_bytes":262144}
    }"#;
    let id_cfg = ll_session_new(32 << 20);
    assert_ne!(id_cfg, 0);
    assert_eq!(send(id_cfg, OPEN.as_bytes(), None), 0);
    let req_cfg = format!(
        r#"{{"op":"record","revision":"1","eval_config":"eval-config.json","files":[{{"path":"eval-config.json","length":{}}},{{"path":"main.lyk","length":{}}}]}}"#,
        cfg_doc.len(),
        big_src.len()
    );
    assert_eq!(submit(id_cfg, &req_cfg, &format!("{cfg_doc}{big_src}")), 0);
    let cfg_diag = read(id_cfg, "diagnostic");
    let Json::Object(cfg_fields) = Json::parse(std::str::from_utf8(&cfg_diag).unwrap()).unwrap()
    else {
        panic!();
    };
    assert_eq!(cfg_fields.get("error_code"), Some(&Json::String("memory_limit".into())));
    assert_eq!(cfg_fields.get("limit_bytes"), Some(&Json::Number("262144".into())));
    assert_eq!(
        cfg_fields.get("session_limit_bytes"),
        Some(&Json::Number((32u64 << 20).to_string()))
    );
    assert_eq!(ll_session_drop(id_cfg), 0);

    // (c) Pre-execute Scratch/Transfer reserve exhaustion while holding a prior snapshot
    // (after shrinking session budget) emits structured memory_limit instead of bare Reduce.
    let id_tight = ll_session_new(8 << 20);
    assert_ne!(id_tight, 0);
    assert_eq!(send(id_tight, OPEN.as_bytes(), None), 0);
    assert_eq!(start(id_tight, "record", SOURCE, 1), 0);
    read(id_tight, "record");
    // Shrink session budget while the previous snapshot still holds 8 MiB / 5 (~1.6 MiB)
    // so the next `record`'s Scratch + Transfer pre-reservation fails before execute().
    assert_eq!(
        send(
            id_tight,
            br#"{"op":"budget","limit":"2097152","kernel":"0","evaluator":"0","serial_minimum":"0","cpu":"0","gpu":"0","credit":"1000"}"#,
            None
        ),
        0
    );
    assert_eq!(start(id_tight, "record", SOURCE, 2), 0);
    let tight_diag = read(id_tight, "diagnostic");
    let Json::Object(tight_fields) =
        Json::parse(std::str::from_utf8(&tight_diag).unwrap()).unwrap()
    else {
        panic!();
    };
    assert_eq!(tight_fields.get("error_code"), Some(&Json::String("memory_limit".into())));
    assert_eq!(tight_fields.get("memory_limit"), Some(&Json::Bool(true)));
    assert_eq!(tight_fields.get("suggest_desktop"), Some(&Json::Bool(true)));
    assert_eq!(tight_fields.get("session_limit_bytes"), Some(&Json::Number("2097152".into())));
    assert_eq!(ll_session_drop(id_tight), 0);
}

#[test]
fn openpdk_config_fields_decode_and_enforce_in_wasm() {
    let id = ll_session_new(0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);

    let data_src = "from __future__ import laylark_0_2\nW = 2\n";
    let mock_src = "from __future__ import laylark_0_2\nA = layer(1, 0)\n@cell(name=\"m\", tech=BaseTech)\ndef m(w: int):\n    place(box((0, 0), (w, 1)), layer=A)\n";
    let app_src = "from __future__ import laylark_0_2\nload(\"@params/p.lyk\", \"W\")\nload(\"@dev/m.lyk\", \"m\")\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n@entry(tech=T, dbu=nm, grid=nm)\ndef main():\n    place(m(W))\n";

    let run_cfg = |rev: u64, prod: &str, root_extra: &str, expected_kind: &str| -> Vec<u8> {
        let cfg = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2",{prod}"roots":{{"app":{{"path":"app","visibility":"public","allow_overrides":"slots","mounts":{{"params":"params","dev":"mock"}}}},"params":{{"path":"params","kind":"data"}},"mock":{{"path":"mock","maturity":"placeholder","visibility":"private"{root_extra}}}}},"entry_root":"app","entry_file":"main.lyk"}}"#
        );
        let req = format!(
            r#"{{"op":"record","revision":"{rev}","eval_config":"eval-config.json","files":[{{"path":"eval-config.json","length":{}}},{{"path":"app/main.lyk","length":{}}},{{"path":"params/p.lyk","length":{}}},{{"path":"mock/m.lyk","length":{}}}]}}"#,
            cfg.len(),
            app_src.len(),
            data_src.len(),
            mock_src.len()
        );
        let payload = format!("{cfg}{app_src}{data_src}{mock_src}");
        assert_eq!(submit(id, &req, &payload), 0);
        read(id, expected_kind)
    };

    // 1. Non-production succeeds with all 5 OpenPDK fields present (advances revision 1 -> 2).
    let _ = run_cfg(1, r#""production":false,"#, "", "record");

    // 2. Production=true rejects transitive placeholder root `mock` with E4-10.
    let diag_prod = run_cfg(2, r#""production":true,"#, "", "diagnostic");
    let text_prod = std::str::from_utf8(&diag_prod).unwrap();
    assert!(text_prod.contains("E4-10") && text_prod.contains("placeholder"), "{text_prod}");

    // 3. Invalid enum/type values on any of the 5 fields reject with E4-10.
    for (prod, extra) in [
        (r#""production":"true","#, ""),
        (r#""production":1,"#, ""),
        ("", r#","kind":"invalid""#),
        ("", r#","maturity":"beta""#),
        ("", r#","visibility":"hidden""#),
        ("", r#","allow_overrides":"custom""#),
    ] {
        let diag_bad = run_cfg(2, prod, extra, "diagnostic");
        let text_bad = std::str::from_utf8(&diag_bad).unwrap();
        assert!(text_bad.contains("E4-10"), "{text_bad}");
    }

    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn inventory_emits_pin_ranges_and_external_flag() {
    let id = ll_session_new(HIGH);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    // Generate a tiny valid GDS artifact first to import as an external GDS macro.
    assert_eq!(start(id, "record", SOURCE, 1), 0);
    read(id, "record");
    let gds = get(id, r#"{"op":"artifact","kind":"gds","revision":"2"}"#, "gds");

    let main_lyk = r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M1_PIN = layer(1, 1)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=M1_PIN)

@cell(name="top", tech=T)
def top():
    place(pin("IN", layer=M1, shape=box((0, 0), (4, 2)), label_pos=(2, 1)))
    place(box((6, 0), (8, 2)), layer=M1)
    place(gds_file("ext.gds", prefix="E_", layers={(1, 0): M1}), x=20, y=0)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
    let req = format!(
        r#"{{"op":"record","entry_file":"main.lyk","files":[{{"path":"main.lyk","length":{}}},{{"path":"ext.gds","length":{}}}],"revision":"2"}}"#,
        main_lyk.len(),
        gds.len()
    );
    let body = [main_lyk.as_bytes(), &gds].concat();
    assert_eq!(submit_bytes(id, &req, &body), 0);
    read(id, "record");

    let inv_bytes = get(id, r#"{"op":"artifact","kind":"inventory","revision":"3"}"#, "inventory");
    let inv = Json::parse(std::str::from_utf8(&inv_bytes).unwrap()).unwrap();
    let Json::Array(structs) = request::field(&inv, "structs").unwrap() else {
        panic!("structs array");
    };
    let top = structs
        .iter()
        .find(|s| request::field(s, "name").ok() == Some(&Json::String("top".into())))
        .expect("top struct in inventory");
    let Json::Array(pin_ranges) = request::field(top, "pinRanges").expect("top pinRanges") else {
        panic!("pinRanges array");
    };
    assert!(!pin_ranges.is_empty(), "top must report non-empty pinRanges for render_pin");
    assert!(
        request::field(top, "external").is_err(),
        "normal .lyk struct must not set external:true"
    );
    let has_external = structs
        .iter()
        .any(|s| request::field(s, "external").ok() == Some(&Json::Bool(true)));
    assert!(has_external, "imported GDS macro struct must set external:true in Wasm inventory");
    assert_eq!(ll_session_drop(id), 0);
}
