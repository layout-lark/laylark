//! Cooperative streaming `render_rgba` and `viewport_texts` over the shared `laylark-raster` core.
#![allow(
    clippy::float_arithmetic,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use super::*;
use crate::evaluation::scene::{PackedLayerSource, PackedTextSource};
use laylark_raster::{
    Budget, Error, Layer,
    rgba::{CellFrameStyle, Fill, ResolvedPass, StyleSnapshot},
    rgba_direct::{
        EngineMode, ROWS, RgbaRenderRequest, RgbaStage, center_order, plan, render_band_direct,
    },
    viewport_texts::{ViewportTextReply, ViewportTextRequest, query_viewport_texts},
};
use laylark_record::Bounds;
use laylark_view::{
    budget::Class,
    query::{CellDisplay, ObjectFilter},
    session::{Ratio, control},
};
use port::{Call, next, reply};
use request::{field, op};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::atomic::{AtomicBool, Ordering},
};

fn lut(c: [u8; 3], a: f64) -> Fill {
    Fill::new(c, a.to_bits(), |src, dst| {
        (a * f64::from(src) + (1.0 - a) * f64::from(dst)).round() as u8
    })
}

fn as_object(j: &Json) -> Result<&BTreeMap<String, Json>> {
    match j {
        Json::Object(m) => Ok(m),
        _ => Err(Failure::Invalid),
    }
}

fn as_array(j: &Json) -> Result<&[Json]> {
    match j {
        Json::Array(a) => Ok(a),
        _ => Err(Failure::Invalid),
    }
}

fn as_str(j: &Json) -> Result<&str> {
    match j {
        Json::String(s) => Ok(s),
        _ => Err(Failure::Invalid),
    }
}

fn as_bool(j: &Json) -> Result<bool> {
    match j {
        Json::Bool(b) => Ok(*b),
        _ => Err(Failure::Invalid),
    }
}

fn as_u8(j: &Json) -> Result<u8> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}

fn as_u16(j: &Json) -> Result<u16> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}

fn as_u32(j: &Json) -> Result<u32> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}

fn as_i32(j: &Json) -> Result<i32> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}

fn as_u64_flex(j: &Json) -> Result<u64> {
    match j {
        Json::Number(s) | Json::String(s) => s.parse().map_err(|_| Failure::Invalid),
        _ => Err(Failure::Invalid),
    }
}

fn as_i64_flex(j: &Json) -> Result<i64> {
    match j {
        Json::Number(s) | Json::String(s) => s.parse().map_err(|_| Failure::Invalid),
        _ => Err(Failure::Invalid),
    }
}

fn as_usize(j: &Json) -> Result<usize> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    s.parse().map_err(|_| Failure::Invalid)
}

fn as_f64(j: &Json) -> Result<f64> {
    let Json::Number(s) = j else { return Err(Failure::Invalid) };
    let v: f64 = s.parse().map_err(|_| Failure::Invalid)?;
    if v.is_finite() { Ok(v) } else { Err(Failure::Invalid) }
}

fn as_rgb(j: &Json) -> Result<[u8; 3]> {
    let [r, g, b] = as_array(j)? else { return Err(Failure::Invalid) };
    Ok([as_u8(r)?, as_u8(g)?, as_u8(b)?])
}

fn as_opt_rgb(j: &Json) -> Result<Option<[u8; 3]>> {
    match j {
        Json::Null => Ok(None),
        other => Ok(Some(as_rgb(other)?)),
    }
}

fn as_layer(j: &Json) -> Result<Layer> {
    let [l, d] = as_array(j)? else { return Err(Failure::Invalid) };
    Ok(Layer(as_u16(l)?, as_u16(d)?))
}

fn parse_cell_display(s: &str) -> Result<CellDisplay> {
    match s {
        "full" => Ok(CellDisplay::Full),
        "frame" => Ok(CellDisplay::Frame),
        "hide" => Ok(CellDisplay::Hide),
        _ => Err(Failure::Invalid),
    }
}

fn parse_object_filter(j: &Json) -> Result<ObjectFilter> {
    let m = as_object(j)?;
    let mut out = ObjectFilter::default();
    for (k, v) in m {
        match k.as_str() {
            "shapes" => out.shapes = as_bool(v)?,
            "text" => out.text = as_bool(v)?,
            "pins" => out.pins = as_bool(v)?,
            "cells" => out.cells = parse_cell_display(as_str(v)?)?,
            "externalGds" => out.external_gds = parse_cell_display(as_str(v)?)?,
            _ => return Err(Failure::Invalid),
        }
    }
    Ok(out)
}

fn parse_cell_frames(j: &Json) -> Result<CellFrameStyle> {
    let m = as_object(j)?;
    let mut cell_stroke = None;
    let mut cell_fill = None;
    let mut cell_fill_opacity = 0.0_f64;
    let mut ext_stroke = None;
    let mut ext_fill = None;
    let mut ext_fill_opacity = 0.0_f64;
    let mut visible_layers = Vec::new();
    for (k, v) in m {
        match k.as_str() {
            "cellStroke" => cell_stroke = Some(as_rgb(v)?),
            "cellFill" => cell_fill = as_opt_rgb(v)?,
            "cellFillOpacity" => cell_fill_opacity = as_f64(v)?,
            "extStroke" => ext_stroke = Some(as_rgb(v)?),
            "extFill" => ext_fill = as_opt_rgb(v)?,
            "extFillOpacity" => ext_fill_opacity = as_f64(v)?,
            "dash" => {
                // Validate run lengths even though cell frames are always solid (matches Desktop).
                for run in as_array(v)? {
                    let _ = as_u32(run)?;
                }
            }
            "visibleLayers" => {
                for row in as_array(v)? {
                    visible_layers.push(as_layer(row)?);
                }
            }
            _ => return Err(Failure::Invalid),
        }
    }
    let cell_stroke = cell_stroke.ok_or(Failure::Invalid)?;
    let ext_stroke = ext_stroke.ok_or(Failure::Invalid)?;
    let cell_fill =
        cell_fill.filter(|_| cell_fill_opacity > 0.0).map(|c| lut(c, cell_fill_opacity.min(1.0)));
    let ext_fill =
        ext_fill.filter(|_| ext_fill_opacity > 0.0).map(|c| lut(c, ext_fill_opacity.min(1.0)));
    Ok(CellFrameStyle {
        cell_stroke,
        cell_fill,
        ext_stroke,
        ext_fill,
        dash: Vec::new(),
        visible_layers,
    })
}

fn parse_pass(j: &Json) -> Result<ResolvedPass> {
    let m = as_object(j)?;
    let layers = as_array(m.get("layers").ok_or(Failure::Invalid)?)?
        .iter()
        .map(as_layer)
        .collect::<Result<Vec<_>>>()?;
    let fill_rgb = m.get("fill").map_or(Ok(None), as_opt_rgb)?;
    let frame = m.get("frame").map_or(Ok(None), as_opt_rgb)?;
    let cross = m.get("cross").map_or(Ok(None), as_opt_rgb)?;
    let text = m.get("text").map_or(Ok(None), as_opt_rgb)?;
    let bits = |s: &str| s.bytes().map(|v| v == b'*').collect::<Vec<bool>>();
    let pattern = as_array(m.get("pattern").ok_or(Failure::Invalid)?)?
        .iter()
        .map(|row| Ok(bits(as_str(row)?)))
        .collect::<Result<Vec<_>>>()?;
    let dash = bits(as_str(m.get("dash").ok_or(Failure::Invalid)?)?);
    let dash_scale = as_bool(m.get("dashScale").ok_or(Failure::Invalid)?)?;
    let width = as_u16(m.get("width").ok_or(Failure::Invalid)?)?;
    let opacity = as_f64(m.get("opacity").ok_or(Failure::Invalid)?)?;
    Ok(ResolvedPass {
        layers,
        fill: fill_rgb.filter(|_| opacity > 0.0).map(|c| lut(c, opacity.min(1.0))),
        frame,
        cross,
        text,
        pattern,
        dash,
        dash_scale,
        width,
    })
}

fn check_optional_revision(m: &BTreeMap<String, Json>, current_revision: u64) -> Result<()> {
    if let Some(rev) = m.get("revision") {
        let supplied = match rev {
            Json::String(_) | Json::Number(_) => {
                control::unsigned(rev).or_else(|_| as_u64_flex(rev))?
            }
            _ => return Err(Failure::Invalid),
        };
        if supplied != current_revision {
            return Err(Failure::Stale);
        }
    }
    Ok(())
}

fn parse_rgba_request(j: &Json, current_revision: u64) -> Result<RgbaRenderRequest> {
    let m = as_object(j)?;
    check_optional_revision(m, current_revision)?;
    let root = match m.get("root") {
        None | Some(Json::Null) => None,
        Some(v) => Some(as_u32(v)?),
    };
    let max_depth = match m.get("maxDepth") {
        None | Some(Json::Null) => None,
        Some(v) => Some(as_u32(v)?),
    };
    let generation = as_str(m.get("generation").ok_or(Failure::Invalid)?)?.to_owned();
    let token = as_u64_flex(m.get("token").ok_or(Failure::Invalid)?)?;
    let attempt = as_u32(m.get("attempt").ok_or(Failure::Invalid)?)?;
    let [d_num, d_den] = as_array(m.get("dbuPerPx").ok_or(Failure::Invalid)?)? else {
        return Err(Failure::Invalid);
    };
    let dbu_per_px = Ratio { num: as_i64_flex(d_num)?, den: as_u32(d_den)? };
    let [ax, ay] = as_array(m.get("anchorDbu").ok_or(Failure::Invalid)?)? else {
        return Err(Failure::Invalid);
    };
    let anchor_dbu = [as_i64_flex(ax)?, as_i64_flex(ay)?];
    let [wx, wy] = as_array(m.get("anchorWorldPx").ok_or(Failure::Invalid)?)? else {
        return Err(Failure::Invalid);
    };
    let anchor_world_px = [as_i64_flex(wx)?, as_i64_flex(wy)?];
    let [rx0, ry0, rx1, ry1] = as_array(m.get("rectRelPx").ok_or(Failure::Invalid)?)? else {
        return Err(Failure::Invalid);
    };
    let rect_rel_px = [as_i32(rx0)?, as_i32(ry0)?, as_i32(rx1)?, as_i32(ry1)?];
    let ks = as_u32(m.get("ks").ok_or(Failure::Invalid)?)?;
    let precision_px = as_u8(m.get("precisionPx").ok_or(Failure::Invalid)?)?;
    let stage = match as_str(m.get("stage").ok_or(Failure::Invalid)?)? {
        "center" => RgbaStage::Center,
        "surround" => RgbaStage::Surround,
        _ => return Err(Failure::Invalid),
    };
    let engine_mode = match as_str(m.get("engineMode").ok_or(Failure::Invalid)?)? {
        "direct" => EngineMode::Direct,
        "cached" => EngineMode::Cached,
        "auto" => EngineMode::Auto,
        _ => return Err(Failure::Invalid),
    };
    let style_revision = as_u64_flex(m.get("styleRevision").ok_or(Failure::Invalid)?)?;
    let background = as_rgb(m.get("background").ok_or(Failure::Invalid)?)?;
    let object_filter = match m.get("objectFilter") {
        None | Some(Json::Null) => ObjectFilter::default(),
        Some(v) => parse_object_filter(v)?,
    };
    let cell_frames = match m.get("cellFrames") {
        None | Some(Json::Null) => None,
        Some(v) => Some(parse_cell_frames(v)?),
    };
    let passes = as_array(m.get("passes").ok_or(Failure::Invalid)?)?
        .iter()
        .map(parse_pass)
        .collect::<Result<Vec<_>>>()?;
    Ok(RgbaRenderRequest {
        root,
        max_depth,
        generation,
        token,
        attempt,
        dbu_per_px,
        anchor_dbu,
        anchor_world_px,
        rect_rel_px,
        ks,
        precision_px,
        stage,
        engine_mode,
        exact_strict: false,
        viewport_override: None,
        object_filter,
        style: StyleSnapshot {
            style_revision,
            background,
            // Match Desktop RGBA: text labels and <4px crosses render on #overlay via viewport_texts.
            draw_text_origins: false,
            passes,
            cell_frames,
            ..Default::default()
        },
    })
}

fn parse_viewport_texts_request(j: &Json, current_revision: u64) -> Result<ViewportTextRequest> {
    let m = as_object(j)?;
    check_optional_revision(m, current_revision)?;
    for k in m.keys() {
        match k.as_str() {
            "op"
            | "revision"
            | "root"
            | "maxDepth"
            | "window"
            | "layers"
            | "objectFilter"
            | "limit"
            | "minHeightDbu"
            | "defaultTextHeightDbu"
            | "fixedPxLayers"
            | "layerDefaultHeightDbu" => {}
            _ => return Err(Failure::Invalid),
        }
    }
    let root = match m.get("root") {
        None | Some(Json::Null) => None,
        Some(v) => Some(as_u32(v)?),
    };
    let max_depth = match m.get("maxDepth") {
        None | Some(Json::Null) => None,
        Some(v) => Some(as_u32(v)?),
    };
    let [w0, w1, w2, w3] = as_array(m.get("window").ok_or(Failure::Invalid)?)? else {
        return Err(Failure::Invalid);
    };
    let window = Bounds {
        min: [as_i64_flex(w0)?, as_i64_flex(w1)?],
        max: [as_i64_flex(w2)?, as_i64_flex(w3)?],
    };
    let layers = as_array(m.get("layers").ok_or(Failure::Invalid)?)?
        .iter()
        .map(as_layer)
        .collect::<Result<Vec<_>>>()?;
    let object_filter = match m.get("objectFilter") {
        None | Some(Json::Null) => ObjectFilter::default(),
        Some(v) => parse_object_filter(v)?,
    };
    let limit = match m.get("limit") {
        None | Some(Json::Null) => 2000,
        Some(v) => as_usize(v)?,
    };
    let min_height_dbu = match m.get("minHeightDbu") {
        None | Some(Json::Null) => None,
        Some(v) => {
            let h = as_f64(v)?;
            (h > 0.0).then_some(h)
        }
    };
    let default_text_height_dbu = match m.get("defaultTextHeightDbu") {
        None | Some(Json::Null) => None,
        Some(v) => {
            let h = as_f64(v)?;
            (h > 0.0).then_some(h)
        }
    };
    let fixed_px_layers = match m.get("fixedPxLayers") {
        None | Some(Json::Null) => Vec::new(),
        Some(v) => as_array(v)?.iter().map(as_layer).collect::<Result<Vec<_>>>()?,
    };
    let layer_default_height_dbu = match m.get("layerDefaultHeightDbu") {
        None | Some(Json::Null) => Vec::new(),
        Some(v) => {
            let mut pairs = Vec::new();
            for row in as_array(v)? {
                let [layer_j, h_j] = as_array(row)? else { return Err(Failure::Invalid) };
                let layer = as_layer(layer_j)?;
                let h = as_f64(h_j)?;
                if h > 0.0 {
                    pairs.push((layer, h));
                }
            }
            pairs
        }
    };
    Ok(ViewportTextRequest {
        root,
        max_depth,
        window,
        layers,
        object_filter,
        limit,
        min_height_dbu,
        default_text_height_dbu,
        fixed_px_layers,
        layer_default_height_dbu,
    })
}

fn write_json_str(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\x08' => out.push_str(r#"\b"#),
            '\x0c' => out.push_str(r#"\f"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

fn write_json_f64(out: &mut String, v: f64) {
    if !v.is_finite() || v == 0.0 {
        out.push('0');
    } else {
        let _ = write!(out, "{v}");
    }
}

fn format_rgba_done(
    cancelled: bool,
    unsupported: bool,
    degraded: &BTreeSet<Layer>,
    folded_count: u64,
) -> String {
    let mut out = String::with_capacity(192);
    let _ = write!(
        out,
        r#"{{"op":"rgba_done","summary":{{"cancelled":{cancelled},"unsupported":{unsupported},"degradedLayers":["#
    );
    for (i, Layer(l, d)) in degraded.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        let _ = write!(out, "[{l},{d}]");
    }
    let _ = write!(
        out,
        r#"],"activeEngine":"direct","maskCacheBytes":0,"foldedCount":{folded_count},"elapsedMs":0}}}}"#
    );
    out
}

fn format_rgba_patch(
    token: u64,
    generation: &str,
    attempt: u32,
    rect: [i32; 4],
    progress_done: u32,
    progress_total: u32,
) -> String {
    let mut out = String::with_capacity(160 + generation.len());
    let _ = write!(out, r#"{{"op":"rgba_patch","kind":"final","token":{token},"generation":"#);
    write_json_str(&mut out, generation);
    let _ = write!(
        out,
        r#","attempt":{attempt},"rect":[{},{},{},{}],"progressDone":{progress_done},"progressTotal":{progress_total},"codec":0}}"#,
        rect[0], rect[1], rect[2], rect[3]
    );
    out
}

fn encode_viewport_texts(reply: &ViewportTextReply) -> Result<Vec<u8>> {
    let mut out = String::new();
    out.push_str(r#"{"items":["#);
    for (i, it) in reply.items.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"{{"root":{},"node":{},"ordinal":"{}","layer":[{},{}],"text":"#,
            it.root, it.node, it.ordinal, it.layer.0, it.layer.1
        );
        write_json_str(&mut out, &it.text);
        let _ = write!(out, r#","local":[{},{}],"world":["#, it.local[0], it.local[1]);
        write_json_f64(&mut out, it.world[0]);
        out.push(',');
        write_json_f64(&mut out, it.world[1]);
        out.push_str(r#"],"m":["#);
        for (j, &val) in it.matrix.iter().enumerate() {
            if j != 0 {
                out.push(',');
            }
            write_json_f64(&mut out, val);
        }
        out.push(']');
        if let Some(a) = &it.attrs {
            out.push_str(r#","attrs":{"#);
            let mut need_comma = false;
            if let Some(mag) = a.mag
                && mag.is_finite()
            {
                out.push_str(r#""mag":"#);
                write_json_f64(&mut out, mag);
                need_comma = true;
            }
            if need_comma {
                out.push(',');
            }
            out.push_str(r#""angle":"#);
            write_json_f64(&mut out, a.angle.unwrap_or(0.0));
            if let Some(pres) = a.presentation {
                let _ = write!(out, r#","presentation":{pres}"#);
            }
            let _ = write!(
                out,
                r#","reflect":{},"absMag":{},"absAngle":{}}}"#,
                a.reflect, a.abs_mag, a.abs_angle
            );
        }
        out.push_str(r#","path":["#);
        for (j, st) in it.path.iter().enumerate() {
            if j != 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                r#"{{"owner":{},"child":{},"element":"{}","place_seq":"#,
                st.owner, st.child, st.element
            );
            match st.place_seq {
                Some(v) => {
                    let _ = write!(out, r#""{v}""#);
                }
                None => out.push_str("null"),
            }
            out.push_str(r#","flatten_copy":"#);
            match st.flatten_copy {
                Some(v) => {
                    let _ = write!(out, r#""{v}""#);
                }
                None => out.push_str("null"),
            }
            let kind = if st.col.is_some() { "AREF" } else { "SREF" };
            let _ = write!(out, r#","kind":"{kind}""#);
            if let Some(col) = st.col {
                let _ = write!(out, r#","col":{col}"#);
            }
            if let Some(row) = st.row {
                let _ = write!(out, r#","row":{row}"#);
            }
            out.push('}');
        }
        out.push_str("]}");
    }
    let _ = write!(out, r#"],"truncated":{}}}"#, reply.truncated);
    Ok(out.into_bytes())
}

pub(super) async fn render_rgba<'a>(
    b: &'a Budget<'a>,
    revision: u64,
    saved: &mut Option<evaluation::Snapshot<'a>>,
    j: Json,
) -> Result<()> {
    let req = parse_rgba_request(&j, revision)?;
    let [_, height] = req.dimensions().map_err(|_| Failure::Invalid)?;
    let snapshot = saved.as_mut().ok_or(Failure::Stale)?;
    let (scene, sidecar) = snapshot.ensure_scene(b)?;
    if scene.stats.non_d4 != 0 || scene.stats.fractional != 0 {
        reply(format_rgba_done(false, true, &BTreeSet::new(), 0));
        return Ok(());
    }
    let cancel = AtomicBool::new(false);
    let view = req.viewport();
    let avail = b.usage().limit.saturating_sub(b.managed_bytes());
    let candidate = if avail >= (1 << 20) {
        laylark_raster::rgba_direct::SharedLeaves::for_budget(avail.min(32 << 20))
    } else {
        laylark_raster::rgba_direct::SharedLeaves::new(0)
    };
    let (_leaves_lease, leaves) = if candidate.total_cap() > 0 {
        match b.reserve(Class::Scratch, candidate.total_cap() as u64) {
            Ok(lease) => (Some(lease), candidate),
            Err(_) => (None, laylark_raster::rgba_direct::SharedLeaves::new(0)),
        }
    } else {
        (None, laylark_raster::rgba_direct::SharedLeaves::new(0))
    };
    let eff_filter = req.effective_filter(&scene.graph);
    let unified_max_halo = laylark_raster::stamp::stamp_max_halo(
        &req.style.passes,
        eff_filter,
        req.style.draw_text_origins,
        req.ks,
    );
    let stamp_avail = b.usage().limit.saturating_sub(b.managed_bytes());
    let candidate_stamps = if !req.exact_strict
        && req.precision_px >= 2
        && eff_filter.shapes
        && unified_max_halo.is_some()
        && stamp_avail >= (8 << 20)
    {
        laylark_raster::SharedStamps::for_budget(
            stamp_avail.min(32 << 20),
            stamp_avail.min(32 << 20),
        )
    } else {
        laylark_raster::SharedStamps::new(0)
    };
    let (_stamps_lease, stamps) = if candidate_stamps.total_cap() > 0 {
        match b.reserve(Class::Scratch, candidate_stamps.total_cap() as u64) {
            Ok(lease) => (Some(lease), candidate_stamps),
            Err(_) => (None, laylark_raster::SharedStamps::new(0)),
        }
    } else {
        (None, laylark_raster::SharedStamps::new(0))
    };
    let stamp_eligible = if stamps.enabled()
        && let Some(max_halo) = unified_max_halo
    {
        let inv = crate::evaluation::scene::PackedInventory { scene };
        laylark_raster::stamp::compute_stamp_eligible(
            &scene.graph,
            &scene.cells,
            &scene.stats,
            &inv,
            req.roots(&scene.graph),
            view,
            req.precision_px,
            req.ks,
            req.exact_strict,
            req.max_depth,
            eff_filter,
            !scene.index.provenance.is_empty(),
            max_halo,
        )
    } else {
        Vec::new()
    };
    let src =
        PackedLayerSource { scene, sidecar, view, cancel: &cancel, leaves, stamps, stamp_eligible };
    let passes = match plan(&src, &req) {
        Ok(p) => p,
        Err(Error::Unsupported { .. }) => {
            reply(format_rgba_done(false, true, &BTreeSet::new(), 0));
            return Ok(());
        }
        Err(e) => return Err(Failure::from(e)),
    };
    let cell_frames = req.resolved_cell_frames(&scene.graph);
    let band_count = height.div_ceil(ROWS);
    let order = center_order(band_count);
    let mut degraded = BTreeSet::new();
    let mut folded_count = 0u64;
    let mut cancelled = false;
    let mut unsupported = false;

    for (idx, &band) in order.iter().enumerate() {
        let rendered = render_band_direct(
            &src,
            &req,
            &passes,
            cell_frames.as_ref(),
            b,
            band,
            &mut degraded,
            &mut folded_count,
        );
        let (rect, pixels) = match rendered {
            Ok(band_out) => band_out,
            Err(Error::Unsupported { .. }) => {
                unsupported = true;
                break;
            }
            Err(Error::Stale) if cancel.load(Ordering::Relaxed) => {
                cancelled = true;
                break;
            }
            Err(e) => return Err(Failure::from(e)),
        };
        let progress_done = ((idx as u64 + 1) * 1_000_000 / band_count.max(1) as u64) as u32;
        let control = format_rgba_patch(
            req.token,
            &req.generation,
            req.attempt,
            rect,
            progress_done,
            1_000_000,
        );
        port::send_rgba_patch(&control, &pixels)?;
        drop(pixels);

        // Cooperatively yield to the host after every band; accept Poll or matching cancel_rgba.
        loop {
            match next().await {
                Call::Poll => break,
                Call::Request(cj, cdata)
                    if cdata.len == 0 && op(&cj).ok() == Some("cancel_rgba") =>
                {
                    match field(&cj, "token").and_then(as_u64_flex) {
                        Ok(tok) if tok == req.token => {
                            cancelled = true;
                            cancel.store(true, Ordering::Relaxed);
                            break;
                        }
                        Ok(_) => port::set_error(Some(Failure::Stale)),
                        Err(e) => port::set_error(Some(e)),
                    }
                }
                _ => port::set_error(Some(Failure::Busy)),
            }
        }
        if cancelled {
            break;
        }
    }

    reply(format_rgba_done(cancelled, unsupported, &degraded, folded_count));
    Ok(())
}

pub(super) async fn viewport_texts<'a>(
    b: &'a Budget<'a>,
    revision: u64,
    saved: &mut Option<evaluation::Snapshot<'a>>,
    j: Json,
) -> Result<()> {
    let req = parse_viewport_texts_request(&j, revision)?;
    let snapshot = saved.as_mut().ok_or(Failure::Stale)?;
    let (scene, sidecar) = snapshot.ensure_scene(b)?;
    let src = PackedTextSource { scene, sidecar };
    let cancel = AtomicBool::new(false);
    let result = query_viewport_texts(&src, &req, scene.dbu_um, &cancel).map_err(Failure::from)?;
    let bytes = encode_viewport_texts(&result)?;
    let _lease = b.reserve(Class::Transfer, bytes.len() as u64).map_err(Failure::from)?;
    port::product("viewport_texts", revision, &bytes).await
}
