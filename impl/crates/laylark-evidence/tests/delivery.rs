use laylark_evidence::{
    CheckEvidence, CheckReport, EvalConfig, EvalReport, Limits, Md5State, SchemaError,
    StructureManifest, Value,
};
use laylark_num::Num;
use laylark_testkit::record_equal;

const ORACLE: &str = include_str!("oracle.jsonl");

fn sample(index: usize) -> &'static str {
    ORACLE.lines().nth(index).unwrap()
}

#[test]
fn frozen_python_documents() -> Result<(), Box<dyn std::error::Error>> {
    assert!(!laylark_evidence::DEFINITIONS.contains('\r'));
    assert!(!ORACLE.contains(r#""lang_version":"0.1""#));
    assert!(!ORACLE.contains(r#""supported_lang_versions":["0.1"]"#));
    for schema in [
        StructureManifest::SCHEMA,
        CheckEvidence::SCHEMA,
        EvalReport::SCHEMA,
        CheckReport::SCHEMA,
        EvalConfig::SCHEMA,
    ] {
        assert!(!schema.json_schema().contains('\r'));
    }
    let mut output = Vec::new();
    for (index, input) in ORACLE.split_inclusive('\n').enumerate() {
        macro_rules! check {
            ($ty:ty) => {{
                let doc = <$ty>::decode(input.as_bytes(), Limits::default())
                    .unwrap_or_else(|e| panic!("document {index}: {e}"));
                let mut digest = Md5State::new()?;
                digest.update(input.as_bytes())?;
                assert_eq!(doc.md5()?, digest.finish()?);
                let rebuilt = <$ty>::from_fields(doc.into_fields(), Limits::default())?;
                assert_eq!(rebuilt.encode(), input.as_bytes());
                output.extend(rebuilt.encode());
            }};
        }
        match index {
            0 | 9 => check!(StructureManifest),
            1 | 10 | 13 | 15 | 17 | 21 => check!(CheckEvidence),
            2 | 6 | 11 | 22 => check!(EvalReport),
            _ => check!(CheckReport),
        }
    }
    assert_eq!(output, ORACLE.as_bytes());
    record_equal!("appendix-e/oracle.jsonl", &output)?;
    Ok(())
}

#[test]
fn regular_config() -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::default();
    let config=br#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_file":"top.lyk","check_level":"auto","mode":"conservative","roots":{"w":{"path":"."}},"entry_root":"w","gds_search_paths":["\uD83D\uDD0E","\t\n\u0001"]}"#;
    let doc = EvalConfig::decode(config, limits)?;
    let encoded = doc.encode();
    assert!(std::str::from_utf8(&encoded)?.contains("🔎"));
    assert_eq!(EvalConfig::decode(&encoded, limits)?, doc);
    record_equal!("appendix-e/config.json", &encoded)?;
    let config = std::str::from_utf8(config)?;
    for replacement in
        ["true", "false", "-1", "1.0", "2e3", "null", "\"full \"", r#""auto","check_level":0"#]
    {
        assert!(
            EvalConfig::decode(config.replace("\"auto\"", replacement).as_bytes(), limits).is_err()
        );
    }
    for bad in [r#""\uD800""#, r#""\uDC00""#, r#""\q""#, "-0", "001"] {
        assert!(EvalConfig::decode(config.replace("\"top.lyk\"", bad).as_bytes(), limits).is_err());
    }
    assert!(matches!(
        EvalConfig::decode(config.as_bytes(), Limits { max_nodes: 3, ..limits }),
        Err(SchemaError::Limit)
    ));
    Ok(())
}

#[test]
fn single_cell_units_and_structural_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::default();
    let dbu = Value::from(&Num::ratio(1, 1000)?);
    let grid = Value::from(&Num::ratio(1, 200)?);
    let args = Value::Array(vec![
        Value::logical_bytes(b"a\0\0"),
        Value::logical_bytes(&[255]),
        Value::logical_bytes("测试".as_bytes()),
        Value::from(&Num::ratio(1, 3)?),
    ]);
    let cell = Value::Object(
        [
            ("cell".into(), Value::from("INV")),
            ("pos_args".into(), args),
            ("root".into(), Value::from("w")),
            ("file".into(), Value::from("top.lyk")),
            (
                "tech".into(),
                Value::Object(
                    [
                        ("root".into(), Value::from("w")),
                        ("file".into(), Value::from("top.lyk")),
                        ("class".into(), Value::from("Mock")),
                    ]
                    .into(),
                ),
            ),
            ("dbu".into(), dbu),
            ("grid".into(), grid),
        ]
        .into(),
    );
    let doc = EvalConfig::from_fields(
        [
            (
                "roots".into(),
                Value::Object(
                    [("w".into(), Value::Object([("path".into(), Value::from("."))].into()))]
                        .into(),
                ),
            ),
            ("single_cell".into(), cell),
            ("check_level".into(), Value::Integer("9007199254740993".into())),
        ]
        .into(),
        limits,
    )?;
    let bytes = doc.encode();
    record_equal!("appendix-e/single-cell.json", &bytes)?;
    assert_eq!(EvalConfig::decode(&bytes, limits)?, doc);
    let mut fields = doc.into_fields();
    fields.insert("entry_name".into(), Value::from("main"));
    assert!(EvalConfig::from_fields(fields.clone(), limits).is_err());
    fields.remove("entry_name");
    let Value::Object(cell) = fields.get_mut("single_cell").unwrap() else { unreachable!() };
    cell.insert("grid".into(), Value::from(&Num::ratio(1, 300)?));
    assert!(EvalConfig::from_fields(fields, limits).is_err());
    assert!(matches!(
        EvalConfig::decode(&bytes, Limits { max_logical_bytes: 2, ..limits }),
        Err(SchemaError::Limit)
    ));
    Ok(())
}

#[test]
fn rejects_forged_reports_and_evidence() {
    for (index, from, to) in [
        (1, r#""params":{},"path":null"#, r#""params":{},"path":[0,[0,0]]"#),
        (1, r#""cls":null,"loc""#, r#""cls":"count","loc""#),
        (
            3,
            r#""params":{},"path":[]"#,
            r#""params":{"pins":{"selection":{"kind":"pin","op":"self_pins","args":[]}}},"path":[]"#,
        ),
        (9, r#""subckt":"top""#, r#""subckt":"other""#),
        (9, r#""cols":2"#, r#""cols":0"#),
        (7, r#""expected_instances":"unknown""#, r#""expected_instances":18446744073709551616"#),
        (19, r#""extent_unknown":true"#, r#""extent_unknown":1"#),
        (18, r#""segments":[]"#, r#""segments":[[]]"#),
        (3, r#""op":"own""#, r#""op":"region""#),
        (13, r#""layer":[1,0],"loc""#, r#""layer":[-1,0],"loc""#),
        (1, r#""params":{}"#, r#""params":{"expect":1}"#),
        (1, r#""path":null"#, r#""path":[99,null]"#),
        (1, r#""target":"k""#, r#""target":null"#),
        (
            1,
            r#""region":null,"resolved_target":null,"target":"k""#,
            r#""region":[],"resolved_target":null,"target":"k""#,
        ),
        (1, r#""name":null"#, r#""name":"k""#),
        (1, r#""name":"k""#, r#""name":"a/b""#),
        (1, r#""direction":null"#, r#""direction":"bad""#),
        (
            1,
            r#""special_layer_shapes":[]"#,
            r#""special_layer_shapes":[{"layer":-2,"datatype":0,"role":"special","shapes":[]},{"layer":-2,"datatype":0,"role":"special","shapes":[]}]"#,
        ),
        (13, r#"[null,null,null,null,false]"#, r#"[null,null,null,"bad",false]"#),
        (15, r#""param_name":"ratio""#, r#""param_name":null"#),
        (15, r#""param_name":"ratio""#, r#""param_name":"ratio","device_name":"d""#),
        (15, r#""layer":[1,0],"window":null"#, r#""target":"n""#),
        (15, r#""layer":[1,0],"window":null"#, r#""target":{"layer":[1,0]}"#),
        (15, r#""target":{"selection""#, r#""layer":[1,0],"target":{"selection""#),
        (17, r#""kind":"path""#, r#""kind":"undef""#),
        (0, r#""master_count":3"#, r#""master_count":4"#),
        (1, r#""check_flatten":false"#, r#""check_flatten":0"#),
        (1, r#""declared_bbox":null,"#, ""),
        (1, r#""cell_source":"#, r#""unexpected":"#),
        (1, r#""place_seq":0"#, r#""place_seq":false"#),
        (1, r#""gen_id":"gen:1""#, r#""gen_id":"gen:0""#),
        (1, r#""num":"1""#, r#""num":"01""#),
        (1, r#""utf8":"top""#, r#""utf8":"\u0000""#),
        (1, r#""utf8":"top""#, r#""bytes_hex":"FF""#),
        (1, r#""schema_version":"0.2""#, r#""schema_version":"1.0""#),
        (2, r#""completed":true"#, r#""completed":false"#),
        (2, r#""previous_bbox":"#, r#""bbox":"#),
        (3, r#""check_level":"auto""#, r#""check_level":true"#),
        (3, r#""thresholds":"#, r#""limits":"#),
        (5, r#""skipped_subcell_assertions":0"#, r#""skipped_subcell_assertions":1"#),
        (6, r#""not_generated""#, r#""00000000000000000000000000000000""#),
        (10, r#""cols":2"#, r#""cols":true"#),
        (14, r#""satisfied":0"#, r#""satisfied":1"#),
    ] {
        let changed = sample(index).replacen(from, to, 1);
        assert_ne!(sample(index), changed, "missing mutation {index}: {from}");
        let limits = Limits::default();
        let bytes = changed.as_bytes();
        let rejected = match index {
            0 | 9 => StructureManifest::decode(bytes, limits).is_err(),
            1 | 10 | 13 | 15 | 17 => CheckEvidence::decode(bytes, limits).is_err(),
            2 | 6 => EvalReport::decode(bytes, limits).is_err(),
            _ => CheckReport::decode(bytes, limits).is_err(),
        };
        assert!(rejected, "accepted {index}: {from}");
    }
    let target =
        r#""target":{"selection":{"args":[{"layer":[1,0]},null],"kind":"geometry","op":"self"}}"#;
    let (before, after) = sample(15).rsplit_once(target).unwrap();
    let symmetric = format!(r#"{before}"target":"x"{after}"#);
    assert!(CheckEvidence::decode(symmetric.as_bytes(), Limits::default()).is_err());
    let doc = CheckEvidence::decode(sample(1).as_bytes(), Limits::default()).unwrap();
    assert!(doc.verify_gds(laylark_evidence::Md5Digest::from_bytes([0; 16])).is_err());
    let mut fields = doc.into_fields();
    fields.insert("extra".into(), Value::Null);
    assert!(CheckEvidence::from_fields(fields, Limits::default()).is_err());
}

#[test]
fn expression_references_require_a_completed_local_node() -> Result<(), Box<dyn std::error::Error>>
{
    let doc = CheckEvidence::decode(sample(1).as_bytes(), Limits::default())?;
    let old = doc.fields()["connectivity_md5"].as_str().unwrap();
    let old_table = sample(1)
        .split_once("\"connectivity_rules\":")
        .unwrap()
        .1
        .split_once(",\"connectivity_source\"")
        .unwrap()
        .0;
    let verify = |table: &str, valid: bool| -> Result<(), Box<dyn std::error::Error>> {
        let mut state = Md5State::new()?;
        state.update(table.as_bytes())?;
        state.update(b"\n")?;
        let mut hash = String::new();
        state.finish()?.write_hex(&mut hash)?;
        let changed = sample(1).replace(old_table, table).replace(old, &hash);
        assert_eq!(CheckEvidence::decode(changed.as_bytes(), Limits::default()).is_ok(), valid);
        Ok(())
    };
    for (from, to, ok) in [
        ("[[1,0],[2,0]]", "[]", false),
        ("[[1,0],[2,0]]", "[[1,0],[2,0],[2,0]]", false),
        (r#""joins":[[1,0]]"#, r#""joins":[[3,0]]"#, false),
        (r#""to":[2,0]"#, r#""to":[5,0]"#, false),
        ("[[[4,0],[[1,0]]]]", "[[[-1,0],[[1,0]]]]", true),
        ("[[[4,0],[[1,0]]]]", "[[[-1,0],[[5,0]]]]", false),
    ] {
        let table = old_table.replace(from, to);
        assert_ne!(table, old_table);
        verify(&table, ok)?;
    }
    for (conductors, valid) in [
        (r#"[{"args":[{"args":[],"op":"chip"},{"expr_ref":0}],"op":"not"}]"#, true),
        (r#"[{"args":[],"op":"chip"},{"expr_ref":0}]"#, false),
        (r#"[{"args":[{"expr_ref":0},[1,0]],"op":"and"}]"#, false),
        (r#"[{"args":[{"args":[],"op":"chip"},{"expr_ref":true}],"op":"or"}]"#, false),
    ] {
        let table = format!(
            r#"{{"conductors":{conductors},"connect":[],"derive":[],"pin_map":[],"stop":[]}}"#
        );
        verify(&table, valid)?;
    }
    Ok(())
}

#[test]
fn opaque_maps_and_structural_slots() {
    let limits = Limits::default();
    let config=br#"{"schema":"laylark.eval_config","schema_version":"0.2","entry_file":"a.lyk","entry_root":"w","roots":{"w":{"path":"."}},"extensions":{"tool":{"num":"n","nested":{"bytes_hex":"value"}}}}"#;
    let doc = EvalConfig::decode(config, limits).unwrap();
    assert_eq!(EvalConfig::decode(&doc.encode(), limits).unwrap(), doc);
    let table = sample(3).replace(r#""thresholds":{"#, r#""thresholds":{"den":"label","#);
    CheckReport::decode(table.as_bytes(), limits).unwrap();
    let changed =
        sample(10).replace("4c93dc3e088a34b75e01c4b7ceec5db7", "4C93DC3E088A34B75E01C4B7CEEC5DB7");
    assert_ne!(changed, sample(10));
    assert!(CheckEvidence::decode(changed.as_bytes(), limits).is_err());
    for (terminals, valid) in [
        (r#"{"num":"g","den":"s","b":"vss"}"#, true),
        (r#"{"b":"other"}"#, false),
        (r#"{"b":""}"#, false),
        ("true", false),
    ] {
        let doc=sample(1).replace(r#""devices":[]"#,&format!(r#""devices":[{{"name":"M","cls":"fet","terminals":{terminals},"body":"vss","loc":null,"netlist_dev":[],"params":null,"region":null}}]"#));
        assert_ne!(doc, sample(1));
        assert_eq!(CheckEvidence::decode(doc.as_bytes(), limits).is_ok(), valid);
    }
    for (v, valid) in [
        (r#"{"layer":[0,-65536]}"#, true),
        (r#"{"layer":[-1,-1]}"#, false),
        (r#"{"layer":[65536,0]}"#, false),
        (r#"{"region":[{}]}"#, false),
        (r#"{"num":"x"}"#, false),
        (r#"{"list":[{"bytes_hex":"x"}]}"#, false),
    ] {
        let doc = sample(15)
            .replace(r#""actual":{"den":"3","num":"1","text":"1/3"}"#, &format!(r#""actual":{v}"#));
        assert_ne!(doc, sample(15));
        assert_eq!(CheckEvidence::decode(doc.as_bytes(), limits).is_ok(), valid);
    }
}

#[test]
fn skipped_layer_accounting() {
    for (ld, n, count, ok) in
        [(-1, 1, 2, true), (1, 1, 2, false), (-1, 2, 2, false), (-1, 1, 1, false)]
    {
        let row = format!(
            r#"{{"layer_ld":[{ld},0],"structure_count":{n},"shape_count":{count},"structures":[{{"gen_id":"g","strname":{{"utf8":"top"}},"shape_count":2}}]}}"#
        );
        let report = |rows: &str| {
            sample(2).replace(
                r#""skipped_non_output_layers":[]"#,
                &format!(r#""skipped_non_output_layers":[{rows}]"#),
            )
        };
        assert_eq!(EvalReport::decode(report(&row).as_bytes(), Limits::default()).is_ok(), ok);
        assert!(
            EvalReport::decode(report(&format!("{row},{row}")).as_bytes(), Limits::default())
                .is_err()
        );
    }
}

#[test]
fn deep_manifest_arguments() {
    let x = format!("{}1{}", r#"{"list":["#.repeat(301), "]}".repeat(301));
    let input = sample(0).replace(r#""args":{}"#, &format!(r#""args":{{"x":{x}}}"#));
    assert_ne!(input, sample(0));
    let manifest = StructureManifest::decode(input.as_bytes(), Limits::default()).unwrap();
    assert_eq!(manifest.encode(), format!("{input}\n").as_bytes());
    record_equal!("appendix-e/deep-manifest.json", &manifest.encode()).unwrap();
    depth_boundaries();
}

#[test]
fn failed_evaluation_requires_lexical_root() {
    let failure = sample(6).replace(r#","root":"workspace""#, "");
    assert_ne!(failure, sample(6));
    assert!(EvalReport::decode(failure.as_bytes(), Limits::default()).is_err());
}

#[test]
fn waiver_paths_only_resolve_direct_placements() {
    let check = |s: &str| CheckEvidence::decode(s.as_bytes(), Limits::default());
    let path = sample(1)
        .replace(r#""path":null,"reason":"review""#, r#""path":[0,null],"reason":"review""#);
    assert_ne!(path, sample(1));
    check(&path).unwrap();
    assert!(check(&path.replace(r#""flatten_copy":null"#, r#""flatten_copy":0"#)).is_err());
    let class = sample(1)
        .replace(r#""cls":null"#, r#""cls":"count""#)
        .replace(r#""target":"k""#, r#""target":null"#);
    assert!(check(&class).is_err());
    check(&class.replace(r#""path":null"#, r#""path":[0,null]"#)).unwrap();
}

#[test]
fn pass_through_filters() {
    let report = sample(20);
    let check = |input: &str| CheckReport::decode(input.as_bytes(), Limits::default());
    check(report).unwrap();
    assert_eq!(report.matches(r#""status":"unchecked""#).count(), 10);
    let count = r#""effective_params":{"expect":1}"#;
    let connected =
        r#""cls":"connected","confirmed_violation_count":0,"effective_params":{"expect":null}"#;
    let symmetric =
        r#""cls":"symmetric","confirmed_violation_count":0,"effective_params":{"expect":null}"#;
    for (before, after) in [
        (count, r#""effective_params":{"expect":1,"d":{"den":"1","num":"1","text":"1"}}"#),
        (
            r#""ring":{"layer":[1,0]}"#,
            r#""ring":{"selection":{"args":[null],"kind":"net","op":"self_nets"}}"#,
        ),
        (r#""d":{"den":"1","num":"2","text":"2"}"#, r#""d":{"den":"1","num":"-2","text":"-2"}"#),
        (r#""d":{"den":"1","num":"2","text":"2"}"#, r#""d":{"den":"1","num":"0","text":"0"}"#),
        (r#""d":{"den":"1","num":"0","text":"0"}"#, r#""d":{"den":"1","num":"-1","text":"-1"}"#),
        (r#""effective_params":{"d":"#, r#""effective_params":{"target":"net","d":"#),
        (r#""effective_params":{"d":"#, r#""effective_params":{"window":null,"d":"#),
        (
            r#""effective_params":{"d":"#,
            r#""effective_params":{"layer":[1,0],"target":{"selection":{"kind":"geometry","op":"own","args":[{"layer":[1,0]},null]}},"d":"#,
        ),
        (
            connected,
            r#""cls":"connected","confirmed_violation_count":0,"effective_params":{"expect":null,"target":{"layer":[1,0]}}"#,
        ),
        (
            connected,
            r#""cls":"connected","confirmed_violation_count":0,"effective_params":{"expect":null,"target":"n","pins":{"selection":{"kind":"pin","op":"self_pins","args":[null,null,null,null,false]}}}"#,
        ),
        (
            symmetric,
            r#""cls":"symmetric","confirmed_violation_count":0,"effective_params":{"expect":null,"target":"net"}"#,
        ),
        (r#""name":null,"names""#, r#""name":"","names""#),
    ] {
        let bad = report.replacen(before, after, 1);
        assert_ne!(bad, report, "missing mutation {before}");
        assert!(check(&bad).is_err(), "{after}");
    }
    let full = sample(5);
    let bad = full.replacen(r#""scope":"own""#, r#""scope":"own","expect":1"#, 1);
    assert_ne!(bad, full);
    assert!(check(&bad).is_err());
    let empty_target = full.replacen(r#""target":"k""#, r#""target":"""#, 1);
    assert_ne!(empty_target, full);
    assert!(check(&empty_target).is_err());
}

#[test]
fn manifest_pin_extent() {
    let check = |shape: &str| {
        let fields = format!(
            r#""merge_fields":{{"bbox":null,"declared_bbox":null,"obstructions":[],"anchors":{{}},"pins":{{"p":[{{"direction":null,"use":null,"layer":[1,0],"label_pos":null,"shape":{shape}}}]}}}},"merge_count":"#
        );
        let input = sample(0).replacen(r#""merge_count":"#, &fields, 1);
        StructureManifest::decode(input.as_bytes(), Limits::default())
    };
    assert!(check("null").is_err());
    assert!(check("[]").is_err());
    let zero = r#"{"den":"1","num":"0","text":"0"}"#;
    let one = r#"{"den":"1","num":"1","text":"1"}"#;
    let rect = |x: &str| format!(r#"{{"kind":"box","p0":[{zero},{zero}],"p1":[{x},{one}]}}"#);
    check(&rect(one)).unwrap();
    assert!(check(&rect(zero)).is_err());
}

// Every object splits its B-tree. The terminal integer is at the requested depth.
fn object_chain(n: usize, leaf: u8) -> String {
    let prefix = r#"{"a":0,"b":0,"c":0,"d":0,"e":0,"f":0,"g":0,"h":0,"i":0,"j":0,"k":0,"z":"#;
    format!("{}{leaf}{}", prefix.repeat(n), "}".repeat(n))
}

fn netlist_ref_chain(hops: usize) -> String {
    let head = r#"{"dialect":"spice","hnl":"","kind":"subckt","netlist":"s","path":null,"root_subckt":"t","steps":[["x",0]],"subckt":"t","by_dialect":{"s":"#;
    let tail = r#"{"dialect":"spice","hnl":"","kind":"subckt","netlist":"s","path":null,"root_subckt":"t","steps":[["x",0]],"subckt":"t"}"#;
    format!("{}{tail}{}", head.repeat(hops), "}}".repeat(hops))
}

fn depth_boundaries() {
    let limits = Limits::default();
    // Use the structural arguments slot at depth five.
    let manifest = |depth: usize, leaf: u8| {
        let env =
            format!(r#""args":{{"z":{}{}{}}}"#, "[".repeat(depth - 6), leaf, "]".repeat(depth - 6));
        let (index, masters) = sample(0).split_once(r#""masters":"#).unwrap();
        let replace = |s: &str| s.replacen(r#""args":{}"#, &env, 1);
        format!("{}\"masters\":{}\n", replace(index), replace(masters))
    };
    let input = manifest(640, 0);
    let doc = StructureManifest::decode(input.as_bytes(), limits).unwrap();
    let other = StructureManifest::decode(manifest(640, 1).as_bytes(), limits).unwrap();
    let copy = doc.clone();
    assert_eq!(copy, doc);
    assert_ne!(copy, other);
    assert_eq!(copy.md5().unwrap(), doc.md5().unwrap());
    assert!(format!("{copy:?}").contains("effective_gds_names"));
    let rebuilt = StructureManifest::from_fields(copy.into_fields(), limits).unwrap();
    assert_eq!(rebuilt.encode(), input.as_bytes());
    assert!(matches!(
        StructureManifest::decode(manifest(641, 0).as_bytes(), limits),
        Err(SchemaError::Limit)
    ));
    assert!(StructureManifest::decode(&input.as_bytes()[..input.len() - 2], limits).is_err());

    // Exercise schema-validated recursive $defs (netlist_ref.by_dialect) near depth 640.
    let deep_binding = format!(
        r#""top_netlist_binding":{{"devmap":{{}},"hnl":"","netlist":"s","netmap":{{}},"subckt":"t","view_ref":{}}}"#,
        netlist_ref_chain(316)
    );
    let bound = sample(0).replace(r#""top_netlist_binding":null"#, &deep_binding);
    let bound_doc = StructureManifest::decode(bound.as_bytes(), limits).unwrap();
    assert_eq!(bound_doc.clone(), bound_doc);

    let config = |depth: usize| {
        let nested = object_chain(depth - 2, 0);
        let s = format!(
            r#"{{"entry_file":"a.lyk","entry_root":"w","roots":{{"w":{{"path":"."}}}},"extensions":{{"tool":{nested}}},"schema":"laylark.eval_config","schema_version":"0.2"}}"#
        );
        EvalConfig::decode(s.as_bytes(), limits)
    };
    let ok96 = config(96).unwrap();
    assert!(matches!(config(97), Err(SchemaError::Limit)));
    let mut fields = ok96.into_fields();
    let extra = Value::Object([("nested".into(), fields.remove("extensions").unwrap())].into());
    fields.insert("extensions".into(), Value::Object([("tool".into(), extra)].into()));
    assert!(matches!(EvalConfig::from_fields(fields, limits), Err(SchemaError::Limit)));
}

#[test]
fn netlist_rounding_needs_provenance_but_no_exact_original() {
    let rounded = r#"{"num":"7","den":"5","text":"1.4"}"#;
    let report = |kind: &str, fields: &str| {
        let lenient = format!(r#""eval_mode":"lenient","lenient":{{
            "settings":{{}},"equivalence_excluded":true,
            "counts":{{"netlist_rounding":0,"placement_rounding":0,"readback_rounding":0,"gds_unmapped_drop":0,"measure_global_grid":0}},
            "events":[{{"kind":"{kind}","loc":{{"root":"workspace","file":"top.lyk","line":1,"col":1}},"rounded":{rounded}{fields}}}]
        }}"#).replace(&format!(r#""{kind}":0"#),&format!(r#""{kind}":1"#));
        let json = sample(2)
            .replace(r#""eval_mode":"conservative""#, &lenient)
            .replace(r#""lenient_rules":"not_applicable""#, r#""lenient_rules":{}"#);
        EvalReport::decode(json.as_bytes(), Limits::default())
    };
    let original = format!(r#","original":{rounded}"#);
    let fields =
        [r#","file":"n.sp""#, r#","line":2"#, r#","instance_path":"t/m1""#, r#","param":"p""#];
    let provenance = fields.concat();
    report("netlist_rounding", &provenance).unwrap();
    for field in fields {
        assert!(report("netlist_rounding", &provenance.replace(field, "")).is_err());
    }
    assert!(report("netlist_rounding", &original).is_err());
    for kind in ["placement_rounding", "readback_rounding"] {
        report(kind, &original).unwrap();
        assert!(report(kind, "").is_err());
    }
}

#[test]
fn preflight_stage_step_and_json_pointer_are_checked_together() {
    let check = |stage: &str, step: u8, pointer: &str| {
        let context = format!(
            r#""context":{{"kind":"config_precheck","placement_path":"not_applicable","stage":"{stage}","step":{step},"json_pointer":"{pointer}"}}"#
        );
        let json = sample(6).replace(
            r#""context":["module loading stack: bad.lyk","placement path: not applicable"]"#,
            &context,
        );
        assert_ne!(json, sample(6));
        EvalReport::decode(json.as_bytes(), Limits::default())
    };
    for (stage, step) in [("assembly", 1), ("netlist_map", 6)] {
        for pointer in ["", "/", "/a~0b/~1/0", "/~01"] {
            check(stage, step, pointer).unwrap();
        }
        assert!(check(stage, 7 - step, "").is_err());
        for pointer in ["root", "/a~", "/~2", "/~~0"] {
            assert!(check(stage, step, pointer).is_err());
        }
    }
}

#[test]
fn report_inputs_require_consistent_file_identities_and_technology_root() {
    let doc = sample(11);
    let decode = |s: &str| EvalReport::decode(s.as_bytes(), Limits::default());
    let duplicate = |key: &str| {
        let (_, tail) = doc.split_once(key).unwrap();
        let first = tail.split_once('}').unwrap().0;
        let md5 = first.split_once(r#""md5":""#).unwrap().1.split_once('"').unwrap().0;
        let extra = first.replace(md5, &"0".repeat(32));
        doc.replacen(key, &format!("{key}{extra}}},"), 1)
    };
    for key in [r#""sources":["#, r#""files":["#] {
        assert!(decode(&duplicate(key)).is_err());
    }
    let other = r#"{"logical_name":"pex","dialect":"spice","participating_dialects":["spice"],"files":[{"root_index":0,"rel_path":"a.spi","md5":"00000000000000000000000000000000"}]}"#;
    let separate = doc.replacen(r#""netlists":["#, &format!(r#""netlists":[{other},"#), 1);
    assert_ne!(separate, doc);
    decode(&separate).unwrap();
    assert!(
        decode(&separate.replace(r#""logical_name":"pex""#, r#""logical_name":"sch""#)).is_err()
    );
    let missing = doc.replacen(
        r#""root":"workspace","source":"entry""#,
        r#""root":"missing","source":"entry""#,
        1,
    );
    assert_ne!(missing, doc);
    assert!(decode(&missing).is_err());
}

#[test]
fn report_technology_digest_matches_a_readable_source() {
    let doc = sample(11);
    let report = EvalReport::decode(doc.as_bytes(), Limits::default()).unwrap();
    let tech = report.fields()["inputs"].get("bound_tech_impl").unwrap();
    let md5 = tech.get("file_md5").unwrap().as_str().unwrap();
    let bad = doc
        .replace(&format!(r#""file_md5":"{md5}""#), &format!(r#""file_md5":"{}""#, "0".repeat(32)));
    assert_ne!(bad, doc);
    assert!(EvalReport::decode(bad.as_bytes(), Limits::default()).is_err());
    let failed = bad.replace(&format!(r#""md5":"{md5}""#), r#""md5":"read_failed""#);
    EvalReport::decode(failed.as_bytes(), Limits::default()).unwrap();
}
