#![forbid(unsafe_code)]
use laylark_evidence::{CheckEvidence, EvalConfig, Limits, SchemaError, StructureManifest};

fn examples() -> Vec<String> {
    include_str!("../../../../docs/spec/appendix-e-delivery.md")
        .replace("\r\n", "\n")
        .split("```json\n")
        .skip(1)
        .map(|part| {
            part.split_once("\n```")
                .unwrap()
                .0
                .replace("<32-hex>", &"0".repeat(32))
                // Digest of the example's canonical connectivity_rules with final LF.
                .replace("<32-hex-or-null>", "edf5d356b6759a3b1aa447bf7a94fff1")
        })
        .collect()
}
#[test]
fn all_five_appendix_examples() {
    let docs = examples();
    assert_eq!(docs.len(), 5);
    for (i, doc) in docs.iter().enumerate() {
        macro_rules! check {
            ($t:ty) => {{
                let parsed = <$t>::decode(doc.as_bytes(), Limits::default())
                    .unwrap_or_else(|e| panic!("example {i}: {e}"));
                assert_eq!(<$t>::decode(&parsed.encode(), Limits::default()).unwrap(), parsed);
            }};
        }
        match i {
            0 | 1 => check!(StructureManifest),
            2 => check!(CheckEvidence),
            _ => check!(EvalConfig),
        }
    }
}
#[test]
fn duplicate_keys_report_escaped_pointer() {
    let json = br#"{"x/y":[{"~key":1,"\u007ekey":2}]}"#;
    let expected = SchemaError::DuplicateKey("/x~1y/0/~0key".into());
    assert_eq!(EvalConfig::decode(json, Limits::default()).unwrap_err(), expected);
    assert_eq!(CheckEvidence::decode(json, Limits::default()).unwrap_err(), expected);
}
#[test]
fn nullable_allowlist() {
    let ok = |s: &str| EvalConfig::decode(s.as_bytes(), Limits::default()).is_ok();
    let docs = examples();
    let regular = docs[3]
        .replace(r#""entry_name": "main""#, r#""entry_name":null,"single_cell":null"#)
        .replace(
            r#""label": "std-cmos-iface@1.0""#,
            r#""label":null,"mounts":null,"gds_names":null"#,
        )
        .replace(r#""caller_root":"#, r#""caller_file":null,"caller_root":"#)
        .replace(r#""format": "spice""#, r#""format":null,"section":null,"md5":null"#)
        .replace(r#"["./bench_netlists"]"#, "null");
    assert!(ok(&regular));
    for bad in [r#""version":"1""#, r#""md5":null"#, r#""other":1"#, r#""gds_names":{}"#] {
        assert!(!ok(&regular.replace(r#""gds_names":null"#, bad)));
    }
    let cell =
        docs[4].replace(r#""format": "spice""#, r#""format":null,"section":null,"md5":null"#);
    assert!(ok(&cell));
    for bad in [r#""roots":null"#, r#""extra":1"#] {
        assert!(!ok(
            &cell.replace(r#""path": "ota_tb.sp""#, &format!(r#""path":"ota_tb.sp",{bad}"#))
        ));
    }
    assert!(!ok(&cell.replace(r#""cell": "OTA""#, r#""cell":"OTA","name":null"#)));
    for key in ["load_overrides", "netlist_map"] {
        let s = format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"w":{{"path":"."}}}},"entry_root":"w","entry_file":"a.lyk","{key}":null}}"#
        );
        assert!(!ok(&s));
    }
}

#[test]
fn preflight_defers_only_the_external_table() {
    use laylark_evidence::PendingConfig;
    let docs = examples();
    let regular = docs[3].replace(r#""format": "spice""#, r#""format": "unknown""#);
    let pending = PendingConfig::decode(regular.as_bytes(), Limits::default()).unwrap();
    assert!(!pending.assembly().fields().contains_key("netlist_map"));
    assert!(pending.finish().is_err());
    let dup = regular.replace(r#""format": "unknown""#, r#""format":"unknown","format":null"#);
    assert!(matches!(
        PendingConfig::decode(dup.as_bytes(), Limits::default()),
        Err(SchemaError::DuplicateKey(_))
    ));
}

#[test]
fn normalized_overrides_and_rule_order() {
    let row = |from: &str| {
        format!(
            r#"{{"caller_root":"w","from_path":"{from}","from_symbol":"C","to_root":"w","to_path":"a.lyk","to_symbol":"D"}}"#
        )
    };
    let pair = |a: &str, b: &str| {
        format!(
            r#"{{"schema":"laylark.eval_config","schema_version":"0.2","roots":{{"w":{{"path":"."}}}},"entry_root":"w","entry_file":"a.lyk","load_overrides":[{},{}]}}"#,
            row(a),
            row(b)
        )
    };
    let ok = |s: &str| EvalConfig::decode(s.as_bytes(), Limits::default()).is_ok();
    assert!(ok(&pair("./@lib/a.lyk", "@lib/a.lyk")));
    assert!(!ok(&pair("./dir/./a.lyk", "dir/a.lyk")));
    assert!(!ok(&pair("@lib/a.lyk", "@lib/./a.lyk")));
    let doc = &examples()[3];
    for (a, b) in [("ota_fix.lyk", "_private/a.lyk"), ("ALIB_{name}", "{bad}"), ("UNIT_BIAS", "*")]
    {
        assert!(!ok(&doc.replace(a, b)));
    }
}

#[test]
fn snapshot_binding_and_required_fields() {
    use laylark_evidence::Value;
    let docs = examples();
    let doc = &docs[2];
    let limits = Limits::default();
    let evidence = CheckEvidence::decode(doc.as_bytes(), limits).unwrap();
    let snapshots = evidence.netlist_snapshots(limits).unwrap();
    assert_eq!(snapshots[0].participating_dialects, ["cdl"]);
    assert_eq!(evidence.netlist_rounding(limits).unwrap(), None);
    let mut fields = evidence.into_fields();
    fields.insert("netlist_snapshots".into(), Value::Array(vec![snapshots[0].to_value().unwrap()]));
    CheckEvidence::from_fields(fields.clone(), limits).unwrap();
    for key in ["netlist_snapshots", "lenient_netlist_rounding"] {
        let mut changed = fields.clone();
        changed.remove(key);
        assert!(CheckEvidence::from_fields(changed, limits).is_err());
    }
    for (a, b) in [
        (r#""root_file_root_index": 0"#, r#""root_file_root_index": 1"#),
        ("nmos_mock", "different"),
        ("resolved_rel_path", "bad"),
        ("gen:0", "gen:missing"),
    ] {
        let changed = doc.replacen(a, b, 1);
        assert_ne!(&changed, doc);
        assert!(CheckEvidence::decode(changed.as_bytes(), limits).is_err());
    }
}

#[test]
fn report_overrides_are_logical_and_sorted() {
    use laylark_evidence::EvalReport;
    let doc = include_str!("oracle.jsonl").lines().nth(2).unwrap();
    let report = |extra: &str| {
        EvalReport::decode(format!("{{{extra},{}", &doc[1..]).as_bytes(), Limits::default())
    };
    let row = r#"{"caller_root":"workspace","caller_file":null,"from_path":"./tech.lyk","from_symbol":"Tech","to_root":"workspace","to_path":"impl.lyk","to_symbol":"Impl"}"#;
    let entries = format!(
        r#""load_overrides":[{row}],"netlist_map":{{"sch":{{"path":"top.sp","roots":["external"]}}}}"#
    );
    report(&entries).unwrap();
    for bad in [
        entries.replace("external", "/private/host"),
        entries.replace("./tech", "tech"),
        entries.replace(row, &format!("{row},{row}")),
        r#""netlist_map":{}"#.into(),
    ] {
        assert!(report(&bad).is_err());
    }
}

#[test]
fn bound_netlist_requires_matching_inputs_snapshot_and_digest() {
    let docs = examples();
    let source = &docs[2];
    let decode = |s: &str| CheckEvidence::decode(s.as_bytes(), Limits::default());
    let mut fields = decode(source).unwrap().into_fields();
    let laylark_evidence::Value::Object(inputs) = fields.get_mut("source_inputs").unwrap() else {
        panic!()
    };
    inputs.insert("netlists".into(), laylark_evidence::Value::Array(vec![]));
    fields.insert("netlist_snapshots".into(), laylark_evidence::Value::Array(vec![]));
    assert!(CheckEvidence::from_fields(fields, Limits::default()).is_err());
    for (from, to) in [
        (r#""netlist_name": "main""#, r#""netlist_name": "missing""#),
        (r#""h_nl_md5": "60b14fe480cdaeb99e34e66a9f09e0c6","#, ""),
        ("60b14fe480cdaeb99e34e66a9f09e0c6", "00000000000000000000000000000000"),
        (r#"["cdl"]"#, r#"["spectre"]"#),
        (r#""logical_name": "main""#, r#""logical_name":"main","root_file_root_index":1"#),
        (r#""logical_name": "main""#, r#""logical_name":"main","section":"bad""#),
        (
            r#""logical_name": "main""#,
            r#""logical_name":"main","h_nl_md5":"00000000000000000000000000000000""#,
        ),
        (r#""root_file": "netlist/top.sp""#, r#""root_file":"absent.sp""#),
        (r#""resolved_rel_path": "netlist/sub.sp""#, r#""resolved_rel_path":"absent.sp""#),
        (r#""from_file": "netlist/top.sp""#, r#""from_file":"absent.sp""#),
        (r#""rel_path": "netlist/sub.sp""#, r#""rel_path":"netlist/top.sp""#),
        ("b02f5256a5566ddbedf17e608dbe617b", "00000000000000000000000000000000"),
        ("nmos_mock", "altered"),
    ] {
        let bad = source.replacen(from, to, 1);
        assert_ne!(&bad, source, "missing mutation {from}");
        assert!(decode(&bad).is_err(), "accepted {to}");
    }
    let omitted = source.replace(r#""dialect": "cdl""#, r#""dialect": null"#);
    for participants in ["[]", r#"["cdl","cdl"]"#, r#"["other"]"#] {
        assert!(decode(&omitted.replace(r#"["cdl"]"#, participants)).is_err());
    }
}

#[test]
fn resolved_waivers_require_a_known_root_and_canonical_module() {
    let source = &examples()[2];
    let target =
        r#"{"root": "analog_lib", "file": "mos.lyk", "cell": "NMOS", "assert_name": "min_w"}"#;
    for field in ["analog_lib", "NMOS", "min_w", "mos.lyk"] {
        let invalid = match field {
            "mos.lyk" => {
                vec!["a", "/a.lyk", "../a.lyk", "a/.git/b.lyk", "a//b.lyk", r"a\\b.lyk", "./a.lyk"]
            }
            "analog_lib" => vec!["other"],
            _ => vec![""],
        };
        for bad in invalid {
            let changed = source.replace(target, &target.replace(field, bad));
            assert_ne!(&changed, source);
            assert!(
                CheckEvidence::decode(changed.as_bytes(), Limits::default()).is_err(),
                "{field} -> {bad}"
            );
        }
    }
}

#[test]
fn local_override_normalization_is_bounded_and_unique() {
    let source = &examples()[3];
    let valid = source.replace("@analog/ota.lyk", "dir/../a.lyk");
    let ok = |s: &str| EvalConfig::decode(s.as_bytes(), Limits::default()).is_ok();
    assert!(ok(&valid));
    for (field, bad) in [
        ("dir/../a.lyk", "dir/../../a.lyk"),
        ("dir/../a.lyk", ".git/../a.lyk"),
        ("dir/../a.lyk", "@slot/dir/../a.lyk"),
        ("ota_fix.lyk", "dir/../a.lyk"),
        (r#""caller_root":"#, r#""caller_file":"dir/../a.lyk","caller_root":"#),
    ] {
        assert!(!ok(&valid.replace(field, bad)));
    }
    let duplicate=valid.replace(r#""load_overrides": ["#,r#""load_overrides": [{"caller_root":"top_design","from_path":"./a.lyk","from_symbol":"OTA","to_root":"patched_lib","to_path":"ota_fix.lyk","to_symbol":"OTA"},"#);
    assert!(!ok(&duplicate));
}

#[test]
fn assembly_identifiers_follow_lexer_tables_and_keywords() {
    let docs = examples();
    for (example, field, value, pointer) in [
        (3, "entry_name", "main", "/entry_name"),
        (3, "from_symbol", "OTA", "/load_overrides/0/from_symbol"),
        (3, "to_symbol", "OTA", "/load_overrides/0/to_symbol"),
        (4, "cell", "OTA", "/single_cell/cell"),
        (4, "class", "Mock28", "/single_cell/tech/class"),
    ] {
        let decode = |name: &str| {
            let doc = docs[example]
                .replace(&format!(r#""{field}": "{value}""#), &format!(r#""{field}": "{name}""#));
            EvalConfig::decode(doc.as_bytes(), Limits::default())
        };
        for name in ["器件２", "Ω_٣", "𐐀9", "cell", "entry", "package", "use", "load2"] {
            decode(name).unwrap();
        }
        for name in [
            "A²",
            "load",
            "while",
            "9A",
            "２A",
            "assert",
            "None",
            "True",
            "False",
            "ｌoad",
            "ｌｏａｄ",
            "ℓℴªⅆ",
        ] {
            assert_eq!(decode(name).unwrap_err().json_pointer(), pointer);
        }
    }
}

#[test]
fn preflight_pointers_cover_semantics_schema_and_deferred_entries() {
    use laylark_evidence::PendingConfig;
    let docs = examples();
    let invalid = |s: &str| PendingConfig::decode(s.as_bytes(), Limits::default()).unwrap_err();
    let gds = docs[3].replace("ALIB_BIAS_CORE", "bad{template}");
    let duplicate = invalid(&gds.replace("UNIT_BIAS", "*"));
    assert_eq!(duplicate.json_pointer(), "/roots/analog_lib/gds_names/1/pattern");
    assert!(duplicate.to_string().contains("E4-10"));
    let template = invalid(&gds);
    assert_eq!(template.json_pointer(), "/roots/analog_lib/gds_names/0/template");
    assert!(template.to_string().contains("E11-5"));
    for (from, to, path) in [
        (r#""path": "./top""#, r#""path": 10"#, "/roots/top_design/path"),
        (r#""path": "./top""#, r#""path": ?"#, "/roots/top_design/path"),
        (r#""path": "./top""#, r#""path":".","~/":true"#, "/roots/top_design/~0~1"),
        ("ota_fix.lyk", "../x.lyk", "/load_overrides/0/to_path"),
        (r#""to_path": "ota_fix.lyk","#, "", "/load_overrides/0/to_path"),
        (r#""pdk": "pdk_28nm""#, r#""pdk": "missing""#, "/roots/top_design/mounts/pdk"),
    ] {
        assert_eq!(invalid(&docs[3].replace(from, to)).json_pointer(), path);
    }
    for (from, to, suffix) in [
        (r#"["./bench_netlists"]"#, r#"["ok",false]"#, "roots/1"),
        ("ota_28nm.sp", "../x", "path"),
        ("spice", "bad", "format"),
        (r#""format": "spice""#, r#""md5":"bad""#, "md5"),
    ] {
        let doc = docs[3].replace(r#""sch":"#, r#""sch~/":"#).replace(from, to);
        let pending = PendingConfig::decode(doc.as_bytes(), Limits::default()).unwrap();
        assert_eq!(
            pending.finish().unwrap_err().json_pointer(),
            format!("/netlist_map/sch~0~1/{suffix}")
        );
    }
    for (from, to, path) in [
        (r#""value": 4"#, r#""value": "bad""#, "/single_cell/args/nf/value"),
        (r#""value": 4"#, r#""value": 1.5"#, "/single_cell/args/nf/value"),
        (r#""den": "200""#, r#""den": 200"#, "/single_cell/grid/den"),
        (
            r#""pos_args": []"#,
            r#""pos_args": [{"list":[{"entries":[["k"]]}]}]"#,
            "/single_cell/pos_args/0/list/0/entries/0",
        ),
    ] {
        assert_eq!(invalid(&docs[4].replace(from, to)).json_pointer(), path);
    }
    let grid = docs[4].replace(
        r#""num": "1", "den": "200", "text": "0.005""#,
        r#""num":"0","den":"1","text":"0""#,
    );
    assert_eq!(invalid(&grid).json_pointer(), "/single_cell/grid");
}

fn without_top(source: &str) -> String {
    let (prefix, rest) = source.split_once(r#""top_netlist_binding": {"#).unwrap();
    let (_, suffix) = rest.split_once("\n      }").unwrap();
    format!(r#"{prefix}"top_netlist_binding": null{suffix}"#)
}

fn without_inventory(source: &str) -> String {
    let (prefix, rest) = source.split_once(r#""netlists": ["#).unwrap();
    let (_, rest) = rest.split_once(r#""external_gds":"#).unwrap();
    let (middle, _) = rest.split_once(r#""netlist_snapshots":"#).unwrap();
    format!(r#"{prefix}"netlists": [], "external_gds":{middle}"netlist_snapshots":[]}}"#)
}

fn without_instances(source: &str) -> String {
    ["X1", "XU<0>", "XU<1>"].iter().fold(source.to_owned(), |doc, name| {
        doc.replace(&format!(r#""netlist_inst": "{name}""#), r#""netlist_inst": null"#)
    })
}

#[test]
fn relative_placement_and_array_bindings_require_netlist_context() {
    let source = &examples()[2];
    let decode = |s: &str| CheckEvidence::decode(s.as_bytes(), Limits::default());
    let unbound = without_top(source);
    let cleared = without_inventory(&unbound);
    for doc in [&unbound, &cleared] {
        assert!(decode(doc).is_err());
        // Removing the scalar placement still leaves two AREF bindings.
        let array_only = doc.replace(r#""netlist_inst": "X1""#, r#""netlist_inst": null"#);
        assert!(decode(&array_only).is_err());
        let empty = without_instances(doc);
        decode(&empty).unwrap();
        let subckt =
            empty.replacen(r#""netlist_inst": null"#, r#""netlist_subckt":"nmos_unit""#, 1);
        assert!(decode(&subckt).is_err());
    }
}

fn layout_only() -> String {
    without_inventory(&without_top(&without_instances(&examples()[2])))
}

fn layout_correspondence(seq: usize, netmap: &str, elements: &str, devmap: &str) -> String {
    let source = layout_only();
    let marker = format!(r#""place_seq": {seq}"#);
    assert!(source.contains(&marker));
    let placement = format!(
        r#"{marker},"correspondence":{{"inst":null,"netmap":{netmap},"element_netmaps":{elements},"implied_netmap":{{}},"devmap":{devmap}}}"#
    );
    source.replacen(&marker, &placement, 1)
}

#[test]
fn local_netmap_needs_no_netlist() {
    let doc = layout_correspondence(0, r#"{"p":"out"}"#, "[]", "{}");
    CheckEvidence::decode(doc.as_bytes(), Limits::default()).unwrap();
}

#[test]
fn local_array_netmaps_only_require_valid_element_indices() {
    let elements = r#"[{"index":[1,0],"netmap":{"p":"out"}}]"#;
    let doc = layout_correspondence(1, "{}", elements, "{}");
    CheckEvidence::decode(doc.as_bytes(), Limits::default()).unwrap();
    let outside = doc.replace(r#""index":[1,0]"#, r#""index":[2,0]"#);
    assert!(CheckEvidence::decode(outside.as_bytes(), Limits::default()).is_err());
}

#[test]
fn local_device_names_need_no_netlist_in_either_encoding() {
    let flat = layout_only().replacen(r#""devmap": {}"#, r#""devmap":{"local":"parent"}"#, 1);
    assert!(flat.contains(r#""local":"parent""#));
    let nested = layout_correspondence(0, "{}", "[]", r#"{"local":"parent"}"#);
    for doc in [flat, nested] {
        CheckEvidence::decode(doc.as_bytes(), Limits::default()).unwrap();
    }
}

#[test]
fn correspondence_validates_explicit_references_including_nested_variants() {
    let source = without_instances(&without_top(&examples()[2]));
    let decode = |s: &str| CheckEvidence::decode(s.as_bytes(), Limits::default());
    let insert = |inst: &str, devmap: &str| {
        let extra = format!(
            r#""correspondence":{{"inst":{inst},"netmap":{{}},"element_netmaps":[],"implied_netmap":{{}},"devmap":{devmap}}},"place_seq": 0"#
        );
        source.replacen(r#""place_seq": 0"#, &extra, 1)
    };
    let valid = r#"{"netlist":"main","hnl":"60b14fe480cdaeb99e34e66a9f09e0c6","kind":"subckt","path":"X1","subckt":"nmos_unit","dialect":"cdl","root_subckt":"amp_top","steps":[["X1",null]]}"#;
    let missing = valid.replace("main", "missing");
    let variant =
        |reference: &str| format!(r#"{{"by_dialect":{{"cdl":{reference}}},{}"#, &valid[1..]);
    decode(&insert(valid, "{}")).unwrap();
    decode(&insert(&variant(valid), "{}")).unwrap();
    decode(&insert("null", "{}")).unwrap();
    for inst in
        [missing.clone(), variant(&missing), valid.replace("60b14f", "000000"), r#""X1""#.into()]
    {
        assert!(decode(&insert(&inst, "{}")).is_err(), "{inst}");
    }
    let devmap = format!(r#"{{"D":{missing}}}"#);
    assert!(decode(&insert(valid, &devmap)).is_err());
    assert!(decode(&insert("null", &devmap)).is_err());
    let device = r#"{"netlist":"main","hnl":"60b14fe480cdaeb99e34e66a9f09e0c6","kind":"device","path":"X1/M0","subckt":"nmos_unit","dialect":"cdl","root_subckt":"amp_top","steps":[["X1",null],["M0",null]]}"#;
    let mixed = format!(r#"{{"local":"parent","D":{device}}}"#);
    let explicit = insert("null", &mixed);
    decode(&explicit).unwrap();
    assert!(decode(&without_inventory(&explicit)).is_err());
    assert!(decode(&insert("null", &mixed.replace("60b14f", "000000"))).is_err());
    assert!(decode(&without_inventory(&insert(valid, "{}"))).is_err());
}

#[test]
fn implicit_device_bindings_check_all_reaching_roots_and_disconnected_generations() {
    let source = without_instances(&examples()[2]);
    let decode = |s: &str| CheckEvidence::decode(s.as_bytes(), Limits::default());
    // Add a relative device target to gen:12 only.
    let (before, child) = source.split_once(r#""gen_id": "gen:12""#).unwrap();
    let device = r#""devices":[{"name":"D","cls":"fet","terminals":null,"body":null,"loc":null,"netlist_dev":["M0"],"params":null,"region":null}]"#;
    let child = child.replacen(r#""devices": []"#, device, 1);
    let bound = format!(r#"{before}"gen_id": "gen:12"{child}"#);
    decode(&bound).unwrap();
    let unbound = without_top(&bound);
    assert!(decode(&unbound).is_err());
    // gen:12 is shared by gen:0 and gen:15. Only the second output root is unbound.
    let extra = r#""logical_roots": [{"logical_root_id":"root:1","gen_id":"gen:15","final_strname":{"utf8":"UNIT_CAP"},"top_netlist_binding":null},"#;
    let shared = bound.replace(r#""logical_roots": ["#, extra);
    decode(&shared).unwrap();
    let (before, parent) = shared.split_once(r#""gen_id": "gen:15""#).unwrap();
    let edge = r#""placements":[{"place_seq":0,"loc":null,"target_gen_id":"gen:12","kind":"SREF","transform":{"x":{"num":"0","den":"1","text":"0"},"y":{"num":"0","den":"1","text":"0"},"orient":"R0","opaque":false}}]"#;
    let parent = parent.replacen(r#""placements": []"#, edge, 1);
    let linked = format!(r#"{before}"gen_id": "gen:15"{parent}"#);
    decode(&linked.replace(device, r#""devices": []"#)).unwrap();
    assert!(decode(&linked).is_err());
    let trial = unbound.replace(r#""target_gen_id": "gen:12""#, r#""target_gen_id": "gen:15""#);
    decode(&trial).unwrap();
    assert!(decode(&without_inventory(&trial)).is_err());
}

#[test]
fn nested_any_of_reports_the_deepest_failed_branch() {
    let doc = &examples()[4];
    let one = r#"{"num":"1","den":"1","text":"1"}"#;
    let config = |units: &str| {
        let input = doc.replace(r#""pos_args": []"#, &format!(r#""pos_args":[],"units":{units}"#));
        assert_ne!(&input, doc);
        EvalConfig::decode(input.as_bytes(), Limits::default())
    };
    config(&format!("[{one},{one}]")).unwrap();
    config(r#"{"bytes_hex":"00"}"#).unwrap();
    for den in ["false", r#""0""#, r#""bad""#] {
        let units = format!(r#"[{one},{{"num":"1","den":{den},"text":"1"}}]"#);
        let err = config(&units).unwrap_err();
        assert_eq!(err.json_pointer(), "/single_cell/units/1/den");
        assert!(!err.to_string().contains("byte string"));
    }
}
