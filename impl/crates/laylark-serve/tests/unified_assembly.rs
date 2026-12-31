#![cfg(not(target_arch = "wasm32"))]

use laylark_raster::Budget;
use laylark_record::sidecar::Json;
use laylark_serve::{
    Design, DesignOptions, PreparedDesign, Response, Scene, envelope::EnvelopeOptions, sha256_hex,
};
use laylark_view::budget::Usage;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("laylark-serve-unified-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const MOCK_PDK_TECH: &str = r#"from __future__ import laylark_0_2

M1 = layer(1, 0)
M2 = layer(2, 0)

class MockTech(BaseTech):
    dbu = nm
    grid = nm
    connectivity = connectivity([M1, M2])
"#;

const MOCK_OTA_NETLIST: &str = r#"* synthetic ota netlist
.subckt ota IN OUT
M1 OUT IN 0 0 nch w=2u l=0.18u
.ends ota
"#;

const MOCK_LAYOUT_WITH_PDK_AND_NL: &str = r#"from __future__ import laylark_0_2
load("@pdk/tech.lyk", "MockTech", "M1")

@cell(name="ota_top", tech=MockTech)
def ota_top():
    place(box((0, 0), (4, 2)), layer=M1)
    place(box((10, 0), (14, 2)), layer=M1)
    place(pin("in", layer=M1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))
    place(pin("out", layer=M1, shape=box((10, 0), (11, 1)), label_pos=(10, 0)))
    device("m1", "mos", region=box((0, 0), (4, 2)), netlist_dev="M1")
    assert_width(M1, 2)
    assert_space(M1, 2)
    assert_isolated()
    assert_count(sel.self(M1), 2)

@entry(tech=MockTech, dbu=nm, grid=nm, netlists={"sch": "ota.sp"})
def main():
    sch = netlist("sch").subckts["ota"]
    place(ota_top(), subckt=sch, netmap={"in": "IN", "out": "OUT"}, devmap={"m1": "M1"})
"#;

fn json_resp(d: &mut Design<'_>, route: &str) -> String {
    let Response::Json(s) = d.request(route, b"").unwrap() else {
        panic!("expected JSON from {route}");
    };
    s
}

#[test]
fn toa_partial_eval_config_resolves_relative_netlist_and_patches_unbound_pdk_slot() {
    let dir = TempDir::new("toa-partial-cfg");
    let app_dir = dir.path().join("layout");
    let nl_dir = dir.path().join("netlists").join("nl-0001");
    let pdk_dir = dir.path().join("mock_pdk");
    fs::create_dir_all(&app_dir).unwrap();
    fs::create_dir_all(&nl_dir).unwrap();
    fs::create_dir_all(&pdk_dir).unwrap();

    fs::write(app_dir.join("main.lyk"), MOCK_LAYOUT_WITH_PDK_AND_NL).unwrap();
    fs::write(nl_dir.join("ota.sp"), MOCK_OTA_NETLIST).unwrap();
    fs::write(pdk_dir.join("tech.lyk"), MOCK_PDK_TECH).unwrap();

    let cfg_path = dir.path().join("eval-config.json");
    fs::write(
        &cfg_path,
        r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": { "path": "./layout" }
  },
  "netlist_map": {
    "sch": { "path": "ota.sp", "roots": ["./netlists/nl-0001"] }
  },
  "entry_root": "app",
  "entry_file": "main.lyk"
}"#,
    )
    .unwrap();

    let budget = Budget::new(Usage { limit: 256 << 20, ..Default::default() }, None).unwrap();

    // Without mounting @pdk, opening fails on unmounted slot.
    assert!(Design::open_config(&budget, cfg_path.clone(), DesignOptions::default()).is_err());

    // Patching unbound @pdk succeeds while keeping ./netlists/nl-0001 relative to eval-config.json.
    let mut opts = DesignOptions::default();
    opts.mounts.insert("pdk".into(), pdk_dir.clone());
    let mut design = Design::open_config(&budget, cfg_path.clone(), opts).unwrap();
    assert!(design.missing_netlists().is_empty());
    let load = json_resp(&mut design, "/load");
    assert!(load.contains("ota.sp") || load.contains("main.lyk"));
    let ev = json_resp(&mut design, "/evidence");
    assert!(ev.contains("ota.sp"));
    let _ = json_resp(&mut design, "/replay");

    // Attempting to override manifest-bound netlist_map.sch must be rejected (InvalidInput).
    let alt_nl = dir.path().join("alt.sp");
    fs::write(&alt_nl, MOCK_OTA_NETLIST).unwrap();
    let mut override_nl = DesignOptions::default();
    override_nl.mounts.insert("pdk".into(), pdk_dir.clone());
    override_nl.netlist_map.insert("sch".into(), alt_nl);
    let err = Design::open_config(&budget, cfg_path.clone(), override_nl)
        .err()
        .expect("must reject manifest-bound netlist override");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn toa_partial_workspace_envelope_patches_only_unbound_slots_and_protects_sealed_entries() {
    let dir = TempDir::new("toa-partial-env");
    let pdk_dir = dir.path().join("mock_pdk");
    fs::create_dir_all(&pdk_dir).unwrap();
    fs::write(pdk_dir.join("tech.lyk"), MOCK_PDK_TECH).unwrap();
    fs::write(pdk_dir.join("style.txt"), "mock-style-resource").unwrap();

    let main_bytes = MOCK_LAYOUT_WITH_PDK_AND_NL.as_bytes();
    let nl_bytes = MOCK_OTA_NETLIST.as_bytes();

    // Envelope with sealed d0000 (layout) and sealed d0001 (netlist), missing unbound @pdk slot.
    let eval_cfg = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": { "path": "d0000" }
  },
  "netlist_map": {
    "sch": { "path": "ota.sp", "roots": ["d0001"] }
  },
  "entry_root": "app",
  "entry_file": "main.lyk"
}"#;
    let envelope_json = format!(
        r#"{{
  "schema": "laylark.workspace_envelope",
  "schema_version": "0.1",
  "eval_config": {},
  "directories": {{
    "d0000": {{
      "files": {{
        "main.lyk": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }},
    "d0001": {{
      "files": {{
        "ota.sp": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }}
  }}
}}"#,
        Json::String(eval_cfg.into()).encode().unwrap(),
        Json::String(MOCK_LAYOUT_WITH_PDK_AND_NL.into()).encode().unwrap(),
        main_bytes.len(),
        sha256_hex(main_bytes),
        Json::String(MOCK_OTA_NETLIST.into()).encode().unwrap(),
        nl_bytes.len(),
        sha256_hex(nl_bytes),
    );

    let budget = Budget::new(Usage { limit: 256 << 20, ..Default::default() }, None).unwrap();

    // 1. Patching unbound @pdk slot succeeds.
    let mut opts = DesignOptions::default();
    opts.mounts.insert("pdk".into(), pdk_dir.clone());
    let prepared = PreparedDesign::open_envelope_bytes(
        envelope_json.as_bytes(),
        opts,
        EnvelopeOptions::default(),
    )
    .unwrap();
    assert!(prepared.missing_netlists().is_empty());
    let mut design = Design::from_prepared(&budget, prepared);

    let load = json_resp(&mut design, "/load");
    assert!(load.contains(r#""readonly_envelope":true"#));
    assert!(load.contains(r#""root":"pdk""#));
    assert!(matches!(design.request("/save", b"{}"), Err(403)));
    assert!(matches!(design.request("/entry", b"{}"), Err(403)));
    let _ = json_resp(&mut design, "/replay");
    let _ = json_resp(&mut design, "/manifest");
    let _ = json_resp(&mut design, "/evidence");
    let _ = json_resp(&mut design, "/report");

    // 2. Attempting to overwrite already-bound netlist_map.sch must fail with InvalidInput.
    let alt_nl = dir.path().join("override.sp");
    fs::write(&alt_nl, MOCK_OTA_NETLIST).unwrap();
    let mut bad_nl = DesignOptions::default();
    bad_nl.mounts.insert("pdk".into(), pdk_dir.clone());
    bad_nl.netlist_map.insert("sch".into(), alt_nl);
    let err = PreparedDesign::open_envelope_bytes(
        envelope_json.as_bytes(),
        bad_nl,
        EnvelopeOptions::default(),
    )
    .err()
    .expect("must reject overwriting bound envelope netlist");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    // 3. Attempting to pass entry_name or gds_search_paths to envelope must fail with InvalidInput.
    let mut bad_entry = DesignOptions::default();
    bad_entry.mounts.insert("pdk".into(), pdk_dir.clone());
    bad_entry.entry_name = Some("main".into());
    let err = PreparedDesign::open_envelope_bytes(
        envelope_json.as_bytes(),
        bad_entry,
        EnvelopeOptions::default(),
    )
    .err()
    .expect("must reject entry_name override on envelope");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    // 4. Attempting to overwrite an already-bound @slot in an envelope must fail with InvalidInput.
    let bound_eval_cfg = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": {
    "app": { "path": "d0000", "mounts": { "pdk": "pdk_sealed" } },
    "pdk_sealed": { "path": "d0002" }
  },
  "netlist_map": {
    "sch": { "path": "ota.sp", "roots": ["d0001"] }
  },
  "entry_root": "app",
  "entry_file": "main.lyk"
}"#;
    let bound_env = format!(
        r#"{{
  "schema": "laylark.workspace_envelope",
  "schema_version": "0.1",
  "eval_config": {},
  "directories": {{
    "d0000": {{
      "files": {{
        "main.lyk": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }},
    "d0001": {{
      "files": {{
        "ota.sp": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }},
    "d0002": {{
      "files": {{
        "tech.lyk": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }}
  }}
}}"#,
        Json::String(bound_eval_cfg.into()).encode().unwrap(),
        Json::String(MOCK_LAYOUT_WITH_PDK_AND_NL.into()).encode().unwrap(),
        main_bytes.len(),
        sha256_hex(main_bytes),
        Json::String(MOCK_OTA_NETLIST.into()).encode().unwrap(),
        nl_bytes.len(),
        sha256_hex(nl_bytes),
        Json::String(MOCK_PDK_TECH.into()).encode().unwrap(),
        MOCK_PDK_TECH.len(),
        sha256_hex(MOCK_PDK_TECH.as_bytes()),
    );
    let mut bad_slot = DesignOptions::default();
    bad_slot.mounts.insert("pdk".into(), pdk_dir);
    let err = PreparedDesign::open_envelope_bytes(
        bound_env.as_bytes(),
        bad_slot,
        EnvelopeOptions::default(),
    )
    .err()
    .expect("must reject overwriting bound envelope slot");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn missing_netlist_viewer_tolerance_and_envelope_netlist_patching() {
    let dir = TempDir::new("missing-nl-serve");
    let pdk_dir = dir.path().join("mock_pdk");
    fs::create_dir_all(&pdk_dir).unwrap();
    fs::write(pdk_dir.join("tech.lyk"), MOCK_PDK_TECH).unwrap();

    let main_path = dir.path().join("main.lyk");
    fs::write(&main_path, MOCK_LAYOUT_WITH_PDK_AND_NL).unwrap();

    let budget = Budget::new(Usage { limit: 256 << 20, ..Default::default() }, None).unwrap();

    // Strict default rejects missing ota.sp.
    let mut strict = DesignOptions::default();
    strict.mounts.insert("pdk".into(), pdk_dir.clone());
    assert!(Design::open(&budget, main_path.clone(), strict).is_err());

    // Viewer mode renders full geometry and reports missing_netlists on /load and /status.
    let mut tolerant = DesignOptions {
        allow_missing_netlists: true,
        checker: Some(|input| {
            assert!(!input.gds.is_empty(), "/check must still read internal GDS bytes");
            assert!(!input.evidence.is_empty());
            Ok(r#"{"status":"ok","completed":true}"#.to_owned())
        }),
        ..Default::default()
    };
    tolerant.mounts.insert("pdk".into(), pdk_dir.clone());
    let mut design = Design::open(&budget, main_path, tolerant).unwrap();
    assert_eq!(design.missing_netlists().len(), 1);
    assert_eq!(design.missing_netlists()[0].name, "sch");
    assert_eq!(design.missing_netlists()[0].declared_path, "ota.sp");

    // `/gds` serves the internal rendering geometry stream for `desktop.js` / `serve.js` `snapshot()`
    // (consistent with lenient mode; user-facing GDS export is gated separately by `export_gds`).
    assert!(matches!(design.request("/gds", b""), Ok(Response::Data(b)) if !b.is_empty()));
    let check_resp = json_resp(&mut design, "/check");
    assert!(check_resp.contains(r#""completed":true"#));

    let load = json_resp(&mut design, "/load");
    assert!(load.contains(r#""missing_netlists":[{"declared_path":"ota.sp","name":"sch"}]"#));
    let status = json_resp(&mut design, "/status");
    assert!(status.contains(r#""missing_netlists":[{"declared_path":"ota.sp","name":"sch"}]"#));

    // Lazy artifact materialization and verified replay both succeed under missing-netlist tolerance.
    let ev = json_resp(&mut design, "/evidence");
    assert!(ev.contains(r#""netlist_snapshots":[]"#));
    let _ = json_resp(&mut design, "/manifest");
    let _ = json_resp(&mut design, "/report");
    let _ = json_resp(&mut design, "/replay");

    // Envelope without netlist_map also works under allow_missing_netlists, and patching the missing netlist resolves it.
    let main_bytes = MOCK_LAYOUT_WITH_PDK_AND_NL.as_bytes();
    let missing_nl_eval_cfg = r#"{
  "schema": "laylark.eval_config",
  "schema_version": "0.2",
  "roots": { "app": { "path": "d0000" } },
  "entry_root": "app",
  "entry_file": "main.lyk"
}"#;
    let env_without_nl = format!(
        r#"{{
  "schema": "laylark.workspace_envelope",
  "schema_version": "0.1",
  "eval_config": {},
  "directories": {{
    "d0000": {{
      "files": {{
        "main.lyk": {{
          "text": {},
          "size": {},
          "sha256": "{}"
        }}
      }}
    }}
  }}
}}"#,
        Json::String(missing_nl_eval_cfg.into()).encode().unwrap(),
        Json::String(MOCK_LAYOUT_WITH_PDK_AND_NL.into()).encode().unwrap(),
        main_bytes.len(),
        sha256_hex(main_bytes),
    );
    let mut env_missing_opts = DesignOptions { allow_missing_netlists: true, ..Default::default() };
    env_missing_opts.mounts.insert("pdk".into(), pdk_dir.clone());
    let prep_missing = PreparedDesign::open_envelope_bytes(
        env_without_nl.as_bytes(),
        env_missing_opts,
        EnvelopeOptions::default(),
    )
    .unwrap();
    assert_eq!(prep_missing.missing_netlists().len(), 1);
    let mut env_missing_design = Design::from_prepared(&budget, prep_missing);
    assert!(matches!(env_missing_design.request("/gds", b""), Ok(Response::Data(b)) if !b.is_empty()));

    let ext_nl = dir.path().join("ota.sp");
    fs::write(&ext_nl, MOCK_OTA_NETLIST).unwrap();
    let mut env_patched_opts = DesignOptions { allow_missing_netlists: true, ..Default::default() };
    env_patched_opts.mounts.insert("pdk".into(), pdk_dir);
    env_patched_opts.netlist_map.insert("sch".into(), ext_nl);
    let prep_patched = PreparedDesign::open_envelope_bytes(
        env_without_nl.as_bytes(),
        env_patched_opts,
        EnvelopeOptions::default(),
    )
    .unwrap();
    assert!(prep_patched.missing_netlists().is_empty());
    let mut env_patched_design = Design::from_prepared(&budget, prep_patched);
    assert!(matches!(env_patched_design.request("/gds", b""), Ok(Response::Data(b)) if !b.is_empty()));
}
