#![cfg(not(target_arch = "wasm32"))]
use laylark_raster::{Budget, Layer, engine::Engine};
use laylark_record::{Bounds, sidecar::Json};
use laylark_serve::{
    Design, DesignOptions, LayerJob, LayerOutcome, PreparedDesign, Response, Scene, envelope::*,
    run_query,
};
use laylark_view::{
    budget::Usage,
    session::{control, *},
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

struct Resources(BTreeMap<String, Vec<u8>>);
impl RemoteFetcher for Resources {
    fn fetch(&self, url: &str, limit: u64) -> io::Result<Vec<u8>> {
        let bytes = self.0.get(url).expect("only mapped URLs");
        assert_eq!(bytes.len() as u64, limit);
        Ok(bytes.clone())
    }
}
fn data(d: &mut Design<'_>, route: &str) -> Vec<u8> {
    match d.request(route, &[]).unwrap() {
        Response::Data(b) => b.into_owned(),
        Response::Json(s) => s.into_bytes(),
    }
}
fn observe<'a>(b: &'a Budget<'a>, d: &mut Design<'a>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for route in ["/gds", "/evidence", "/manifest", "/report", "/inventory", "/replay", "/record"] {
        out.push(data(d, route));
    }
    let Json::Object(m) = Json::parse(std::str::from_utf8(&out[4]).unwrap()).unwrap() else {
        panic!()
    };
    let Json::Array(nodes) = &m["structs"] else { panic!() };
    let Json::Array(roots) = &m["roots"] else { panic!() };
    let Json::Array(layers) = &m["layers"] else { panic!() };
    let Json::Array(pair) = &layers[0] else { panic!() };
    let layer = Layer(
        pair[0].encode().unwrap().parse().unwrap(),
        pair[1].encode().unwrap().parse().unwrap(),
    );
    let root = roots[0].encode().unwrap();
    let leaf = nodes
        .iter()
        .find_map(|n| {
            let Json::Object(n) = n else { return None };
            (n["ownBbox"] != Json::Null && n["refCount"] == Json::Number("0".into()))
                .then(|| n["node"].encode().unwrap())
        })
        .unwrap_or_else(|| root.clone());
    let one = Ratio { num: 1, den: 1 };
    let view = Viewport {
        device_box: Bounds { min: [0; 2], max: [256; 2] },
        credit: 32 << 20,
        grid: Grid {
            center: [Ratio { num: 0, den: 1 }; 2],
            dbu_per_pixel: Ratio { num: 100, den: 1 },
            dpr: one,
            offset: [0; 2],
            cross_width: 1,
            halo: false,
        },
    };
    let jobs = [false, true].map(|bitmap| LayerJob {
        layer,
        bitmap,
        prefer_vectors: false,
        whole_scope: false,
        preview_step: None,
        focus_box: None,
        streamed_only: false,
        covered_box: view.device_box,
    });
    let mut packets = [vec![], vec![]];
    d.render_layers_parallel(view, &jobs, 128 << 20, 2, &AtomicBool::new(false), |r| {
        let LayerOutcome::Ready { lldb, bitmap, .. } = r.outcome else { panic!("{:?}", r.outcome) };
        assert_eq!(bitmap, r.index == 1);
        assert!(lldb.windows(4).any(|v| v == b"LLDB"));
        packets[r.index] = lldb;
    })
    .unwrap();
    out.extend(packets);
    let offer = Offer {
        lldb_version: 1,
        vectors: VECTOR_KINDS,
        planes: ALL_PLANES,
        filter_groups: true,
        electrical: Default::default(),
    };
    let mut e = Engine::open(b, view, offer, offer, Default::default()).unwrap();
    let input = d.query_input().unwrap();
    let cfg = input.config;
    let file = if let Some(single) = &input.options.single_cell {
        format!("{}/{}", single.root, single.file)
    } else {
        format!("{}/{}", cfg.entry_root, cfg.entry_file)
    };
    let fields = [
        format!(
            r#""op":"pick","root":{root},"window":["-100000","-100000","100000","100000"],"layers":{},"mode":"through","limit":4,"max_depth":32,"path_scratch":"1048576""#,
            m["layers"].encode().unwrap()
        ),
        format!(r#""op":"exact","node":{leaf},"ordinal":"0""#),
        format!(r#""op":"source","tier":"default","node":{leaf},"ordinal":"0""#),
        format!(
            r#""op":"search","tier":"resident","file":"{file}","lines":[1,200],"limit":10,"offset":"0""#
        ),
    ];
    for (i, field) in fields.iter().enumerate() {
        let id = i + 1;
        let q = Json::parse(&format!(
            r#"{{"revision":"1","view":"1","request":"{id}","group":0,{field}}}"#
        ))
        .unwrap();
        let r = run_query(&mut e, b, control::ticket(&q).unwrap(), &q, d.query_source()).unwrap();
        assert!(!r.contains("unavailable"), "{field} {r}");
        if i == 0 {
            assert!(r.contains(r#""kind":"el""#), "{r}")
        }
        out.push(r.into_bytes())
    }
    out
}

fn compare(original: &Path, mixed: &Path, web: &Path) {
    let b = Budget::new(Usage { limit: 1 << 30, ..Default::default() }, None).unwrap();
    let mut disk = Design::open_config(&b, original.into(), Default::default()).unwrap();
    let reference = observe(&b, &mut disk);
    let local = WorkspaceEnvelope::parse(&fs::read(mixed).unwrap()).unwrap().inspect();
    let mut urls = BTreeMap::new();
    for row in local.local_directories {
        for f in row.files {
            urls.insert(
                format!("https://example.org/{}/{}", row.key, f.rel_path),
                fs::read(Path::new(&row.path).join(f.rel_path)).unwrap(),
            );
        }
    }
    let remote = fs::read(web).unwrap();
    let opts = EnvelopeOptions {
        allow_remote: true,
        allowed_origins: vec!["https://example.org".into()],
        ..Default::default()
    };
    let prepared = PreparedDesign::open_envelope_with_fetcher(
        &remote,
        DesignOptions::default(),
        opts,
        &Resources(urls),
    )
    .unwrap();
    let mixed =
        Design::open_envelope(&b, mixed.into(), Default::default(), Default::default()).unwrap();
    for mut d in [mixed, Design::from_prepared(&b, prepared)] {
        let load = String::from_utf8(data(&mut d, "/load")).unwrap();
        assert!(load.contains(r#""readonly":true"#) && !load.contains(r#""readonly":false"#));
        for path in ["/entry", "/save", "/overwrite"] {
            assert!(matches!(d.request(path, b"{}"), Err(403)))
        }
        assert!(!d.refresh(true, &mut |_, _| panic!()).unwrap());
        assert!(!d.poll());
        for (i, (a, v)) in reference.iter().zip(observe(&b, &mut d)).enumerate() {
            assert!(a == &v, "different artifact {i} ({} vs {})", a.len(), v.len())
        }
    }
    eprintln!(
        "{} files={} bytes={} GDS={} BLAKE3={} evidence={} LLRC={} vectors={} tiles={} queries={:?}",
        original.parent().unwrap().file_name().unwrap().to_string_lossy(),
        local.total_files,
        local.total_bytes,
        reference[0].len(),
        blake3::hash(&reference[0]),
        reference[1].len(),
        reference[6].len(),
        reference[7].len(),
        reference[8].len(),
        reference[9..].iter().map(Vec::len).collect::<Vec<_>>()
    );
}
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
#[test]
fn native_mixed_and_mock_web_equivalence() {
    let root = Temp(std::env::temp_dir().join(format!("laylark-envelope-{}", std::process::id())));
    let dir = root.0.join("app");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m.lyk"), SOURCE).unwrap();
    let cfg = r#"{"schema":"laylark.eval_config","schema_version":"0.2","roots":{"r":{"path":"app"}},"entry_root":"r","entry_file":"m.lyk","resource_limits":{"steps":9007199254740993}}"#;
    let config = root.0.join("eval-config.json");
    fs::write(&config, cfg).unwrap();
    let mixed = root.0.join("mixed.json");
    let web = root.0.join("web.json");
    let json = |s: &str| Json::String(s.into()).encode().unwrap();
    let path = json(dir.canonicalize().unwrap().to_str().unwrap());
    let digest = format!(r#""sha256":"{SHA}","size":{}"#, SOURCE.len());
    let save = |file: &Path, items: String| {
        fs::write(file,format!(r#"{{"schema":"laylark.workspace_envelope","schema_version":"0.1","eval_config":{},"directories":{{"app":{items}}}}}"#,json(cfg))).unwrap()
    };
    save(&mixed, format!(r#"{{"path":{path},"allow":{{"m.lyk":{{{digest}}}}}}}"#));
    save(
        &web,
        format!(r#"{{"files":{{"m.lyk":{{{digest},"src":"https://example.org/app/m.lyk"}}}}}}"#),
    );
    compare(&config, &mixed, &web);
    let b = Budget::new(Usage { limit: 1 << 30, ..Default::default() }, None).unwrap();
    let mut d =
        Design::open_envelope(&b, mixed.clone(), Default::default(), Default::default()).unwrap();
    assert_eq!(d.query_input().unwrap().config.limits.steps, 9007199254740993);
    let Response::Json(file) = d.request("/file", br#"{"root":"r","file":"m.lyk"}"#).unwrap()
    else {
        panic!()
    };
    assert!(file.contains(r#""readonly":true"#));
    fs::write(dir.join("m.lyk"), "changed").unwrap();
    assert!(!d.poll());
    assert_eq!(data(&mut d, "/source"), SOURCE.as_bytes());
    assert!(PreparedDesign::open_envelope(mixed, Default::default(), Default::default()).is_err());
    // Optional local TOA exports use the identical assertions. No download.
    if let (Some(runs), Some(exports)) =
        (std::env::var_os("LAYLARK_TOA_RUNS"), std::env::var_os("LAYLARK_TOA_EXPORTS"))
    {
        for name in ["s1-sealed", "s2a", "s3c"] {
            let dir = Path::new(&exports).join(name);
            compare(
                &Path::new(&runs).join(name).join("eval-config.json"),
                &dir.join("mixed.json"),
                &dir.join("web.json"),
            );
        }
    }
}
const SOURCE: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((0,0),(1,1)),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;
const SHA: &str = "f9b9e5f0036466eafe14a4038c8149346d0a2fb795d70d2bdeeacdd576db9e5f";
