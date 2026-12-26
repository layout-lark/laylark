use super::*;
use laylark_record::sidecar::Sidecar;
use std::path::PathBuf;

#[test]
fn displayed_depth_on_site_designs() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../site/src/cases/eval-config.json")
        .canonicalize()
        .unwrap();
    for entry in ["sky", "gf", "sky_ota2", "gf_ota2", "sky_array", "gf_array"] {
        let file = file.clone();
        let options =
            laylark_serve::DesignOptions { entry_name: Some(entry.into()), ..Default::default() };
        let server = Server::start(
            Config::default(),
            [1; 32],
            || Ok([2; 32]),
            move |b| Box::new(laylark_serve::Design::open_config(b, file, options).unwrap()),
        )
        .unwrap();
        open(&server, Config::default().memory);
        let recording = post(&server, "record", 2, "", 200);
        let bytes = recording.as_slice();
        let limit = bytes.len() as u64;
        let side = Sidecar::open(&bytes, limit).unwrap();
        let stored = side.load_graph(limit).unwrap();
        let graph = stored.graph();
        let root = graph.roots()[0];
        let layers = graph
            .layers()
            .iter()
            .map(|l| format!("[{},{}]", l.0, l.1))
            .collect::<Vec<_>>()
            .join(",");
        for (id, (mode, depth)) in
            [("level", None), ("through", Some(0)), ("through", Some(1)), ("through", Some(2))]
                .into_iter()
                .enumerate()
        {
            let stop = depth.map_or(String::new(), |d| format!(r#","stop_depth":{d}"#));
            let depth = depth.unwrap_or(1usize);
            let cmd = format!(
                r#"{{"op":"pick","revision":"1","view":"1","request":"{}","group":0,"root":{root},"window":["-100000000","-100000000","100000000","100000000"],"layers":[{layers}],"mode":"{mode}","limit":64,"max_depth":{depth}{stop},"path_scratch":"1048576"}}"#,
                id + 1
            );
            let reply = String::from_utf8(post(&server, "control", 2, &cmd, 200)).unwrap();
            let Json::Object(m) = Json::parse(&reply).unwrap() else { panic!() };
            assert_eq!(
                m.get("stage"),
                Some(&Json::String("exact".into())),
                "{entry} {mode} {depth}: {reply}"
            );
            let Json::Array(hits) = &m["hits"] else { panic!() };
            assert!(!hits.is_empty(), "{entry} {depth}");
            let mut instances = std::collections::BTreeSet::new();
            for hit in hits {
                let Json::Object(fields) = hit else { panic!() };
                let Json::Array(path) = &fields["path"] else { panic!() };
                assert!(path.len() <= depth);
                let inst = fields["kind"] == Json::String("inst".into());
                assert_eq!(inst, path.len() == depth);
                assert_eq!(inst, fields["ordinal"] == Json::Null);
                if inst {
                    assert!(instances.insert(fields["path"].encode().unwrap()));
                }
            }
            if depth == 0 {
                assert_eq!(hits.len(), 1);
            }
            if depth == 1 && matches!(entry, "sky" | "gf") {
                assert_eq!(instances.len(), 5);
            }
            eprintln!(
                "{entry} {mode} {depth}: {} hits ({} instances)",
                hits.len(),
                instances.len()
            );
        }
    }
}
