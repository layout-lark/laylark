use super::*;
use miniz_oxide::inflate::decompress_to_vec_zlib;

const PIXELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../viewer/tests/styles/pixels");
struct Sample(PathBuf);
impl Sample {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("laylark-render-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
fn rgba(png: &[u8]) -> Vec<u8> {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(&png[24..29], &[8, 6, 0, 0, 0]);
    let size = |i| u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
    let (w, h) = (size(16), size(20));
    let mut data = vec![];
    let mut i = 8;
    while i < png.len() {
        let len = size(i);
        if &png[i + 4..i + 8] == b"IDAT" {
            data.extend_from_slice(&png[i + 8..i + 8 + len])
        }
        i += len + 12
    }
    let raw = decompress_to_vec_zlib(&data).unwrap();
    assert_eq!(raw.len(), h * (1 + 4 * w));
    raw.chunks_exact(1 + 4 * w)
        .flat_map(|r| {
            assert_eq!(r[0], 0);
            &r[1..]
        })
        .copied()
        .collect()
}
#[test]
fn viewer_reference_images() {
    let dir = Sample::new("pixels");
    let path = dir.0.join("features.lyk");
    // The Viewer fixture predates 0.2. Its geometry and style documents are unchanged.
    let source = fs::read_to_string(Path::new(PIXELS).join("features.lyk")).unwrap();
    fs::write(&path, source.replace("laylark_0_1", "laylark_0_2")).unwrap();
    let b = budget().unwrap();
    let mut d = Design::new(&b, path).unwrap();
    // Same two cameras as viewer/tests/raster.test.mjs, rounded to the nearest DBU.
    for (gold, height, dpr, bbox) in [
        ("features-fit.png", 200, 1, [-9667, -1889, 35667, 35889]),
        ("features-zoom-2x.png", 180, 2, [4300, 10408, 21736, 23485]),
    ] {
        let options = RenderOptions {
            style: StyleSpec { workspace: Some(PIXELS.into()), ..Default::default() },
            width: Some(240),
            height: Some(height),
            dpr,
            bbox: Some(Region::Dbu(bbox)),
            ..Default::default()
        };
        let output = render_design(&mut d, &options).unwrap();
        assert_eq!(output.metadata.style_files.len(), 2);
        let expected = rgba(&fs::read(Path::new(PIXELS).join(gold)).unwrap());
        let actual = rgba(&output.data);
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual.iter().zip(expected).filter(|(a, b)| **a != *b).count(), 0, "{gold}");
    }
}
#[test]
fn tiled_alpha_union_and_phase() {
    let dir = Sample::new("union");
    let path = dir.0.join("main.lyk");
    fs::write(
        &path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0,0),(10,3)),layer=layer(1,0))
    place(box((2,0),(12,3)),layer=layer(2,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(dir.0.join("laylark.styles.json"),r##"{"format":"laylark-layer-styles/1","layers":[{"id":"all","source":{"layer":["1..2"],"datatype":0},"fill":"#123456","opacity":0.5,"pattern":{"bitmap":["*.."]}}]}"##).unwrap();
    let options = RenderOptions {
        style: StyleSpec { background: Some("transparent".into()), ..Default::default() },
        width: Some(2051),
        height: Some(513),
        bbox: Some(Region::Dbu([0, 0, 12000, 3000])),
        dpr: 2,
        workers: 3,
        ..Default::default()
    };
    let image = rgba(&render_file(&path, &options).unwrap().data);
    for row in image.chunks_exact(2051 * 4) {
        for x in [0, 1, 2, 511, 512, 1023, 1024, 1026, 2046, 2047, 2050] {
            let expected = if x % 6 < 2 { [18, 52, 86, 128] } else { [0; 4] };
            assert_eq!(row[x * 4..x * 4 + 4], expected, "column {x}")
        }
    }
}
#[test]
fn presets_packages_aliases_and_media() {
    let names = Names::from([
        (Layer(68, 20), vec!["m1".into(), "metals[1]".into()]),
        (Layer(69, 0), vec!["via1".into()]),
        (Layer(70, 0), vec![]),
    ]);
    let mut spec =
        StyleSpec { workspace: Some(Path::new(PIXELS).join("absent")), ..Default::default() };

    let auto = style::resolve(&spec, &names, None).unwrap();
    assert_eq!(auto.passes[0].rows[0], b"*.......");
    assert_eq!(auto.passes[0].fill, Some([239, 68, 68]));
    assert!(auto.passes[1].fill.is_none() && auto.passes[1].cross.is_some());
    let doc=br##"{"format":"laylark-layer-styles/1","colors":{"met":"#808080"},"styles":{"base":{"color":"met","width":2},"pin":{"style":"base","fill":null}},"layers":[{"source":{"name":"metals[1]"},"style":"base","fill_brightness":128,"order":5},{"source":{"ld":[69,0]},"style":"pin","text":{"color":"#ff00ff"},"line":{"dash":"**."},"dash_scale":false}],"variants":{"light":{"colors":{"met":"#224466"}},"print":{"layers":{"69/0":{"visible":false}}}}}"##;
    let resolve = |spec: &StyleSpec| {
        style::resolve(spec, &names, Some(("sample".into(), doc.to_vec()))).unwrap()
    };
    let s = resolve(&spec);
    assert_eq!(s.passes[0].text, Some([255, 0, 255]));
    assert_eq!(s.passes[0].period(2), 2);
    assert_eq!(s.passes[1].fill, Some([192; 3]));
    assert_eq!(s.passes[2].frame, Some([128; 3]));
    spec.theme = Theme::Print;
    let s = resolve(&spec);
    assert_eq!(s.passes[0].frame, Some([34, 68, 102]));
    assert!(!s.passes[0].visible);
    assert_eq!(color::adjust([0, 80, 192], true), [0, 80, 192]);
    assert_ne!(color::adjust([255, 255, 0], true), [255, 255, 0]);
}

#[test]
fn legend_recognizes_only_the_exact_layer_pair() {
    let label = |name| overlay::legend_label(name, Layer(64, 20), usize::MAX);
    for name in ["64/20", "nwell 64/20", "nwell.drawing - 64/20", "nwell (64/20)", "64/20 [well]"] {
        assert_eq!(label(name), name);
    }
    for name in ["nwell", "well 164/20", "well 64/200", "well 64/2", "well 64/20a"] {
        assert_eq!(label(name), format!("{name} 64/20"));
    }
    let clipped = overlay::legend_label("扩展层名很长的示例 - 64/20", Layer(64, 20), 13);
    assert_eq!(clipped, "扩展层名... 64/20");
}

#[test]
fn legend_fits_visible_pdk_labels_in_both_formats() {
    let dir = Sample::new("legend");
    let path = dir.0.join("top.lyk");
    fs::write(
        &path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0,0),(10,2)),layer=layer(64,20))
    place(box((4,0),(6,2)),layer=layer(81,14))
    place(box((100,0),(101,2)),layer=layer(82,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("laylark.styles.json"),
        r#"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"source":{"ld":[64,20]},"name":"nwell.drawing - 64/20"},
        {"source":{"ld":[81,14]},"name":"areaid.lowTapDensity - 81/14"},
        {"source":{"ld":[82,0]},"name":"An even longer offscreen layer should not widen the legend"}
      ]
    }"#,
    )
    .unwrap();
    let b = budget().unwrap();
    let mut design = Design::new(&b, path).unwrap();
    let mut options = RenderOptions {
        width: Some(1440),
        dpr: 2,
        bbox: Some(Region::Dbu([0, 0, 10000, 2000])),
        overlays: Overlays { legend: true, ..Default::default() },
        ..Default::default()
    };
    let expected = (5 + 14 + 5 + 28 * 6 + 5) * 2;
    let png = render_design(&mut design, &options).unwrap();
    let m = &png.metadata;
    assert_eq!((m.width, m.height, m.plot_width), (1440, 288, 1440 - expected));
    assert_eq!(&png.data[16..20], &m.width.to_be_bytes());
    let pixels = rgba(&png.data);
    // Last glyph of the second entry is '4'. Its rightmost ink reaches
    // the penultimate column of the last 6-pixel cell, then a clear margin.
    let row = &pixels[(2 * 32 * 1440 * 4)..(2 * 33 * 1440 * 4)];
    assert!(row.chunks_exact(4).rev().take(12).all(|c| c == [23, 28, 36, 255]));
    assert!(row.chunks_exact(4).rev().skip(12).take(10).any(|c| c == [233, 237, 241, 255]));
    options.format = RenderFormat::Svg;
    let svg = render_design(&mut design, &options).unwrap();
    let doc = String::from_utf8(svg.data).unwrap();
    assert_eq!(m.plot_width, svg.metadata.plot_width);
    assert!(doc.contains(r#"width="1440" height="288""#));
    assert!(doc.contains(&format!(r#"<clipPath id="plot"><rect width="{}""#, m.plot_width)));
    assert!(doc.contains(r#"textLength="336""#));
    assert!(doc.contains(">areaid.lowTapDensity - 81/14</text>"));
    assert!(doc.contains(">nwell.drawing - 64/20</text>"));
    assert!(!doc.contains("offscreen"));
    for metadata in [m, &svg.metadata] {
        let json = metadata.json(Path::new("image"));
        assert!(json.contains(&format!(r#""width":1440,"plot_width":{}"#, m.plot_width)));
    }
    options.width = Some(420);
    options.dpr = 1;
    let narrow = render_design(&mut design, &options).unwrap();
    assert_eq!(narrow.metadata.plot_width, 280);
    assert!(String::from_utf8(narrow.data).unwrap().contains("... 81/14</text>"));
    options.width = None;
    options.scale = Some(100.);
    options.hide_layers = Some("81/*".into());
    let scaled = render_design(&mut design, &options).unwrap();
    assert_eq!((scaled.metadata.plot_width, scaled.metadata.width), (1000, 1160));
}

#[test]
fn v2_exact_strict_renders_over_200k_parts_without_rc4_and_rejects_unsupported() {
    fn rec(kind: u8, format: u8, data: &[u8]) -> Vec<u8> {
        [&u16::try_from(data.len() + 4).unwrap().to_be_bytes()[..], &[kind, format], data].concat()
    }
    fn xy(points: &[i32]) -> Vec<u8> {
        rec(16, 3, &points.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<_>>())
    }
    fn cell(name: &[u8], body: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
    }
    fn rect(layer: u16, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u8> {
        [
            rec(8, 0, &[]),
            rec(13, 2, &layer.to_be_bytes()),
            rec(14, 2, &0u16.to_be_bytes()),
            xy(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(17, 0, &[]),
        ]
        .concat()
    }
    fn gds(cells: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"BIGLIB"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        for c in cells {
            out.extend(c);
        }
        out.extend(rec(4, 0, &[]));
        out
    }

    let dir = Sample::new("v2-exact-strict");

    // 1. Over 250,000 placed instances via AREF (500 x 500 = 250,000 > legacy MAX_PARTS = 200,000)
    //    must render cleanly with V2 Direct exact_strict and produce visible non-background ink.
    let big_path = dir.0.join("big_array.gds");
    let leaf = cell(b"LEAF", rect(1, 0, 0, 10, 10));
    let cols: u16 = 500;
    let rows: u16 = 500;
    let pitch = 20i32;
    let aref = [
        rec(11, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(19, 2, &[cols.to_be_bytes(), rows.to_be_bytes()].concat()),
        xy(&[0, 0, i32::from(cols) * pitch, 0, 0, i32::from(rows) * pitch]),
        rec(17, 0, &[]),
    ]
    .concat();
    let top = cell(b"TOP\0", aref);
    fs::write(&big_path, gds(vec![leaf, top])).unwrap();

    let options =
        RenderOptions { width: Some(256), height: Some(256), workers: 2, ..Default::default() };
    let out = render_file(&big_path, &options).unwrap();
    assert_eq!((out.metadata.width, out.metadata.height), (256, 256));
    let pixels = rgba(&out.data);
    assert!(
        pixels.chunks_exact(4).any(|px| px != [0, 0, 0, 255]),
        "expected non-background pixels for 250,000-instance array"
    );

    // 2. Unsupported non-integral oblique PATH must fail strictly in exact_strict mode
    //    instead of silently dropping the layer as degraded.
    let bad_path = dir.0.join("oblique.gds");
    let oblique = [
        rec(9, 0, &[]),
        rec(13, 2, &1u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        rec(15, 3, &6i32.to_be_bytes()),
        xy(&[0, 0, 100, 100]),
        rec(17, 0, &[]),
    ]
    .concat();
    fs::write(&bad_path, gds(vec![cell(b"TOP\0", oblique)])).unwrap();
    let err = render_file(&bad_path, &options).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("Unsupported"),
        "expected strict Unsupported error on oblique path, got: {msg}"
    );

    // 3. Single page with > 40 complex non-rectangle polygons + bent PATHs (bypassing both
    //    `simple()` and `Leaves` <= 32 cap) must succeed under exact_strict without Error::Reduce.
    let complex_path = dir.0.join("complex_page.gds");
    let mut complex_body = Vec::new();
    for i in 0..48i32 {
        let x0 = (i % 8) * 100;
        let y0 = (i / 8) * 100;
        // L-shaped 6-vertex non-rectangle polygon
        complex_body.extend(
            [
                rec(8, 0, &[]),
                rec(13, 2, &1u16.to_be_bytes()),
                rec(14, 2, &0u16.to_be_bytes()),
                xy(&[
                    x0,
                    y0,
                    x0 + 80,
                    y0,
                    x0 + 80,
                    y0 + 30,
                    x0 + 30,
                    y0 + 30,
                    x0 + 30,
                    y0 + 80,
                    x0,
                    y0 + 80,
                    x0,
                    y0,
                ]),
                rec(17, 0, &[]),
            ]
            .concat(),
        );
        // Bent Manhattan PATH
        complex_body.extend(
            [
                rec(9, 0, &[]),
                rec(13, 2, &2u16.to_be_bytes()),
                rec(14, 2, &0u16.to_be_bytes()),
                rec(15, 3, &10i32.to_be_bytes()),
                xy(&[x0 + 40, y0 + 50, x0 + 75, y0 + 50, x0 + 75, y0 + 85]),
                rec(17, 0, &[]),
            ]
            .concat(),
        );
    }
    fs::write(&complex_path, gds(vec![cell(b"TOP\0", complex_body)])).unwrap();
    let complex_out = render_file(&complex_path, &options).unwrap();
    let complex_px = rgba(&complex_out.data);
    assert!(
        complex_px.chunks_exact(4).any(|px| px != [0, 0, 0, 255]),
        "expected non-background pixels for >40 complex polygon+path page under exact_strict"
    );

    // 4. `--cell LEAF` inside a library where unrelated `TOP` holds a 45-degree SREF must still
    //    export `LEAF` cleanly via scoped fallback rather than failing on whole-library stats.
    let rot45_path = dir.0.join("rot45_sibling.gds");
    // GDS REAL8 for 45.0: sign=0, exp=64+2=66 (0x42), mantissa = 45 / 256 = 0x2d / 256 => 0x422d00...
    let angle_45 = [0x42u8, 0x2d, 0, 0, 0, 0, 0, 0];
    let sref_45_valid = [
        rec(10, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(26, 1, &0u16.to_be_bytes()),
        rec(28, 5, &angle_45),
        xy(&[0, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    fs::write(
        &rot45_path,
        gds(vec![cell(b"LEAF", rect(1, 0, 0, 100, 100)), cell(b"TOP\0", sref_45_valid)]),
    )
    .unwrap();
    let leaf_opts = RenderOptions { cell: Some("LEAF".into()), ..options.clone() };
    let leaf_out = render_file(&rot45_path, &leaf_opts).unwrap();
    let leaf_px = rgba(&leaf_out.data);
    assert!(
        leaf_px.chunks_exact(4).any(|px| px != [0, 0, 0, 255]),
        "expected clean PNG export for --cell LEAF despite 45-degree SREF in TOP"
    );
    let top_opts = RenderOptions { cell: Some("TOP".into()), ..options };
    assert!(render_file(&rot45_path, &top_opts).is_err());
}

#[test]
fn multi_layer_pass_legend_excludes_offscreen_layer_and_handles_halo_bleed() {
    let dir = Sample::new("multilayer-pass-legend");
    let path = dir.0.join("chip.lyk");
    fs::write(
        &path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0,0),(8,4)),layer=layer(1,0))
    place(box((200,0),(210,4)),layer=layer(2,0))
    # Small box strictly outside v.bounds[0]=0 in DBU (-20..-10 DBU < 0), whose width=8 left frame bleeds into pixels 0..5.
    place(box((-0.02,1),(-0.01,1.01)),layer=layer(3,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("laylark.styles.json"),
        r##"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"id":"combo","source":{"layer":["1..2"],"datatype":0},"fill":"#2266aa","opacity":0.7},
        {"id":"halo_edge","source":{"ld":[3,0]},"name":"HaloBleedEdgeLayerLongName - 3/0","fill":null,"frame":"#ff5500","width":8}
      ]
    }"##,
    )
    .unwrap();
    let b = budget().unwrap();
    let mut design = Design::new(&b, path).unwrap();

    // 1. Multi-layer pass (1/0 + 2/0) with 2/0 strictly offscreen and 3/0 bleeding via thick stroke:
    //    - 2/0 must NOT be reported in drawn_layers (legend stays compact without 2/0)
    //    - 3/0 halo bleed IS predicted and included in legend without truncation
    let opts = RenderOptions {
        width: Some(1200),
        height: Some(400),
        bbox: Some(Region::Dbu([0, 0, 10_000, 4_000])),
        overlays: Overlays { legend: true, ..Default::default() },
        ..Default::default()
    };
    let png = render_design(&mut design, &opts).unwrap();
    let expected_legend = overlay::legend_width(
        png.metadata.layers.iter().filter(|l| l.ld == Layer(1, 0) || l.ld == Layer(3, 0)),
        1,
    );
    assert_eq!(png.metadata.width - png.metadata.plot_width, expected_legend);
    assert_eq!(LAST_RENDER_PASSES.with(|c| c.get()), 1);

    // 2. Same multi-layer pass without layer 3/0 visible: confirm 2/0 is NOT falsely marked drawn
    //    even when placed right in the halo band (touched by DirectPass, zero plot ink), and check
    //    transparent opacity=0.7 -> alpha=179 and opacity=0.9 -> alpha=230.
    let opts2 = RenderOptions {
        width: Some(800),
        height: Some(400),
        bbox: Some(Region::Dbu([0, 0, 10_000, 4_000])),
        hide_layers: Some("3/0".into()),
        style: StyleSpec { background: Some("transparent".into()), ..Default::default() },
        overlays: Overlays { legend: true, ..Default::default() },
        ..Default::default()
    };
    let png2 = render_design(&mut design, &opts2).unwrap();
    let expected_legend2 =
        overlay::legend_width(png2.metadata.layers.iter().filter(|l| l.ld == Layer(1, 0)), 1);
    assert_eq!(png2.metadata.width - png2.metadata.plot_width, expected_legend2);
    let px2 = rgba(&png2.data);
    // Transparent background with opacity=0.7 must produce exact alpha=179 (not 178).
    assert!(
        px2.chunks_exact(4).any(|px| px == [0x22, 0x66, 0xaa, 179]),
        "expected exact 0.7 opacity alpha=179 over transparent background"
    );

    // 3. Multi-layer pass where layer 2/0 lies strictly inside the halo margin (just outside plot)
    //    so its DirectPass stream runs and paints into halo pixels ONLY -> must NOT appear in legend.
    let path_halo = dir.0.join("halo_multi.lyk");
    fs::write(
        &path_halo,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0,0),(5,4)),layer=layer(1,0))
    # Box at x=10.02..10.05um (just outside [0..10um] plot, inside 3px halo) with fill-only pass
    place(box((10.02,1),(10.05,3)),layer=layer(2,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("laylark.styles.json"),
        r##"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"id":"combo","source":{"layer":["1..2"],"datatype":0},"name":"Short - 1/0","fill":"#2266aa","frame":null,"opacity":0.9}
      ]
    }"##,
    )
    .unwrap();
    let mut design_halo = Design::new(&b, path_halo).unwrap();
    let opts3 = RenderOptions {
        width: Some(800),
        height: Some(400),
        bbox: Some(Region::Dbu([0, 0, 10_000, 4_000])),
        style: StyleSpec { background: Some("transparent".into()), ..Default::default() },
        overlays: Overlays { legend: true, ..Default::default() },
        ..Default::default()
    };
    let png3 = render_design(&mut design_halo, &opts3).unwrap();
    let px3 = rgba(&png3.data);
    // Transparent background with opacity=0.9 must produce exact alpha=230 (not 229).
    assert!(
        px3.chunks_exact(4).any(|px| px == [0x22, 0x66, 0xaa, 230]),
        "expected exact 0.9 opacity alpha=230 over transparent background"
    );
    // Confirm the legend rendered ONLY 1 entry (layer 1/0), NOT a 2nd entry for halo-only 2/0.
    let w3 = png3.metadata.width as usize;
    let plot3 = png3.metadata.plot_width as usize;
    let paper = [23u8, 28, 36, 255];
    let entry0_row = &px3[(14 * w3 + plot3) * 4..(14 * w3 + w3) * 4];
    assert!(
        entry0_row.chunks_exact(4).any(|px| px != paper),
        "expected legend entry 0 (layer 1/0) to be drawn"
    );
    let entry1_row = &px3[(35 * w3 + plot3) * 4..(35 * w3 + w3) * 4];
    assert!(
        entry1_row.chunks_exact(4).all(|px| px == paper),
        "halo-only layer 2/0 must NOT appear as legend entry 1"
    );
}

#[test]
fn annotate_single_pass_legend_and_grid_overlay() {
    let dir = Sample::new("annotate-single-pass");
    let path = dir.0.join("chip.lyk");
    fs::write(
        &path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0,0),(10,4)),layer=layer(1,0))
    place(box((2,1),(8,3)),layer=layer(2,0))
    place(box((200,0),(205,4)),layer=layer(3,0))
    place(text((5,2),"SIG"),layer=layer(1,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("laylark.styles.json"),
        r##"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"source":{"ld":[1,0]},"name":"m1 - 1/0","fill":"#2266aa","opacity":0.5},
        {"source":{"ld":[2,0]},"name":"m2 - 2/0","fill":"#cc4422","opacity":0.5},
        {"source":{"ld":[3,0]},"name":"VeryLongOffscreenLayerNameThatShouldBeExcluded - 3/0"}
      ]
    }"##,
    )
    .unwrap();
    let b = budget().unwrap();
    let mut design = Design::new(&b, path).unwrap();

    // Cropped --annotate must predict visible layers without rasterizing twice.
    let mut opts = RenderOptions {
        width: Some(800),
        height: Some(400),
        bbox: Some(Region::Dbu([0, 0, 10000, 4000])),
        overlays: Overlays { legend: true, labels: true, scale_bar: true, grid: true, axes: true },
        ..Default::default()
    };
    let png = render_design(&mut design, &opts).unwrap();
    assert_eq!(
        LAST_RENDER_PASSES.with(|c| c.get()),
        1,
        "cropped --annotate should complete in a single rasterization pass"
    );
    let expected_legend =
        overlay::legend_width(png.metadata.layers.iter().filter(|l| l.ld != Layer(3, 0)), 1);
    assert_eq!(png.metadata.width - png.metadata.plot_width, expected_legend);
    assert!(png.data.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Full-chip --annotate (all layers visible) must also complete in a single pass.
    opts.bbox = None;
    let full = render_design(&mut design, &opts).unwrap();
    assert_eq!(
        LAST_RENDER_PASSES.with(|c| c.get()),
        1,
        "full-chip --annotate should complete in a single rasterization pass"
    );
    assert!(full.metadata.width - full.metadata.plot_width > expected_legend);
}

#[test]
fn v2_png_labels_bypass_v1_shape_limit_and_preserve_pure_label_legend() {
    fn rec(kind: u8, format: u8, data: &[u8]) -> Vec<u8> {
        [&u16::try_from(data.len() + 4).unwrap().to_be_bytes()[..], &[kind, format], data].concat()
    }
    fn xy(points: &[i32]) -> Vec<u8> {
        let mut data = Vec::with_capacity(points.len() * 4);
        for &p in points {
            data.extend_from_slice(&p.to_be_bytes());
        }
        rec(16, 3, &data)
    }
    fn cell(name: &[u8], body: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
    }
    fn rect(layer: u16, dt: u16, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u8> {
        [
            rec(8, 0, &[]),
            rec(13, 2, &layer.to_be_bytes()),
            rec(14, 2, &dt.to_be_bytes()),
            xy(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(17, 0, &[]),
        ]
        .concat()
    }
    fn text_el(layer: u16, tt: u16, x: i32, y: i32, s: &[u8]) -> Vec<u8> {
        let mut padded = s.to_vec();
        if padded.len() % 2 == 1 {
            padded.push(0);
        }
        [
            rec(12, 0, &[]),
            rec(13, 2, &layer.to_be_bytes()),
            rec(22, 2, &tt.to_be_bytes()),
            xy(&[x, y]),
            rec(25, 6, &padded),
            rec(17, 0, &[]),
        ]
        .concat()
    }
    fn gds(cells: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"BIGLBL"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        for c in cells {
            out.extend(c);
        }
        out.extend(rec(4, 0, &[]));
        out
    }

    let dir = Sample::new("v2-labels-large");
    fs::write(
        dir.0.join("laylark.styles.json"),
        r##"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"source":{"ld":[1,0]},"name":"m1 - 1/0","fill":"#2266aa","text":{"color":"#00ff00"}},
        {"source":{"ld":[9,0]},"name":"PureLabelLayerLongName - 9/0","fill":null,"frame":null,"text":{"color":"#ff00ff"}},
        {"source":{"ld":[10,0]},"name":"VeryLongOffscreenLayerExcluded - 10/0","fill":"#884422"}
      ]
    }"##,
    )
    .unwrap();

    // 500x500 AREF = 250,000 rectangles (> default max_shapes) + TEXT on 1/0 + pure-label TEXT on 9/0.
    let gds_path = dir.0.join("big_labels.gds");
    let leaf = cell(b"LEAF", rect(1, 0, 0, 0, 10, 10));
    let cols: u16 = 500;
    let rows: u16 = 500;
    let pitch = 20i32;
    let mut top_body = [
        rec(11, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(19, 2, &[cols.to_be_bytes(), rows.to_be_bytes()].concat()),
        xy(&[0, 0, i32::from(cols) * pitch, 0, 0, i32::from(rows) * pitch]),
        rec(17, 0, &[]),
    ]
    .concat();
    top_body.extend(text_el(1, 0, 2_000, 2_000, b"M1_PIN"));
    top_body.extend(text_el(9, 0, 5_000, 5_000, b"ONLY_LBL"));
    top_body.extend(rect(10, 0, 900_000, 900_000, 900_100, 900_100));
    fs::write(&gds_path, gds(vec![leaf, cell(b"TOP\0", top_body)])).unwrap();

    // Use max_shapes = 10 to prove V2 PNG --annotate never touches V1 Geometry::plan.
    let opts = RenderOptions {
        width: Some(800),
        height: Some(400),
        bbox: Some(Region::Dbu([0, 0, 10_000, 10_000])),
        max_shapes: 10,
        workers: 2,
        overlays: Overlays { legend: true, labels: true, scale_bar: true, grid: true, axes: true },
        ..Default::default()
    };
    let out = render_file(&gds_path, &opts).unwrap();
    assert_eq!(
        LAST_RENDER_PASSES.with(|c| c.get()),
        1,
        "V2 PNG --annotate with pure-label layer should finish in a single pass"
    );
    let expected_legend = overlay::legend_width(
        out.metadata.layers.iter().filter(|l| l.ld == Layer(1, 0) || l.ld == Layer(9, 0)),
        1,
    );
    assert_eq!(out.metadata.width - out.metadata.plot_width, expected_legend);
    let px = rgba(&out.data);
    let w = out.metadata.width as usize;
    let plot = out.metadata.plot_width as usize;
    let mut saw_pure_label_ink = false;
    let mut saw_m1_label_ink = false;
    for y in 0..out.metadata.height as usize {
        for x in 0..plot {
            let p = &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
            if p == [255, 0, 255, 255] {
                saw_pure_label_ink = true;
            }
            if p == [0, 255, 0, 255] {
                saw_m1_label_ink = true;
            }
        }
    }
    assert!(saw_pure_label_ink, "expected pure-label layer 9/0 text pixels in plot area");
    assert!(saw_m1_label_ink, "expected shape+label layer 1/0 text pixels in plot area");

    // Verify Design (.lyk) V2 PNG --annotate also uses viewport_texts and bypasses max_shapes.
    let lyk_path = dir.0.join("labels.lyk");
    fs::write(
        &lyk_path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    for i in range(40):
        place(box((i, 0), (i + 0.5, 4)), layer=layer(1, 0))
    place(text((10, 2), "LYK_PURE"), layer=layer(9, 0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    let b = budget().unwrap();
    let mut design = Design::new(&b, lyk_path).unwrap();
    let lyk_opts = RenderOptions {
        width: Some(800),
        height: Some(300),
        max_shapes: 1,
        overlays: Overlays { legend: true, labels: true, scale_bar: true, grid: false, axes: true },
        ..Default::default()
    };
    let lyk_out = render_design(&mut design, &lyk_opts).unwrap();
    assert_eq!(LAST_RENDER_PASSES.with(|c| c.get()), 1);
    let lyk_px = rgba(&lyk_out.data);
    let lw = lyk_out.metadata.width as usize;
    let lplot = lyk_out.metadata.plot_width as usize;
    let lyk_has_magenta = (0..lyk_out.metadata.height as usize).any(|y| {
        (0..lplot).any(|x| lyk_px[(y * lw + x) * 4..(y * lw + x) * 4 + 4] == [255, 0, 255, 255])
    });
    assert!(lyk_has_magenta, "expected .lyk pure-label layer 9/0 text pixels in V2 PNG");
}

#[test]
fn precision_tiers_validation_and_non_silent_errors() {
    fn rec(kind: u8, format: u8, data: &[u8]) -> Vec<u8> {
        [&u16::try_from(data.len() + 4).unwrap().to_be_bytes()[..], &[kind, format], data].concat()
    }
    fn xy(points: &[i32]) -> Vec<u8> {
        let mut data = Vec::with_capacity(points.len() * 4);
        for &p in points {
            data.extend_from_slice(&p.to_be_bytes());
        }
        rec(16, 3, &data)
    }
    fn cell(name: &[u8], body: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
    }
    fn rect(layer: u16, dt: u16, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<u8> {
        [
            rec(8, 0, &[]),
            rec(13, 2, &layer.to_be_bytes()),
            rec(14, 2, &dt.to_be_bytes()),
            xy(&[x0, y0, x1, y0, x1, y1, x0, y1, x0, y0]),
            rec(17, 0, &[]),
        ]
        .concat()
    }
    fn gds(cells: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"PRECLIB\0"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        for c in cells {
            out.extend(c);
        }
        out.extend(rec(4, 0, &[]));
        out
    }

    let dir = Sample::new("precision-tiers");
    let lyk_path = dir.0.join("chip.lyk");
    fs::write(
        &lyk_path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(tech=T,name="TOP")
def top():
    place(box((0, 0), (5, 4)), layer=layer(1, 0))
    # Strictly inside the halo band outside [0..10um] plot to verify multi-layer split_ink_check.
    place(box((10.02, 1), (10.05, 3)), layer=layer(2, 0))
    place(text((2, 2), "PIN"), layer=layer(1, 0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        dir.0.join("laylark.styles.json"),
        r##"{
      "format":"laylark-layer-styles/1",
      "layers":[
        {"id":"combo","source":{"layer":["1..2"],"datatype":0},"name":"Short - 1/0","fill":"#2266aa","frame":null,"opacity":0.8}
      ]
    }"##,
    )
    .unwrap();

    // 1. All five Precision tiers work on .lyk (with transparent bg, grid, and annotate)
    //    and report lowercase `"precision"` in metadata JSON.
    let b = budget().unwrap();
    let mut design = Design::new(&b, lyk_path).unwrap();
    for (tier, name) in [
        (Precision::Exact, "exact"),
        (Precision::Fine, "fine"),
        (Precision::Hd, "hd"),
        (Precision::Light, "light"),
        (Precision::Minimal, "minimal"),
    ] {
        let opts = RenderOptions {
            width: Some(400),
            height: Some(200),
            bbox: Some(Region::Dbu([0, 0, 10_000, 4_000])),
            precision: tier,
            style: StyleSpec { background: Some("transparent".into()), ..Default::default() },
            overlays: Overlays {
                legend: true,
                labels: true,
                scale_bar: true,
                grid: true,
                axes: true,
            },
            ..Default::default()
        };
        let out = render_design(&mut design, &opts).unwrap();
        assert_eq!(out.metadata.precision, tier);
        let json = out.metadata.json(Path::new("out.png"));
        assert!(json.contains(&format!(r#""precision":"{name}""#)), "{json}");
        let px = rgba(&out.data);
        let w = out.metadata.width as usize;
        let plot = out.metadata.plot_width as usize;
        // Multi-layer pass halo-only layer 2/0 must NOT appear as legend entry 1 under any tier.
        let paper = [23u8, 28, 36, 255];
        let entry1_row = &px[(35 * w + plot) * 4..(35 * w + w) * 4];
        assert!(
            entry1_row.chunks_exact(4).all(|p| p == paper),
            "halo-only layer 2/0 leaked into legend under precision={name}"
        );
    }

    // 2. All five Precision tiers also work on GDS: small 1.28px LEAF cells appear in Exact/Fine/Hd
    //    and are skipped in Light/Minimal while a large >64px macro shape remains visible in all tiers.
    let gds_path = dir.0.join("grid.gds");
    let leaf = cell(b"LEAF", rect(1, 0, 0, 0, 10, 10));
    let mut top_body = [
        rec(11, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(19, 2, &[100u16.to_be_bytes(), 100u16.to_be_bytes()].concat()),
        xy(&[0, 0, 2000, 0, 0, 2000]),
        rec(17, 0, &[]),
    ]
    .concat();
    top_body.extend(rect(3, 0, 200, 200, 1800, 1800));
    fs::write(&gds_path, gds(vec![leaf, cell(b"TOP\0", top_body)])).unwrap();
    let mut non_bg_counts = BTreeMap::new();
    for tier in
        [Precision::Exact, Precision::Fine, Precision::Hd, Precision::Light, Precision::Minimal]
    {
        let out = render_file(
            &gds_path,
            &RenderOptions {
                width: Some(256),
                height: Some(256),
                precision: tier,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(out.metadata.precision, tier);
        let lit = rgba(&out.data).chunks_exact(4).filter(|p| *p != [0, 0, 0, 255]).count();
        assert!(lit > 0, "expected visible macro ink under precision={tier:?}");
        non_bg_counts.insert(format!("{tier:?}"), lit);
    }
    assert!(
        non_bg_counts["Hd"] > non_bg_counts["Minimal"],
        "expected Hd to draw small LEAF cells skipped by Minimal: {non_bg_counts:?}"
    );

    // 3. Validation rejects non-Exact with SVG or --depth.
    let svg_err =
        RenderOptions { format: RenderFormat::Svg, precision: Precision::Hd, ..Default::default() }
            .validate()
            .unwrap_err();
    assert_eq!(svg_err.kind(), io::ErrorKind::InvalidInput);
    let depth_err = RenderOptions {
        format: RenderFormat::Png,
        depth: Some(1),
        precision: Precision::Fine,
        ..Default::default()
    }
    .validate()
    .unwrap_err();
    assert_eq!(depth_err.kind(), io::ErrorKind::InvalidInput);

    // 4. Non-Exact on a library with a 45-degree SREF must error (never silently fall back to V1
    //    or write a blank PNG on summary.unsupported).
    let rot45_path = dir.0.join("rot45.gds");
    let angle_45 = [0x42u8, 0x2d, 0, 0, 0, 0, 0, 0];
    let sref_45 = [
        rec(10, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(26, 1, &0u16.to_be_bytes()),
        rec(28, 5, &angle_45),
        xy(&[0, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    fs::write(
        &rot45_path,
        gds(vec![cell(b"LEAF", rect(1, 0, 0, 0, 100, 100)), cell(b"TOP\0", sref_45)]),
    )
    .unwrap();
    let leaf_hd_err = render_file(
        &rot45_path,
        &RenderOptions {
            cell: Some("LEAF".into()),
            width: Some(128),
            precision: Precision::Hd,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(leaf_hd_err.kind(), io::ErrorKind::InvalidInput);
    let top_hd_err = render_file(
        &rot45_path,
        &RenderOptions { width: Some(128), precision: Precision::Hd, ..Default::default() },
    )
    .unwrap_err();
    assert_eq!(top_hd_err.kind(), io::ErrorKind::InvalidInput);

    // 5. Non-Exact on an unsupported oblique PATH (which populates summary.degraded_layers instead
    //    of returning Err directly from rgba_direct) must still error rather than emit a blank PNG.
    let oblique_path = dir.0.join("oblique.gds");
    let oblique = [
        rec(9, 0, &[]),
        rec(13, 2, &1u16.to_be_bytes()),
        rec(14, 2, &0u16.to_be_bytes()),
        rec(15, 3, &6i32.to_be_bytes()),
        xy(&[0, 0, 100, 100]),
        rec(17, 0, &[]),
    ]
    .concat();
    fs::write(&oblique_path, gds(vec![cell(b"TOP\0", oblique)])).unwrap();
    let degraded_err = render_file(
        &oblique_path,
        &RenderOptions { width: Some(128), precision: Precision::Hd, ..Default::default() },
    )
    .unwrap_err();
    assert!(
        degraded_err.to_string().contains("degraded"),
        "expected degraded error under non-Exact precision, got: {degraded_err}"
    );
}

#[test]
fn v2_multi_layer_pass_preserves_micro_geometry_and_direct_validate_order() {
    let dir = Sample::new("micro-union");
    let lyk_path = dir.0.join("shared_pass.lyk");
    let style_path = dir.0.join("shared_pass.styles.json");
    // Layer 1/0 has a large rectangle (no micro plane); layer 2/0 shares the same solid-fill
    // pass and has an isolated subpixel/1x1-px micro rectangle far from 1/0.
    // Layer 9/0 text is placed before 1/0 text at the same anchor to verify ascending layer order.
    fs::write(
        &lyk_path,
        r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(tech=T, name="TOP")
def top():
    place(box((0, 0), (2, 2)), layer=layer(1, 0))
    place(box((9, 9), (9.01, 9.01)), layer=layer(2, 0))
    place(box((9.9, 9.9), (10, 10)), layer=layer(3, 0))
    place(text((5, 5), "X"), layer=layer(9, 0))
    place(text((5, 5), "X"), layer=layer(1, 0))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#,
    )
    .unwrap();
    fs::write(
        &style_path,
        r##"{
  "format": "laylark-layer-styles/1",
  "layers": [
    { "id": "combo", "source": { "layer": ["1..2"], "datatype": 0 }, "name": "Combo", "fill": "#22cc66", "frame": null, "opacity": 1.0, "text": { "color": "#0000ff" } },
    { "id": "l3", "source": { "layer": [3], "datatype": 0 }, "name": "L3", "fill": "#444444", "frame": null, "opacity": 1.0 },
    { "id": "l9", "source": { "layer": [9], "datatype": 0 }, "name": "L9", "fill": null, "frame": null, "text": { "color": "#ff0000" } }
  ]
}"##,
    )
    .unwrap();

    let b = budget().unwrap();
    let mut design = Design::new(&b, lyk_path).unwrap();
    for tier in [Precision::Exact, Precision::Fine, Precision::Hd] {
        let out = render_design(
            &mut design,
            &RenderOptions {
                width: Some(256),
                height: Some(256),
                pad: Padding::Fraction(0.0),
                precision: tier,
                style: StyleSpec {
                    file: Some(style_path.clone()),
                    background: Some("#000000".into()),
                    ..Default::default()
                },
                overlays: Overlays { labels: true, ..Default::default() },
                ..Default::default()
            },
        )
        .unwrap();
        let px = rgba(&out.data);
        // Check region around (9, 9) -> ~90% across x & y in 256x256 image (y-down PNG).
        let mut green_near_micro = 0usize;
        for py in 18..36usize {
            for px_x in 220..238usize {
                let p = &px[(py * 256 + px_x) * 4..(py * 256 + px_x) * 4 + 4];
                if p[1] > 180 && p[0] < 80 {
                    green_near_micro += 1;
                }
            }
        }
        assert!(
            green_near_micro > 0,
            "shared multi-layer pass dropped isolated 1x1 micro geometry under {tier:?}"
        );
        // Overlapping labels on 1/0 (blue) and 9/0 (red) at (5, 5): 9/0 must paint on top.
        let mut red_text = 0usize;
        let mut blue_text = 0usize;
        for p in px.chunks_exact(4) {
            if p == [255, 0, 0, 255] {
                red_text += 1;
            } else if p == [0, 0, 255, 255] {
                blue_text += 1;
            }
        }
        assert!(red_text > 0 && blue_text == 0, "expected 9/0 label on top of 1/0 under {tier:?}");
    }

    // Direct library call render_design must report validate() error before non-D4 fallback message.
    let direct_err = render_design(
        &mut design,
        &RenderOptions {
            format: RenderFormat::Svg,
            precision: Precision::Hd,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        direct_err.to_string().contains("--precision requires PNG output without --depth"),
        "unexpected direct render_design error: {direct_err}"
    );
}
