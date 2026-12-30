use super::*;

fn send_with_bin(id: u32, j: &str, bin: &[u8]) -> u32 {
    let m = u32::try_from(j.len()).unwrap();
    let n = u32::try_from(bin.len()).unwrap();
    let a = ll_alloc(m);
    assert_ne!(a, 0);
    buffers::write(a, j.as_bytes());
    let b = if n == 0 {
        0
    } else {
        let p = ll_alloc(n);
        assert_ne!(p, 0);
        buffers::write(p, bin);
        p
    };
    let ret = ll_request(id, a, m, b, n);
    assert_eq!(ll_dealloc(a, m), 0);
    if n != 0 {
        assert_eq!(ll_dealloc(b, n), 0);
    }
    ret
}

fn drain_product(id: u32, expected_kind: &str) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let j = message();
        assert_eq!(request::op(&j).unwrap(), "product", "{j:?}");
        let Json::String(kind) = request::field(&j, "kind").unwrap() else { panic!() };
        port::inspect(|_, b| out.extend_from_slice(b));
        assert_eq!(kind, expected_kind, "{j:?} body={}", String::from_utf8_lossy(&out));
        if request::field(&j, "last").unwrap() == &Json::Bool(true) {
            return out;
        }
        assert_eq!(ll_poll(id), 0);
    }
}

fn rec(kind: u8, ty: u8, data: &[u8]) -> Vec<u8> {
    let len = u16::try_from(4 + data.len()).unwrap();
    [&len.to_be_bytes()[..], &[kind, ty], data].concat()
}

fn xy_rec(pts: &[i32]) -> Vec<u8> {
    let bytes: Vec<u8> = pts.iter().flat_map(|n| n.to_be_bytes()).collect();
    rec(16, 3, &bytes)
}

fn str_rec(kind: u8, s: &[u8]) -> Vec<u8> {
    let mut d = s.to_vec();
    if d.len() % 2 == 1 {
        d.push(0);
    }
    rec(kind, 6, &d)
}

fn cell_rec(name: &[u8], body: Vec<u8>) -> Vec<u8> {
    [rec(5, 2, &[0; 24]), str_rec(6, name), body, rec(7, 0, &[])].concat()
}

fn build_gds_with_external_blob_and_text() -> Vec<u8> {
    // 1. Valid GDSII BOUNDARY exceeding PAGE_SIZE (300 KiB via PROPATTR/PROPVALUE)
    //    so `SegmentBuilder::begin_gds_element` stores it as `ElementData::External`.
    let mut big_poly = Vec::new();
    big_poly.extend(rec(8, 0, &[]));
    big_poly.extend(rec(13, 2, &2u16.to_be_bytes())); // layer 2
    big_poly.extend(rec(14, 2, &0u16.to_be_bytes())); // datatype 0
    big_poly.extend(xy_rec(&[10, 10, 60, 10, 60, 50, 10, 50, 10, 10]));
    for prop in 1..=5u8 {
        big_poly.extend(rec(43, 2, &[0, prop]));
        big_poly.extend(rec(44, 6, &vec![b'A'; 60_000]));
    }
    big_poly.extend(rec(17, 0, &[]));
    assert!(big_poly.len() > 256 * 1024, "polygon must exceed PAGE_SIZE to force external blob");

    // 2. Normal rectangle on layer (1, 0) spanning [0..80, 0..180] (covers 3 bands of 64 rows!)
    let rect_l1 = [
        rec(8, 0, &[]),
        rec(13, 2, &1u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        xy_rec(&[0, 0, 80, 0, 80, 180, 0, 180, 0, 0]),
        rec(17, 0, &[]),
    ]
    .concat();

    // 3. Styled TEXT on layer (1, 0) at (25, 30) with MAG=2.0, ANGLE=90.0, STRANS=reflect, PRES=5
    let text_top = [
        rec(12, 0, &[]),
        rec(13, 2, &1u16.to_be_bytes()),
        rec(22, 2, &0u16.to_be_bytes()),
        rec(23, 1, &5u16.to_be_bytes()),
        rec(26, 1, &0x8000u16.to_be_bytes()),
        rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]), // 2.0
        rec(28, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]), // 90.0
        xy_rec(&[25, 30]),
        rec(25, 6, b"TOP_TXT\0"),
        rec(17, 0, &[]),
    ]
    .concat();

    // 4. Child cell with a small shape on (3, 0) and a TEXT label, placed as SREF + 2x1 AREF
    let child_rect = [
        rec(8, 0, &[]),
        rec(13, 2, &3u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        xy_rec(&[0, 0, 12, 0, 12, 12, 0, 12, 0, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    let child_text = [
        rec(12, 0, &[]),
        rec(13, 2, &3u16.to_be_bytes()),
        rec(22, 2, &0u16.to_be_bytes()),
        xy_rec(&[4, 6]),
        rec(25, 6, b"SUB_LBL\0"),
        rec(17, 0, &[]),
    ]
    .concat();
    let sref_child =
        [rec(10, 0, &[]), str_rec(18, b"SUB"), xy_rec(&[90, 20]), rec(17, 0, &[])].concat();
    let aref_child = [
        rec(11, 0, &[]),
        str_rec(18, b"SUB"),
        rec(19, 2, &[0, 2, 0, 1]), // 2 cols, 1 row
        xy_rec(&[90, 90, 130, 90, 90, 110]),
        rec(17, 0, &[]),
    ]
    .concat();

    [
        rec(0, 2, &600u16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        str_rec(2, b"LIB"),
        rec(
            3,
            5,
            &[
                0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, // 0.001 user unit
                0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53, // 1e-9 m (1 nm dbu)
            ],
        ),
        cell_rec(b"SUB", [child_rect, child_text].concat()),
        cell_rec(b"TOP", [rect_l1, big_poly, text_top, sref_child, aref_child].concat()),
        rec(4, 0, &[]),
    ]
    .concat()
}

#[test]
fn rgba_streaming_external_blob_cancel_filters_and_viewport_texts() {
    let id = ll_session_new(0);
    assert_ne!(id, 0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);

    let gds = build_gds_with_external_blob_and_text();
    let rec_req = r#"{"op":"record_gds","name":"ext.gds","revision":"1"}"#;
    assert_eq!(send_with_bin(id, rec_req, &gds), 0);
    let _ = drain_product(id, "record");

    // 1. Multi-band (height = 192 -> 3 bands) render_rgba with external blob on layer (2, 0),
    //    multi-layer blend, and center-out band order [64..128, 0..64, 128..192].
    let req = r#"{
        "op":"render_rgba",
        "root":null,
        "maxDepth":null,
        "generation":"gen-1",
        "token":7,
        "attempt":1,
        "dbuPerPx":[1,1],
        "anchorDbu":[0,0],
        "anchorWorldPx":["0","0"],
        "rectRelPx":[0,0,140,192],
        "ks":1,
        "precisionPx":0,
        "engineMode":"direct",
        "stage":"center",
        "styleRevision":1,
        "background":[10,20,30],
        "passes":[
            {"layers":[[1,0]],"fill":[200,0,0],"frame":null,"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":1.0},
            {"layers":[[2,0]],"fill":[0,200,0],"frame":null,"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":0.5},
            {"layers":[[3,0]],"fill":[0,0,220],"frame":[255,255,0],"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":1.0}
        ]
    }"#;
    assert_eq!(send(id, req.as_bytes(), None), 0);
    let mut band_ys = Vec::new();
    let mut full_img = vec![0u8; 140 * 192 * 4];
    let done = loop {
        let j = message();
        let kind = request::op(&j).unwrap();
        if kind == "rgba_done" {
            break j;
        }
        assert_eq!(kind, "rgba_patch");
        let Json::Array(rect) = request::field(&j, "rect").unwrap() else { panic!() };
        let y0: usize = request::small(&rect[1]).unwrap();
        let y1: usize = request::small(&rect[3]).unwrap();
        band_ys.push((y0, y1));
        port::inspect(|_, bin| {
            assert_eq!(bin.len(), 140 * (y1 - y0) * 4);
            full_img[y0 * 140 * 4..y1 * 140 * 4].copy_from_slice(bin);
        });
        assert_eq!(ll_poll(id), 0);
    };
    // Center-out order for 3 bands: middle (64..128), then 0..64, then 128..192.
    assert_eq!(band_ys, vec![(64, 128), (0, 64), (128, 192)]);
    let Json::Object(summary) = request::field(&done, "summary").unwrap() else { panic!() };
    assert_eq!(summary.get("cancelled"), Some(&Json::Bool(false)));
    assert_eq!(summary.get("unsupported"), Some(&Json::Bool(false)));
    assert_eq!(summary.get("activeEngine"), Some(&Json::String("direct".into())));

    let px_at = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 140 + x) * 4;
        [full_img[off], full_img[off + 1], full_img[off + 2], full_img[off + 3]]
    };
    // Background untouched -> alpha 128.
    assert_eq!(px_at(135, 185), [10, 20, 30, 128]);
    // Layer (1, 0) only -> [200, 0, 0, 255].
    assert_eq!(px_at(5, 5), [200, 0, 0, 255]);
    // External blob (>128 KiB) on layer (2, 0) at 50% opacity over layer (1, 0):
    // round(0.5*0 + 0.5*200)=100, round(0.5*200 + 0.5*0)=100, 0, alpha 255.
    assert_eq!(px_at(30, 30), [100, 100, 0, 255]);
    // Child SREF interior on (3, 0) -> [0, 0, 220, 255].
    assert_eq!(px_at(95, 25), [0, 0, 220, 255]);

    // 2. Cooperative mid-frame cancel_rgba: reject wrong token with Stale, abort on matching token.
    assert_eq!(send(id, req.as_bytes(), None), 0);
    assert_eq!(request::op(&message()).unwrap(), "rgba_patch");
    assert_eq!(send(id, br#"{"op":"cancel_rgba","token":999}"#, None), Failure::Stale as u32);
    assert_eq!(send(id, br#"{"op":"cancel_rgba","token":7}"#, None), 0);
    let cancel_done = message();
    assert_eq!(request::op(&cancel_done).unwrap(), "rgba_done");
    let Json::Object(csum) = request::field(&cancel_done, "summary").unwrap() else { panic!() };
    assert_eq!(csum.get("cancelled"), Some(&Json::Bool(true)));

    // 3. Display Filter (`cells: "frame"`) + `cellFrames` hides child fill and draws frame stroke.
    let frame_req = r#"{
        "op":"render_rgba",
        "root":null,
        "maxDepth":null,
        "generation":"gen-1",
        "token":8,
        "attempt":1,
        "dbuPerPx":[1,1],
        "anchorDbu":[0,0],
        "anchorWorldPx":["0","0"],
        "rectRelPx":[0,0,140,64],
        "ks":1,
        "precisionPx":0,
        "engineMode":"direct",
        "stage":"center",
        "styleRevision":1,
        "background":[10,20,30],
        "objectFilter":{"shapes":true,"text":true,"pins":true,"cells":"frame","externalGds":"full"},
        "cellFrames":{"cellStroke":[11,222,33],"extStroke":[44,55,66],"visibleLayers":[[3,0]]},
        "passes":[
            {"layers":[[3,0]],"fill":[0,0,220],"frame":null,"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":1.0}
        ]
    }"#;
    assert_eq!(send(id, frame_req.as_bytes(), None), 0);
    let mut frame_band = Vec::new();
    loop {
        let j = message();
        if request::op(&j).unwrap() == "rgba_done" {
            break;
        }
        port::inspect(|_, bin| frame_band = bin.to_vec());
        assert_eq!(ll_poll(id), 0);
    }
    let fpx = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 140 + x) * 4;
        [frame_band[off], frame_band[off + 1], frame_band[off + 2], frame_band[off + 3]]
    };
    // Child fill interior must be untouched background, while border pixel has cellStroke.
    assert_eq!(fpx(95, 25), [10, 20, 30, 128]);
    assert_eq!(fpx(90, 20), [11, 222, 33, 255]);

    // 4. viewport_texts returns exact Desktop JSON schema (m, attrs, snake_case path steps).
    let vt_req = r#"{
        "op":"viewport_texts",
        "root":null,
        "maxDepth":null,
        "window":["-10","-10","200","200"],
        "layers":[[1,0],[3,0]],
        "limit":50
    }"#;
    assert_eq!(send(id, vt_req.as_bytes(), None), 0);
    let vt_bytes = drain_product(id, "viewport_texts");
    let vt_json = Json::parse(std::str::from_utf8(&vt_bytes).unwrap()).unwrap();
    assert_eq!(request::field(&vt_json, "truncated").unwrap(), &Json::Bool(false));
    let Json::Array(items) = request::field(&vt_json, "items").unwrap() else { panic!() };
    // TOP_TXT (1) + SUB_LBL via SREF (1) + SUB_LBL via 2x1 AREF (2) = 4 items.
    assert_eq!(items.len(), 4);
    let top_item = items
        .iter()
        .find(|it| request::field(it, "text").unwrap() == &Json::String("TOP_TXT".into()))
        .unwrap();
    let Json::Array(m) = request::field(top_item, "m").unwrap() else { panic!() };
    assert_eq!(m.len(), 6);
    let Json::Object(attrs) = request::field(top_item, "attrs").unwrap() else { panic!() };
    assert_eq!(attrs.get("reflect"), Some(&Json::Bool(true)));
    assert_eq!(attrs.get("absMag"), Some(&Json::Bool(false)));
    assert_eq!(attrs.get("presentation"), Some(&Json::Number("5".into())));

    let aref_item = items
        .iter()
        .find(|it| {
            let Json::Array(path) = request::field(it, "path").unwrap() else { return false };
            path.first().is_some_and(|st| {
                request::field(st, "kind").ok() == Some(&Json::String("AREF".into()))
                    && request::field(st, "col").ok() == Some(&Json::Number("1".into()))
            })
        })
        .expect("AREF col=1 text item");
    let Json::Array(path) = request::field(aref_item, "path").unwrap() else { panic!() };
    let step0 = &path[0];
    assert_eq!(request::field(step0, "place_seq").unwrap(), &Json::Null);
    assert_eq!(request::field(step0, "flatten_copy").unwrap(), &Json::Null);
    assert_eq!(request::field(step0, "row").unwrap(), &Json::Number("0".into()));

    // 5. Invalidate clears the lazily cached scene and returns all budget classes to 0.
    assert_eq!(send(id, br#"{"op":"invalidate"}"#, None), 0);
    assert_eq!(request::op(&message()).unwrap(), "invalidate");
    check_idle(id);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn record_and_record_gds_free_cached_scene_under_tight_budget_and_preserve_prior_on_failure() {
    let stats_u64 = |id: u32, key: &str| -> u64 {
        assert_eq!(send(id, br#"{"op":"stats"}"#, None), 0);
        let j = message();
        let Json::String(s) = request::field(&j, key).unwrap() else { panic!("{j:?}") };
        s.parse().unwrap()
    };
    let run_rgba_once = |id: u32| {
        let req = r#"{
            "op":"render_rgba",
            "root":null,
            "maxDepth":null,
            "generation":"1",
            "token":1,
            "attempt":1,
            "dbuPerPx":["1",1],
            "anchorDbu":[0,0],
            "anchorWorldPx":[0,0],
            "rectRelPx":[0,0,64,64],
            "ks":1,
            "precisionPx":254,
            "engineMode":"direct",
            "stage":"center",
            "styleRevision":1,
            "background":[0,0,0],
            "passes":[
                {"layers":[[1,0]],"fill":[255,0,0],"frame":null,"cross":null,"text":null,"pattern":[],"dash":"","dashScale":false,"width":1,"opacity":1.0}
            ]
        }"#;
        assert_eq!(send(id, req.as_bytes(), None), 0);
        loop {
            let j = message();
            if request::op(&j).unwrap() == "rgba_done" {
                break;
            }
            assert_eq!(request::op(&j).unwrap(), "rgba_patch");
            assert_eq!(ll_poll(id), 0);
        }
    };

    // Build a compact GDS (few cells, many distinct layers) whose packed segment
    // directory makes CachedScene charge a large Class::Decoded lease relative to
    // the base GDS snapshot.
    let mut cells = Vec::new();
    for i in 0..8u32 {
        let name = format!("C{i:03}");
        let mut body = Vec::new();
        for layer in 1..=120u16 {
            body.extend(rec(8, 0, &[]));
            body.extend(rec(13, 2, &layer.to_be_bytes()));
            body.extend(rec(14, 2, &0u16.to_be_bytes()));
            body.extend(xy_rec(&[0, 0, 10, 0, 10, 10, 0, 10, 0, 0]));
            body.extend(rec(17, 0, &[]));
        }
        cells.extend(cell_rec(name.as_bytes(), body));
    }
    let mut top_body = Vec::new();
    for i in 0..8u32 {
        let name = format!("C{i:03}");
        top_body.extend(rec(10, 0, &[]));
        top_body.extend(str_rec(18, name.as_bytes()));
        top_body.extend(xy_rec(&[(i as i32) * 20, 0]));
        top_body.extend(rec(17, 0, &[]));
    }
    let gds = [
        rec(0, 2, &600u16.to_be_bytes()),
        rec(1, 2, &[0; 24]),
        str_rec(2, b"BUDGET"),
        rec(
            3,
            5,
            &[
                0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
                0x5a, 0x53,
            ],
        ),
        cells,
        cell_rec(b"TOP", top_body),
        rec(4, 0, &[]),
    ]
    .concat();

    // Measure baseline GDS decoded bytes vs CachedScene decoded delta on an unconstrained session.
    let probe = ll_session_new(0);
    assert_eq!(send(probe, OPEN.as_bytes(), None), 0);
    assert_eq!(
        send_with_bin(probe, r#"{"op":"record_gds","revision":"1","name":"first.gds"}"#, &gds),
        0
    );
    let probe_out = drain_product(probe, "record");
    let gds_base = stats_u64(probe, "decoded");
    run_rgba_once(probe);
    let gds_with_scene = stats_u64(probe, "decoded");
    let scene_decoded = gds_with_scene.saturating_sub(gds_base);
    assert!(scene_decoded > 0, "expected CachedScene to charge Class::Decoded");
    assert_eq!(ll_session_drop(probe), 0);

    // Tight session budget:
    // - A second `record_gds` reserves 2 * (limit/5) = 0.4 * limit (Scratch + Transfer) plus the
    //   new GDS decoded lease (gds_base), leaving 0.6 * limit - gds_base for the prior snapshot.
    // - A subsequent `record` reserves 3 * (limit/5) = 0.6 * limit (Scratch + Transfer + held),
    //   leaving 0.4 * limit for the prior snapshot.
    // Pick tight_limit below BOTH ceilings without freeing CachedScene so BOTH `record_gds -> record_gds`
    // and `record_gds -> record` would OOM if `clear_scene()` were omitted.
    let min_for_first = (gds_base.max(probe_out.len() as u64).max(gds.len() as u64) * 5 + 4096)
        .max((gds_base * 5) / 2 + 4096)
        .max(gds_with_scene + 32768);
    let max_without_free_gds = ((2 * gds_base + scene_decoded) * 5) / 3;
    assert!(
        min_for_first < max_without_free_gds,
        "scene_decoded ({scene_decoded}) must exceed headroom (min={min_for_first}, max={max_without_free_gds})"
    );
    let tight_limit =
        u32::try_from(min_for_first + (max_without_free_gds - min_for_first) / 2).unwrap();
    let tight_share = u64::from(tight_limit) / 5;
    let id = ll_session_new(tight_limit);
    assert_ne!(id, 0);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(
        send_with_bin(id, r#"{"op":"record_gds","revision":"1","name":"first.gds"}"#, &gds),
        0
    );
    let _ = drain_product(id, "record");
    assert_eq!(stats_u64(id, "decoded"), gds_base);
    run_rgba_once(id);
    // Tight session (< 8 MiB) skips CellStamp, so CachedScene omits the optional StampTopology
    // lease charged on the unconstrained probe while still charging its full segment decoded lease.
    let tight_with_scene = stats_u64(id, "decoded");
    assert!(
        tight_with_scene > gds_base && tight_with_scene <= gds_with_scene,
        "tight CachedScene decoded ({tight_with_scene}) must stay in (gds_base={gds_base}, probe={gds_with_scene}]"
    );

    // Failed second record_gds frees CachedScene before failing, while preserving prior SnapshotBody for re-render.
    assert_eq!(
        send_with_bin(id, r#"{"op":"record_gds","revision":"2","name":"bad.gds"}"#, b"not-gds"),
        0
    );
    let _ = drain_product(id, "diagnostic");
    assert_eq!(stats_u64(id, "decoded"), gds_base);
    run_rgba_once(id);
    assert_eq!(stats_u64(id, "decoded"), tight_with_scene);

    // Valid second `record_gds` succeeds under tight_limit ONLY because CachedScene was freed up front.
    assert_eq!(
        send_with_bin(id, r#"{"op":"record_gds","revision":"2","name":"first.gds"}"#, &gds),
        0
    );
    let _ = drain_product(id, "record");
    assert_eq!(stats_u64(id, "decoded"), gds_base);
    run_rgba_once(id);
    assert_eq!(stats_u64(id, "decoded"), tight_with_scene);

    // Subsequent `record` (.lyk) also succeeds under tight_limit ONLY because CachedScene was freed up front.
    let small_lyk = concat!(
        "from __future__ import laylark_0_2\n",
        "M1 = layer(1, 0)\n",
        "class T(BaseTech):\n",
        "    dbu = nm\n",
        "    grid = nm\n",
        "@cell(name=\"One\", tech=T)\n",
        "def one():\n",
        "    place(box((0, 0), (10, 10)), layer=M1)\n",
        "@entry(tech=T, dbu=nm, grid=nm)\n",
        "def main():\n",
        "    place(one())\n",
    );
    let rec_ctrl = format!(
        r#"{{"op":"record","revision":"3","entry_file":"main.lyk","files":[{{"path":"main.lyk","length":{}}}]}}"#,
        small_lyk.len()
    );
    assert_eq!(send_with_bin(id, &rec_ctrl, small_lyk.as_bytes()), 0);
    let _ = drain_product(id, "record");
    assert_eq!(stats_u64(id, "decoded"), tight_share);
    run_rgba_once(id);
    assert!(stats_u64(id, "decoded") > tight_share);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn send_rgba_patch_propagates_text_overflow_and_leaves_binary_empty() {
    port::clear();
    let huge = "x".repeat(crate::queries::MAX_REPLY + 64);
    let pixels: Vec<laylark_raster::rgba::Pixel> = vec![[1, 2, 3, 255]; 4];
    assert!(matches!(port::send_rgba_patch(&huge, &pixels), Err(Failure::Reduce)));
    assert_eq!(
        port::output(true).1,
        0,
        "binary output must stay empty when control text overflows"
    );
    port::clear();
}
