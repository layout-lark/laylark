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
