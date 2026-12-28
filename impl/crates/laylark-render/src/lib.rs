//! CPU layout rendering for native applications. Input owners stay on their session thread.
#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::float_arithmetic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "display conversion to bounded device pixels and sRGB channels; see README"
)]

pub mod color;
mod overlay;
mod png;
mod preset;
mod scene;
pub mod style;
mod svg;
#[cfg(test)]
mod tests;
mod viewport;
use color::{Color, hex};
pub use laylark_record::Layer;
use laylark_record::{
    Bounds,
    display::{DisplayBlock, Encoding, Payload, Plane, Primitive},
};
use laylark_serve::{
    Design, GdsDesign, PhysicalScene, PublishRgba, RgbaEngines, RgbaRenderRequest,
    RgbaStreamSummary, Scene, ViewportTextReply, ViewportTextRequest,
};
use laylark_view::{
    budget::{Budget, Usage},
    session::*,
};
use scene::Geometry;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Result},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};
use style::{Names, Pass, Styles};
use viewport::View;
fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}
fn err(e: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{e:?}"))
}
fn ldstr(Layer(l, d): Layer) -> String {
    format!("{l}/{d}")
}
const MEMORY: u64 = 1 << 30;
fn budget<'a>() -> Result<Budget<'a>> {
    Budget::new(Usage { limit: MEMORY, ..Default::default() }, None).map_err(err)
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderFormat {
    #[default]
    Png,
    Svg,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Print,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    #[default]
    Stipple,
    Translucent,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    #[default]
    Exact,
    Fine,
    Hd,
    Light,
    Minimal,
}
impl Precision {
    pub(crate) fn precision_px(self) -> u8 {
        match self {
            Self::Exact => 0,
            Self::Fine => 1,
            Self::Hd => laylark_raster::planner::FILL_8,
            Self::Light => 16,
            Self::Minimal => 64,
        }
    }
    pub(crate) fn is_exact(self) -> bool {
        self == Self::Exact
    }
}
#[derive(Default, Clone, Debug)]
pub struct StyleSpec {
    pub file: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
    pub theme: Theme,
    pub preset: Preset,
    pub background: Option<String>,
}
#[derive(Default, Clone, Debug)]
pub struct Overlays {
    pub legend: bool,
    pub labels: bool,
    pub scale_bar: bool,
    pub grid: bool,
    pub axes: bool,
}
#[derive(Clone, Copy, Debug)]
pub enum Region {
    Dbu([i64; 4]),
    Um([f64; 4]),
}
#[derive(Clone, Copy, Debug)]
pub enum Padding {
    Fraction(f64),
    Um(f64),
}
#[derive(Clone, Debug)]
pub struct RenderOptions {
    pub format: RenderFormat,
    pub style: StyleSpec,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub scale: Option<f64>,
    pub dpr: u32,
    pub bbox: Option<Region>,
    pub pad: Padding,
    pub compression: u8,
    pub workers: usize,
    pub max_pixels: u64,
    pub max_shapes: usize,
    pub layers: Option<String>,
    pub hide_layers: Option<String>,
    pub depth: Option<u32>,
    pub cell: Option<String>,
    pub precision: Precision,
    pub overlays: Overlays,
}
impl RenderOptions {
    /// Check options that do not depend on the selected layout.
    pub fn validate(&self) -> Result<()> {
        if !(1..=4).contains(&self.dpr) {
            return Err(bad("--dpr must be 1..4"));
        }
        if self.compression > 9 {
            return Err(bad("--compression must be 0..9"));
        }
        if self.workers == 0 {
            return Err(bad("--workers must be positive"));
        }
        if self.width == Some(0) || self.height == Some(0) {
            return Err(bad("image dimensions must be positive"));
        }
        if self.scale.is_some_and(|n| !n.is_finite() || n <= 0.) {
            return Err(bad("--scale must be positive and finite"));
        }
        if self.width.is_some() && self.height.is_some() && self.scale.is_some() {
            return Err(bad("--scale conflicts with --width and --height together"));
        }
        let (Padding::Fraction(pad) | Padding::Um(pad)) = self.pad;
        if !pad.is_finite() || pad < 0. {
            return Err(bad("invalid padding"));
        }
        if let Some(bg) = self.style.background.as_deref().filter(|s| *s != "transparent") {
            color::parse(bg)?;
        }
        if !self.precision.is_exact() && (self.format != RenderFormat::Png || self.depth.is_some())
        {
            return Err(bad("--precision requires PNG output without --depth"));
        }
        Ok(())
    }
    pub fn set_scale(&mut self, s: &str) -> Result<()> {
        self.scale = Some(s.parse().map_err(|_| bad("invalid scale"))?);
        Ok(())
    }
    pub fn set_pad(&mut self, s: &str) -> Result<()> {
        let n = |s: &str| s.parse::<f64>().map_err(|_| bad("invalid padding"));
        self.pad = if let Some(x) = s.strip_suffix('%') {
            Padding::Fraction(n(x)? / 100.)
        } else if let Some(x) = s.strip_suffix("um") {
            Padding::Um(n(x)?)
        } else {
            Padding::Fraction(n(s)?)
        };
        Ok(())
    }
    pub fn set_bbox(&mut self, s: &str, dbu: bool) -> Result<()> {
        fn four<T: std::str::FromStr>(s: &str) -> Result<[T; 4]> {
            s.split(',')
                .map(|x| x.trim().parse().map_err(|_| bad("invalid bbox coordinate")))
                .collect::<Result<Vec<_>>>()?
                .try_into()
                .map_err(|_| bad("expected four bbox coordinates"))
        }
        if self.bbox.is_some() {
            return Err(bad("--bbox conflicts with --bbox-dbu"));
        }
        self.bbox = Some(if dbu { Region::Dbu(four(s)?) } else { Region::Um(four(s)?) });
        Ok(())
    }
}
impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            format: Default::default(),
            style: Default::default(),
            width: None,
            height: None,
            scale: None,
            dpr: 1,
            bbox: None,
            pad: Padding::Fraction(0.05),
            compression: 6,
            workers: std::thread::available_parallelism().map_or(1, usize::from).min(8),
            max_pixels: 67108864,
            max_shapes: 250000,
            layers: None,
            hide_layers: None,
            depth: None,
            cell: None,
            precision: Default::default(),
            overlays: Default::default(),
        }
    }
}
#[derive(Clone, Debug)]
pub struct LayerInfo {
    pub ld: Layer,
    pub name: String,
    pub color: Color,
    pub visible: bool,
    pub text: Option<Color>,
}
#[derive(Debug)]
pub struct RenderMetadata {
    pub format: RenderFormat,
    pub width: u32,
    pub plot_width: u32,
    pub height: u32,
    pub dpr: u32,
    pub bbox_um: [f64; 4],
    pub bbox_dbu: [i64; 4],
    pub dbu_m: f64,
    pub scale_px_per_um: f64,
    pub cell: String,
    pub preset: Preset,
    pub theme: Theme,
    pub precision: Precision,
    pub style_files: Vec<String>,
    pub layers: Vec<LayerInfo>,
    pub bytes: usize,
    pub elapsed_ms: u128,
}
impl RenderMetadata {
    pub fn json(&self, out: &Path) -> String {
        let q = |s: &str| laylark_serve::ArgumentJson::String(s.into()).encode().unwrap();
        let layers = self
            .layers
            .iter()
            .map(|l| {
                format!(
                    r#"{{"ld":[{},{}],"name":{},"color":{},"visible":{}}}"#,
                    l.ld.0,
                    l.ld.1,
                    q(&l.name),
                    q(&hex(l.color)),
                    l.visible
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let files = self.style_files.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
        let lower = |s: String| q(&s.to_lowercase());
        format!(
            r#"{{"type":"result","status":"ok","out":{},"format":{},"width":{},"plot_width":{},"height":{},"dpr":{},"bbox_um":{:?},"bbox_dbu":{:?},"dbu_m":{},"scale_px_per_um":{},"cell":{},"preset":{},"theme":{},"precision":{},"style_files":[{files}],"layers":[{layers}],"bytes":{},"elapsed_ms":{}}}"#,
            q(&out.to_string_lossy()),
            lower(format!("{:?}", self.format)),
            self.width,
            self.plot_width,
            self.height,
            self.dpr,
            self.bbox_um,
            self.bbox_dbu,
            self.dbu_m,
            self.scale_px_per_um,
            q(&self.cell),
            lower(format!("{:?}", self.preset)),
            lower(format!("{:?}", self.theme)),
            lower(format!("{:?}", self.precision)),
            self.bytes,
            self.elapsed_ms
        )
    }
}
#[derive(Debug)]
pub struct RenderOutput {
    pub data: Vec<u8>,
    pub metadata: RenderMetadata,
}
/// An already classified input. Callers opening an ordinary path can use [render_file].
pub enum RenderInput {
    Entry(PathBuf),
    Config(PathBuf),
    Document { base: PathBuf, bytes: Vec<u8> },
    Envelope { bytes: Vec<u8>, permissions: laylark_serve::envelope::EnvelopeOptions },
    Gds(PathBuf),
}

/// Native input permissions and render options for one independent export.
pub struct RenderRequest {
    pub input: RenderInput,
    pub design: laylark_serve::DesignOptions,
    pub options: RenderOptions,
}
impl RenderRequest {
    pub fn render(self) -> Result<RenderOutput> {
        let Self { input, design, mut options } = self;
        options.validate()?;
        let b = budget()?;
        let mut d = match input {
            RenderInput::Gds(path) => {
                options.style.workspace =
                    options.style.workspace.or_else(|| path.parent().map(Path::to_owned));
                let gds = laylark_serve::GdsOptions {
                    workers: Some(options.workers),
                    ..Default::default()
                };
                return render_gds(&mut GdsDesign::open_with_options(&b, path, gds)?, &options);
            }
            RenderInput::Entry(path) => Design::open(&b, path, design)?,
            RenderInput::Config(path) => Design::open_config(&b, path, design)?,
            RenderInput::Document { base, bytes } => {
                Design::open_document(&b, base, bytes, design)?
            }
            RenderInput::Envelope { bytes, permissions } => Design::from_prepared(
                &b,
                laylark_serve::PreparedDesign::open_envelope_bytes(&bytes, design, permissions)?,
            ),
        };
        render_design(&mut d, &options)
    }
}
/// Open a .lyk, E.5 JSON, offline workspace envelope or GDS and render it once.
pub fn render_file(path: &Path, options: &RenderOptions) -> Result<RenderOutput> {
    let path = path.to_owned();
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let input = match ext.as_str() {
        "gds" | "gdsii" | "gds2" => RenderInput::Gds(path),
        "json" => {
            let bytes = laylark_serve::envelope::read(&path)?;
            if laylark_serve::envelope::is_envelope_json(&bytes) {
                RenderInput::Envelope { bytes, permissions: Default::default() }
            } else {
                RenderInput::Config(path)
            }
        }
        _ => RenderInput::Entry(path),
    };
    RenderRequest { input, design: Default::default(), options: options.clone() }.render()
}
/// Export from a retained evaluation, using its physical projection and bound technology.
pub fn render_design(d: &mut Design<'_>, o: &RenderOptions) -> Result<RenderOutput> {
    let mut o = o.clone();
    o.style.workspace = o.style.workspace.or_else(|| d.workspace_root());
    let (names, tool) = scene::technology(d);
    render(d, d.scene_budget(), &o, names, tool)
}
/// Export a read-only GDS scene. Set the cell option to choose a structure.
pub fn render_gds(d: &mut GdsDesign<'_>, o: &RenderOptions) -> Result<RenderOutput> {
    render(d, d.scene_budget(), o, Names::new(), None)
}
trait Source: Scene {
    fn physical(&mut self) -> Result<PhysicalScene<'_>>;
    fn render_v2_rgba(
        &mut self,
        engines: &RgbaEngines,
        request: &RgbaRenderRequest,
        workers: usize,
        publish: &PublishRgba<'_>,
    ) -> Result<RgbaStreamSummary>;
    fn viewport_texts(&mut self, request: &ViewportTextRequest) -> Result<ViewportTextReply>;
}
macro_rules! source {
    ($t:ident,$f:expr) => {
        impl Source for $t<'_> {
            fn physical(&mut self) -> Result<PhysicalScene<'_>> {
                ($f)(self.physical_scene())
            }
            fn render_v2_rgba(
                &mut self,
                engines: &RgbaEngines,
                request: &RgbaRenderRequest,
                workers: usize,
                publish: &PublishRgba<'_>,
            ) -> Result<RgbaStreamSummary> {
                $t::render_rgba(
                    self,
                    engines,
                    request,
                    MEMORY,
                    workers,
                    &AtomicBool::new(false),
                    publish,
                )
            }
            fn viewport_texts(
                &mut self,
                request: &ViewportTextRequest,
            ) -> Result<ViewportTextReply> {
                $t::viewport_texts(self, request, &AtomicBool::new(false))
            }
        }
    };
}
source!(Design, |r: laylark_view::Result<_>| r.map_err(err));
source!(GdsDesign, Ok);

#[cfg(test)]
std::thread_local! {
    static LAST_RENDER_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn drawable_legend_layers(o: &RenderOptions, styles: &Styles) -> BTreeSet<Layer> {
    let mut set = BTreeSet::new();
    for l in &styles.layers {
        if !l.visible {
            continue;
        }
        let has_shape_ink = styles.passes.iter().any(|p| {
            p.layers.contains(&l.ld)
                && ((p.fill.is_some() && p.opacity > 0.) || p.frame.is_some() || p.cross.is_some())
        });
        let has_label_ink = o.overlays.labels && l.text.is_some();
        if has_shape_ink || has_label_ink {
            set.insert(l.ld);
        }
    }
    set
}

fn predict_legend_width(
    layout: &PhysicalScene<'_>,
    root: u32,
    o: &RenderOptions,
    unit: f64,
    bounds: Bounds,
    styles: &Styles,
) -> Result<u32> {
    if !o.overlays.legend {
        return Ok(0);
    }
    let candidates = drawable_legend_layers(o, styles);
    let width_for = |set: &BTreeSet<Layer>| {
        overlay::legend_width(styles.layers.iter().filter(|l| set.contains(&l.ld)), o.dpr)
    };
    let upper = width_for(&candidates);
    if candidates.is_empty() {
        return Ok(upper);
    }
    let probe_v = View::new(o, unit, bounds, upper)?;
    let vis1 = scene::predict_visible_layers(layout, root, &probe_v, o, styles, &candidates)?;
    let w1 = width_for(&vis1);
    if w1 < probe_v.w - probe_v.plot {
        let compact_v = View::new(o, unit, bounds, w1)?;
        let vis2 = scene::predict_visible_layers(layout, root, &compact_v, o, styles, &candidates)?;
        let w2 = width_for(&vis2);
        if w2 <= w1 {
            return Ok(w1);
        }
    }
    Ok(upper)
}

fn render(
    d: &mut impl Source,
    b: &Budget<'_>,
    o: &RenderOptions,
    mut names: Names,
    tool: Option<(String, Vec<u8>)>,
) -> Result<RenderOutput> {
    o.validate()?;
    let start = Instant::now();
    let unit = scene::unit(d)?;
    let layout = d.physical()?;
    let (root, cell, bounds) = scene::select(&layout, o.cell.as_deref(), o.bbox.is_some())?;
    let graph = layout.graph();
    // When `--cell` selects a specific cell inside a library whose global stats report
    // non-D4 or fractional transforms (possibly in unrelated cells), keep the scoped
    // renderer so clean subcells are not blocked by whole-library V2 checks.
    let use_v2_png = o.format == RenderFormat::Png
        && o.depth.is_none()
        && (o.cell.is_none() || (layout.0.stats.non_d4 == 0 && layout.0.stats.fractional == 0));
    if !use_v2_png && !o.precision.is_exact() {
        return Err(bad(
            "--precision requires V2 PNG rendering (unsupported non-D4 or fractional transform in library)",
        ));
    }
    let words = graph.node(root).unwrap().layer_words;
    let names = graph
        .layers()
        .iter()
        .enumerate()
        .filter(|(i, _)| words.get(i / 64).is_some_and(|word| word & (1u64 << (i % 64)) != 0))
        .map(|(_, ld)| (*ld, names.remove(ld).unwrap_or_default()))
        .collect();
    let mut styles = style::resolve(&o.style, &names, tool)?;
    filter(o, &names, &mut styles)?;
    let legend = predict_legend_width(&layout, root, o, unit, bounds, &styles)?;
    let mut passes_drawn = 0usize;
    let mut draw = |v: &View| {
        passes_drawn += 1;
        let geo = if !use_v2_png || o.format == RenderFormat::Svg {
            let mut geo = Geometry::plan(&d.physical()?, root, v, o, &styles)?;
            geo.load(b, d, v, o)?;
            geo
        } else {
            Geometry::default()
        };
        match o.format {
            RenderFormat::Png => png::draw(d, root, v, o, &styles, &geo, use_v2_png),
            RenderFormat::Svg => svg::draw(v, o, &styles, &geo),
        }
    };
    let mut v = View::new(o, unit, bounds, legend)?;
    let (mut data, required) = draw(&v)?;
    // Fallback safety net if actual inked layers shrink further (e.g. sparse stipple
    // missing every pixel of a layer) or widen beyond the predicted gutter (e.g. thick
    // halo bleeding into the viewport). Normally bypassed by `predict_legend_width`.
    let current_gutter = v.w - v.plot;
    let max_gutter = if o.scale.is_some() && o.width.is_none() { v.plot / 3 } else { v.w / 3 };
    if required < current_gutter {
        let compact = View::new(o, unit, bounds, required)?;
        let (candidate, needed) = draw(&compact)?;
        if needed <= required {
            v = compact;
            data = candidate;
        }
    } else if required.min(max_gutter) > current_gutter {
        let widened = View::new(o, unit, bounds, required)?;
        let (candidate, _) = draw(&widened)?;
        v = widened;
        data = candidate;
    }
    #[cfg(test)]
    LAST_RENDER_PASSES.with(|cell| cell.set(passes_drawn));
    let _ = passes_drawn;
    let metadata = RenderMetadata {
        format: o.format,
        width: v.w,
        plot_width: v.plot,
        height: v.h,
        dpr: o.dpr,
        bbox_um: v.bounds.map(|n| n as f64 * unit),
        bbox_dbu: v.bounds,
        dbu_m: unit * 1e-6,
        scale_px_per_um: v.scale / unit,
        cell,
        preset: o.style.preset,
        theme: o.style.theme,
        precision: o.precision,
        style_files: styles.files,
        layers: styles.layers,
        bytes: data.len(),
        elapsed_ms: start.elapsed().as_millis(),
    };
    Ok(RenderOutput { data, metadata })
}
fn filter(o: &RenderOptions, names: &Names, s: &mut Styles) -> Result<()> {
    for (spec, show) in [(&o.layers, true), (&o.hide_layers, false)] {
        let Some(spec) = spec else { continue };
        let mut selected = BTreeSet::new();
        for key in spec.split(',').map(str::trim) {
            let (a, b) = key.split_once('/').unwrap_or((key, "0"));
            let ld = a.parse::<u16>().ok();
            if key.is_empty() || ld.is_some() && b != "*" && b.parse::<u16>().is_err() {
                return Err(bad(format!("bad layer specification {key}")));
            }
            for l in &s.layers {
                if l.name == key
                    || names[&l.ld].iter().any(|n| n == key)
                    || ld == Some(l.ld.0) && (b == "*" || b.parse() == Ok(l.ld.1))
                {
                    selected.insert(l.ld);
                }
            }
        }
        for l in &mut s.layers {
            l.visible &= selected.contains(&l.ld) == show;
        }
    }
    for p in &mut s.passes {
        p.layers.retain(|ld| s.layers.iter().any(|l| l.ld == *ld && l.visible))
    }
    s.passes.retain(|p| p.visible && p.shapes && !p.layers.is_empty());
    Ok(())
}

#[cfg(test)]
mod spilled_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn spilled_design_exports_png_and_svg() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("laylark-render-spilled-{}-{nanos}", std::process::id()));
        let spill_dir = dir.join("spill");
        std::fs::create_dir_all(&spill_dir).unwrap();
        let entry = dir.join("main.lyk");
        std::fs::write(
            &entry,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="grid", tech=T)
def grid():
    for i in range(4000):
        x = (i % 80) * 10
        y = (i // 80) * 10
        place(box((x, y), (x + 5, y + 5)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(grid())
"#,
        )
        .unwrap();

        let spill = laylark_serve::SpillConfig {
            memory_threshold_bytes: 16 * 1024,
            max_disk_bytes: 16 << 20,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 128 * 1024,
            dir: Some(spill_dir.clone()),
        };
        let b = budget().unwrap();
        let mut design = Design::open(
            &b,
            entry,
            laylark_serve::DesignOptions { spill: Some(spill), ..Default::default() },
        )
        .unwrap();
        assert!(design.is_sidecar_spilled());

        let png_opts =
            RenderOptions { format: RenderFormat::Png, width: Some(128), ..Default::default() };
        let png = render_design(&mut design, &png_opts).unwrap();
        assert!(png.data.starts_with(b"\x89PNG\r\n\x1a\n"));

        let svg_opts =
            RenderOptions { format: RenderFormat::Svg, width: Some(128), ..Default::default() };
        let svg = render_design(&mut design, &svg_opts).unwrap();
        let svg_text = std::str::from_utf8(&svg.data).unwrap();
        assert!(svg_text.contains("<svg") && svg_text.contains("</svg>"));

        drop(design);
        assert_eq!(std::fs::read_dir(&spill_dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
