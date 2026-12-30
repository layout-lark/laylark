//! One IPC consumer per request. Workers own disjoint 64-row bands and
//! never wait for the webview. Sequence counters prevent torn previews.
use crate::core_thread::Core;
use laylark_record::Layer;
use laylark_serve::{
    CellDisplay, CellFrameStyle, EngineMode, Fill, ObjectFilter, Ratio, ResolvedPass, RgbaPatch,
    RgbaRenderRequest, RgbaStage, StyleSnapshot,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{
    State,
    ipc::{Channel, InvokeResponseBody},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pass {
    layers: Vec<[u16; 2]>,
    fill: Option<[u8; 3]>,
    frame: Option<[u8; 3]>,
    cross: Option<[u8; 3]>,
    text: Option<[u8; 3]>,
    pattern: Vec<String>,
    dash: String,
    dash_scale: bool,
    width: u16,
    opacity: f64,
}
fn lut(c: [u8; 3], a: f64) -> Fill {
    Fill::new(c, a.to_bits(), |src, dst| {
        (a * f64::from(src) + (1. - a) * f64::from(dst)).round() as u8
    })
}
impl From<Pass> for ResolvedPass {
    fn from(p: Pass) -> Self {
        let bits = |s: String| s.bytes().map(|v| v == b'*').collect();
        Self {
            layers: p.layers.into_iter().map(|[l, d]| Layer(l, d)).collect(),
            fill: p
                .fill
                .filter(|_| p.opacity > 0.)
                .map(|c| lut(c, p.opacity.min(1.))),
            frame: p.frame,
            cross: p.cross,
            text: p.text,
            pattern: p.pattern.into_iter().map(bits).collect(),
            dash: bits(p.dash),
            dash_scale: p.dash_scale,
            width: p.width,
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObjectFilterWire {
    #[serde(default = "default_true")]
    shapes: bool,
    #[serde(default = "default_true")]
    text: bool,
    #[serde(default = "default_true")]
    pins: bool,
    #[serde(default = "default_full")]
    cells: String,
    #[serde(default = "default_full")]
    external_gds: String,
}
fn default_true() -> bool {
    true
}
fn default_full() -> String {
    "full".into()
}
fn parse_cell_display(s: &str) -> Result<CellDisplay, String> {
    match s {
        "full" => Ok(CellDisplay::Full),
        "frame" => Ok(CellDisplay::Frame),
        "hide" => Ok(CellDisplay::Hide),
        _ => Err(format!("invalid cell display mode: {s}")),
    }
}
impl ObjectFilterWire {
    fn resolve(self) -> Result<ObjectFilter, String> {
        Ok(ObjectFilter {
            shapes: self.shapes,
            text: self.text,
            pins: self.pins,
            cells: parse_cell_display(&self.cells)?,
            external_gds: parse_cell_display(&self.external_gds)?,
        })
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CellFrameStyleWire {
    cell_stroke: [u8; 3],
    #[serde(default)]
    cell_fill: Option<[u8; 3]>,
    #[serde(default)]
    cell_fill_opacity: f64,
    ext_stroke: [u8; 3],
    #[serde(default)]
    ext_fill: Option<[u8; 3]>,
    #[serde(default)]
    ext_fill_opacity: f64,
    #[serde(default)]
    dash: Vec<u32>,
    #[serde(default)]
    visible_layers: Vec<[u16; 2]>,
}
impl From<CellFrameStyleWire> for CellFrameStyle {
    fn from(w: CellFrameStyleWire) -> Self {
        let cell_fill = w
            .cell_fill
            .filter(|_| w.cell_fill_opacity > 0.)
            .map(|c| lut(c, w.cell_fill_opacity.min(1.)));
        let ext_fill = w
            .ext_fill
            .filter(|_| w.ext_fill_opacity > 0.)
            .map(|c| lut(c, w.ext_fill_opacity.min(1.)));
        let _ = w.dash;
        Self {
            cell_stroke: w.cell_stroke,
            cell_fill,
            ext_stroke: w.ext_stroke,
            ext_fill,
            dash: Vec::new(),
            visible_layers: w
                .visible_layers
                .into_iter()
                .map(|[l, d]| Layer(l, d))
                .collect(),
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    root: Option<u32>,
    max_depth: Option<u32>,
    generation: String,
    token: u64,
    attempt: u32,
    dbu_per_px: (i64, u32),
    anchor_dbu: [i64; 2],
    anchor_world_px: [String; 2],
    rect_rel_px: [i32; 4],
    ks: u32,
    precision_px: u8,
    engine_mode: String,
    stage: String,
    style_revision: u64,
    background: [u8; 3],
    #[serde(default)]
    object_filter: Option<ObjectFilterWire>,
    #[serde(default)]
    cell_frames: Option<CellFrameStyleWire>,
    passes: Vec<Pass>,
}
impl Request {
    pub(crate) fn resolve(self) -> Result<RgbaRenderRequest, String> {
        let [x, y] = self.anchor_world_px;
        let parse = |s: String| s.parse::<i64>().map_err(|_| "invalid world pixel");
        let object_filter = match self.object_filter {
            Some(f) => f.resolve()?,
            None => ObjectFilter::default(),
        };
        Ok(RgbaRenderRequest {
            root: self.root,
            max_depth: self.max_depth,
            generation: self.generation,
            token: self.token,
            attempt: self.attempt,
            dbu_per_px: Ratio {
                num: self.dbu_per_px.0,
                den: self.dbu_per_px.1,
            },
            anchor_dbu: self.anchor_dbu,
            anchor_world_px: [parse(x)?, parse(y)?],
            rect_rel_px: self.rect_rel_px,
            ks: self.ks,
            precision_px: self.precision_px,
            stage: match self.stage.as_str() {
                "center" => RgbaStage::Center,
                "surround" => RgbaStage::Surround,
                _ => return Err("invalid stage".into()),
            },
            engine_mode: match self.engine_mode.as_str() {
                "direct" => EngineMode::Direct,
                "cached" => EngineMode::Cached,
                "auto" => EngineMode::Auto,
                _ => return Err("invalid engine".into()),
            },
            exact_strict: false,
            viewport_override: None,
            object_filter,
            style: StyleSnapshot {
                style_revision: self.style_revision,
                background: self.background,
                // Desktop RGBA renders all texts and <4px registration crosses on #overlay via
                // viewport_texts (honoring physical <2px pruning and dynamic default text height).
                // Keep bitmap text-origin crosses disabled here without altering CLI `laylark render`.
                draw_text_origins: false,
                passes: self.passes.into_iter().map(Into::into).collect(),
                cell_frames: self.cell_frames.map(Into::into),
                ..Default::default()
            },
        })
    }
}
struct Band {
    progress: AtomicU64,
    version: AtomicU64,
    sent: AtomicU64,
    complete: AtomicBool,
    attempt: AtomicU32,
}
pub struct Mailbox {
    #[cfg(test)]
    pub(crate) publish_gate:
        Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    rect: [i32; 4],
    w: usize,
    published_rgba: Vec<AtomicU32>,
    bands: Vec<Band>,
    dirty: Vec<AtomicU64>,
    progress_only: Mutex<(u32, u64)>,
    published: AtomicBool,
    urgent: AtomicBool,
    latest_attempt: AtomicU32,
    done: AtomicBool,
    ack: Mutex<u64>,
    changed: Condvar,
}
impl Mailbox {
    pub(crate) fn new(rect: [i32; 4], [w, h]: [usize; 2]) -> Self {
        let n = h.div_ceil(64);
        Self {
            rect,
            w,
            #[cfg(test)]
            publish_gate: Mutex::new(None),
            published_rgba: (0..w * h).map(|_| AtomicU32::new(0)).collect(),
            bands: (0..n)
                .map(|_| Band {
                    progress: 0.into(),
                    version: 0.into(),
                    sent: 0.into(),
                    complete: false.into(),
                    attempt: 0.into(),
                })
                .collect(),
            progress_only: Mutex::new((0, 0)),
            published: false.into(),
            urgent: false.into(),
            latest_attempt: 0.into(),
            dirty: (0..n.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
            done: false.into(),
            ack: Mutex::new(0),
            changed: Condvar::new(),
        }
    }
    pub fn bytes(&self) -> u64 {
        self.published_rgba.len() as u64 * 4
    }
    pub fn publish(&self, p: RgbaPatch<'_>) {
        #[cfg(test)]
        if let Some((ready, resume)) = self.publish_gate.lock().unwrap().take() {
            ready.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        // A retry starts only after all producers of the old attempt join.
        let prev = self.latest_attempt.fetch_max(p.attempt, Ordering::AcqRel);
        if prev > p.attempt {
            return;
        }
        if prev < p.attempt {
            let mut guard = self.progress_only.lock().unwrap();
            if guard.0 < p.attempt {
                *guard = (p.attempt, 0);
            }
        }
        if p.rgba.is_empty() {
            let packed = u64::from(p.progress_done) << 32 | u64::from(p.progress_total);
            let mut guard = self.progress_only.lock().unwrap();
            if guard.0 < p.attempt {
                *guard = (p.attempt, packed);
            } else if guard.0 == p.attempt {
                guard.1 = guard.1.max(packed);
            }
            return;
        }
        // The last full patch supersedes unconsumed, progress-only updates.
        // All earlier producers have finished publishing this attempt.
        if p.complete && p.progress_total != 0 && p.progress_done == p.progress_total {
            let mut guard = self.progress_only.lock().unwrap();
            if guard.0 <= p.attempt {
                *guard = (p.attempt, 0);
            }
        }
        let i = (p.rect_rel_px[1] - self.rect[1]) as usize / 64;
        let band = &self.bands[i];
        let start = i * 64 * self.w;
        debug_assert_eq!(
            p.rgba.len(),
            (self.published_rgba.len() - start).min(64 * self.w)
        );
        band.version.fetch_add(1, Ordering::AcqRel);
        for (to, px) in self.published_rgba[start..].iter().zip(p.rgba) {
            let mut pixel = *px;
            if !p.complete && pixel[3] == 128 {
                pixel[3] = 0;
            }
            to.store(u32::from_le_bytes(pixel), Ordering::Relaxed);
        }
        band.progress.store(
            u64::from(p.progress_done) << 32 | u64::from(p.progress_total),
            Ordering::Relaxed,
        );
        band.complete.store(p.complete, Ordering::Relaxed);
        band.attempt.store(p.attempt, Ordering::Relaxed);
        band.version.fetch_add(1, Ordering::Release);
        self.dirty[i / 64].fetch_or(1 << (i % 64), Ordering::Release);
        if !self.published.swap(true, Ordering::Relaxed) || p.complete {
            let _guard = self.ack.lock().unwrap();
            self.urgent.store(true, Ordering::Release);
            self.changed.notify_all();
        }
    }
    pub fn finish(&self) {
        let _guard = self.ack.lock().unwrap();
        self.done.store(true, Ordering::Release);
        self.changed.notify_all();
    }
    pub(crate) fn take(
        &self,
        mut send: impl FnMut([i32; 4], u32, bool, &[u8], u64) -> Result<(), String>,
    ) -> Result<(), String> {
        let [x, y, r, t] = self.rect;
        let (progress_attempt, progress) = {
            let mut guard = self.progress_only.lock().unwrap();
            let pair = *guard;
            guard.1 = 0;
            pair
        };
        let latest = self.latest_attempt.load(Ordering::Acquire);
        if progress > 0 && progress_attempt == latest {
            send([0; 4], latest, false, &[], progress)?;
        }
        let mut bytes = Vec::new();
        let dirty: Vec<_> = self
            .dirty
            .iter()
            .map(|word| word.swap(0, Ordering::Acquire))
            .collect();
        let mid = self.bands.len() / 2;
        let mut order: Vec<_> = (0..self.bands.len())
            .filter(|&i| dirty[i / 64] & (1 << (i % 64)) != 0)
            .collect();
        order.sort_by_key(|&i| i.abs_diff(mid));
        for i in order {
            let band = &self.bands[i];
            let start = i * 64 * self.w;
            let v = band.version.load(Ordering::Acquire);
            // The copy may observe a newer publication than the dirty
            // snapshot. Its bit can still be set in the following drain.
            if v % 2 != 0 || v == band.sent.load(Ordering::Relaxed) {
                continue;
            }
            let complete = band.complete.load(Ordering::Relaxed);
            let attempt = band.attempt.load(Ordering::Relaxed);
            let progress = band.progress.load(Ordering::Relaxed);
            if attempt < self.latest_attempt.load(Ordering::Acquire) {
                continue;
            }
            bytes.clear();
            for px in self.published_rgba[start..].iter().take(64 * self.w) {
                bytes.extend_from_slice(&px.load(Ordering::Relaxed).to_le_bytes());
            }
            std::sync::atomic::fence(Ordering::Acquire);
            if v != band.version.load(Ordering::Relaxed) {
                continue;
            }
            let b = y + i as i32 * 64;
            send(
                [x, b, r, t.min(b + 64)],
                attempt,
                complete,
                &bytes,
                progress,
            )?;
            band.sent.store(v, Ordering::Relaxed);
        }
        Ok(())
    }
    fn drain(
        &self,
        mut send: impl FnMut([i32; 4], u32, bool, &[u8], u64) -> Result<(), String>,
    ) -> Result<(), String> {
        loop {
            let guard = self.ack.lock().unwrap();
            let (guard, _) = self
                .changed
                .wait_timeout_while(guard, Duration::from_millis(80), |_| {
                    !self.done.load(Ordering::Acquire) && !self.urgent.load(Ordering::Acquire)
                })
                .unwrap();
            self.urgent.store(false, Ordering::Release);
            let last = self.done.load(Ordering::Acquire);
            drop(guard);
            self.take(&mut send)?;
            if last {
                return Ok(());
            }
        }
    }
    fn acknowledge(&self, seq: u64) {
        let mut ack = self.ack.lock().unwrap();
        *ack = (*ack).max(seq);
        self.changed.notify_all();
    }
    fn wait(&self, seq: u64) -> Result<(), String> {
        let (ack, _) = self
            .changed
            .wait_timeout_while(self.ack.lock().unwrap(), Duration::from_secs(15), |n| {
                *n < seq
            })
            .unwrap();
        if *ack < seq {
            return Err("RGBA delivery timeout".into());
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
pub struct Streams(Arc<Mutex<BTreeMap<u64, Arc<Mailbox>>>>);
#[tauri::command]
pub fn ack_rgba(streams: State<'_, Streams>, token: u64, sequence: u64) {
    if let Some(mail) = streams.0.lock().unwrap().get(&token) {
        mail.acknowledge(sequence)
    }
}
#[tauri::command]
pub async fn render_rgba(
    core: State<'_, Core>,
    streams: State<'_, Streams>,
    request: Request,
    on_patch: Channel<InvokeResponseBody>,
) -> Result<Value, String> {
    let core = core.inner().clone();
    let streams = streams.inner().clone();
    tauri::async_runtime::spawn_blocking(move || forward(core, streams, request, on_patch))
        .await
        .map_err(|e| e.to_string())?
}

fn forward(
    core: Core,
    streams: Streams,
    request: Request,
    on_patch: Channel<InvokeResponseBody>,
) -> Result<Value, String> {
    let req = request.resolve()?;
    let mail = Arc::new(Mailbox::new(
        req.rect_rel_px,
        req.dimensions().map_err(|e| e.to_string())?,
    ));
    let token = req.token;
    let generation = req.generation.clone();
    let mut attempt = req.attempt;
    let center = req.stage == RgbaStage::Center;
    let rx = core
        .start_rgba(req, mail.clone())
        .map_err(|e| e.to_ipc_string())?;
    streams.0.lock().unwrap().insert(token, mail.clone());
    let mut seq = 0u64;
    let mut packet = |kind: &str,
                      rect: [i32; 4],
                      attempt: u32,
                      data: &[u8],
                      progress: u64|
     -> Result<(), String> {
        seq += 1;
        let header = serde_json::to_vec(&json!({
                "kind":kind,"generation":generation,"token":token,
                "attempt":attempt,"sequence":seq,"rect":rect,"codec":0,"progressDone":progress>>32,"progressTotal":progress as u32
            }))
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::with_capacity(4 + header.len() + data.len());
        raw.extend_from_slice(&(header.len() as u32).to_le_bytes());
        raw.extend_from_slice(&header);
        raw.extend_from_slice(data);
        on_patch
            .send(InvokeResponseBody::Raw(raw))
            .map_err(|e| e.to_string())?;
        // Exactly one outstanding raw packet, at most 8192 * 64 * 4 bytes.
        mail.wait(seq)
    };
    let result = (|| {
        mail.drain(|rect, a, complete, bytes, progress| {
            attempt = attempt.max(a);
            packet(
                if bytes.is_empty() {
                    "progress"
                } else if complete {
                    "final"
                } else {
                    "preview_flush"
                },
                rect,
                a,
                bytes,
                progress,
            )
        })?;
        let result = rx.recv().map_err(|e| e.to_string())?;
        let kind = match &result {
            Err(_) => "error",
            Ok(s) if s.cancelled => "cancelled",
            Ok(s) if s.unsupported => "unsupported",
            Ok(_) if center => "center_done",
            Ok(_) => "complete",
        };
        packet(kind, [0; 4], attempt, &[], 0)?;
        let s = result.map_err(|e| e.to_ipc_string())?;
        Ok(json!({"cancelled":s.cancelled,"unsupported":s.unsupported,
                "degradedLayers":s.degraded_layers.iter().map(|l|[l.0,l.1]).collect::<Vec<_>>(),
                "activeEngine":s.active_engine,"maskCacheBytes":s.mask_cache_bytes,
                "foldedCount":s.folded_count,"elapsedMs":s.elapsed_ms}))
    })();
    streams.0.lock().unwrap().remove(&token);
    if result.is_err() {
        core.cancel_render(token)
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_lut_rounds_once() {
        for a in [0.1, 0.5, 0.725, 1.] {
            let f = lut([255, 12, 4], a);
            for d in 0..=255 {
                assert_eq!(
                    f.over([d; 4])[0],
                    (255. * a + f64::from(d) * (1. - a)).round() as u8
                );
            }
        }
    }
    #[test]
    fn retry_supersedes_pending_preview_and_final_bands() {
        let mail = Mailbox::new([0, 0, 1, 128], [1, 128]);
        let emit = |attempt, y, complete| {
            mail.publish(RgbaPatch {
                progress_done: 0,
                progress_total: 0,
                attempt,
                complete,
                codec: 0,
                rect_rel_px: [0, y, 1, y + 64],
                rgba: &[[attempt as u8; 4]; 64],
            });
        };
        emit(1, 0, true);
        emit(1, 64, false);
        emit(2, 64, false);
        let mut sent = Vec::new();
        mail.take(|r, a, c, _, _| {
            sent.push((r, a, c));
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, [([0, 64, 1, 128], 2, false)]);
        emit(2, 0, true);
        emit(2, 64, true);
        mail.finish();
        mail.drain(|r, a, c, bytes, _| {
            assert_eq!((a, c), (2, true));
            assert_eq!(bytes, &[2; 256]);
            sent.push((r, a, c));
            Ok(())
        })
        .unwrap();
        assert_eq!(sent[1].0[1], 64);
        assert_eq!(sent[2].0[1], 0);
    }

    #[test]
    fn raster_progress_coalesces_without_changing_any_band() {
        let mail = Mailbox::new([0, 0, 1, 64], [1, 64]);
        for n in [1, 3, 2] {
            mail.publish(RgbaPatch {
                progress_done: n,
                progress_total: 4,
                rect_rel_px: [0; 4],
                rgba: &[],
                complete: false,
                codec: 0,
                attempt: 1,
            });
        }
        let mut count = 0;
        mail.take(|_, a, done, bytes, p| {
            assert!(bytes.is_empty() && !done);
            assert_eq!((a, p), (1, (3u64 << 32) | 4));
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 1);
        mail.take(|_, _, _, _, _| panic!("progress repeated"))
            .unwrap();
    }

    #[test]
    fn terminal_band_supersedes_pending_progress() {
        let mail = Mailbox::new([0, 0, 1, 1], [1, 1]);
        for complete in [false, true] {
            mail.publish(RgbaPatch {
                progress_done: if complete { 100 } else { 99 },
                progress_total: 100,
                rect_rel_px: [0, 0, 1, 1],
                rgba: if complete { &[[1, 2, 3, 128]] } else { &[] },
                complete,
                codec: 0,
                attempt: 1,
            });
        }
        let mut sent = 0;
        mail.take(|_, _, done, px, progress| {
            assert!(done);
            assert_eq!(px, &[1, 2, 3, 128]);
            assert_eq!(progress, (100u64 << 32) | 100);
            sent += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, 1);
    }

    #[test]
    fn progress_and_alpha_survive_center_first_delivery() {
        let mail = Mailbox::new([0, 0, 1, 192], [1, 192]);
        for y in [0, 64, 128] {
            mail.publish(RgbaPatch {
                rect_rel_px: [0, y, 1, y + 64],
                rgba: &[[8, 9, 10, 128]; 64],
                attempt: 1,
                codec: 0,
                complete: y != 64,
                progress_done: 1,
                progress_total: 4,
            });
        }
        assert!(mail.urgent.load(Ordering::Acquire));
        let mut order = vec![];
        mail.take(|r, _, done, px, progress| {
            order.push(r[1]);
            assert_eq!(px[3], if done { 128 } else { 0 });
            assert_eq!(progress, (1u64 << 32) | 4);
            Ok(())
        })
        .unwrap();
        assert_eq!(order, [64, 0, 128]);
        mail.dirty[0].fetch_or(1, Ordering::Release);
        mail.take(|_, _, _, _, _| panic!("duplicate version"))
            .unwrap();
    }

    #[test]
    fn cumulative_delivery_above_64_bands() {
        let m = Mailbox::new([0, 0, 1, 4100], [1, 4100]);
        for (y, t, v) in [(0, 64, 1), (4096, 4100, 2), (0, 64, 3)] {
            m.publish(RgbaPatch {
                progress_done: 0,
                progress_total: 0,
                rect_rel_px: [0, y, 1, t],
                attempt: 1,
                codec: 0,
                rgba: &vec![[v; 4]; (t - y) as usize],
                complete: v > 1,
            });
        }
        m.finish();
        let mut sent = vec![];
        m.drain(|rect, _, complete, bytes, _| {
            assert!(complete);
            sent.push((rect[1], bytes[0]));
            Ok(())
        })
        .unwrap();
        assert_eq!(sent, [(0, 3), (4096, 2)]);
        m.acknowledge(1);
        m.wait(1).unwrap();
    }

    #[test]
    fn retry_clears_stale_progress_only_from_prior_attempt() {
        let mail = Mailbox::new([0, 0, 1, 64], [1, 64]);
        mail.publish(RgbaPatch {
            progress_done: 99,
            progress_total: 100,
            rect_rel_px: [0; 4],
            rgba: &[],
            complete: false,
            codec: 0,
            attempt: 1,
        });
        mail.publish(RgbaPatch {
            progress_done: 10,
            progress_total: 100,
            rect_rel_px: [0, 0, 1, 64],
            rgba: &[[2; 4]; 64],
            complete: false,
            codec: 0,
            attempt: 2,
        });
        let mut seen = Vec::new();
        mail.take(|rect, attempt, complete, bytes, progress| {
            seen.push((rect, attempt, complete, bytes.len(), progress));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0], ([0, 0, 1, 64], 2, false, 256, (10u64 << 32) | 100));
    }

    #[test]
    fn request_resolve_maps_object_filter_and_rejects_invalid_modes() {
        let base_json = serde_json::json!({
            "root": null,
            "maxDepth": null,
            "generation": "g1",
            "token": 7,
            "attempt": 1,
            "dbuPerPx": [1, 1],
            "anchorDbu": [0, 0],
            "anchorWorldPx": ["0", "0"],
            "rectRelPx": [0, 0, 64, 64],
            "ks": 1,
            "precisionPx": 254,
            "stage": "center",
            "engineMode": "auto",
            "styleRevision": 1,
            "background": [20, 24, 28],
            "passes": [],
            "objectFilter": {
                "shapes": false,
                "text": false,
                "pins": true,
                "cells": "frame",
                "externalGds": "hide"
            }
        });
        let req: Request = serde_json::from_value(base_json.clone()).unwrap();
        let resolved = req.resolve().unwrap();
        assert!(!resolved.object_filter.shapes);
        assert!(!resolved.object_filter.text);
        assert!(resolved.object_filter.pins);
        assert_eq!(resolved.object_filter.cells, CellDisplay::Frame);
        assert_eq!(resolved.object_filter.external_gds, CellDisplay::Hide);
        assert!(!resolved.style.draw_text_origins);

        // T-R2: desktop RGBA bitmap always disables text-origin crosses even when object_filter.text=true.
        let mut text_on_json = base_json.clone();
        text_on_json["objectFilter"]["text"] = serde_json::json!(true);
        let text_on_req: Request = serde_json::from_value(text_on_json).unwrap();
        let text_on_res = text_on_req.resolve().unwrap();
        assert!(text_on_res.object_filter.text);
        assert!(!text_on_res.style.draw_text_origins);

        let mut bad_json = base_json.clone();
        bad_json["objectFilter"]["cells"] = serde_json::json!("bogus");
        let bad_req: Request = serde_json::from_value(bad_json).unwrap();
        assert!(bad_req.resolve().is_err());

        // F12: deny_unknown_fields rejects misspelled keys in objectFilter.
        let mut typo_json = base_json.clone();
        typo_json["objectFilter"]["shapez"] = serde_json::json!(false);
        assert!(serde_json::from_value::<Request>(typo_json).is_err());

        // cellFrames wire mapping & deny_unknown_fields.
        let mut cf_json = base_json;
        cf_json["cellFrames"] = serde_json::json!({
            "cellStroke": [8, 121, 98],
            "cellFill": [8, 121, 98],
            "cellFillOpacity": 0.08,
            "extStroke": [180, 83, 9],
            "extFill": [180, 83, 9],
            "extFillOpacity": 0.08,
            "dash": [],
            "visibleLayers": [[1, 0], [2, 0]]
        });
        let cf_req: Request = serde_json::from_value(cf_json.clone()).unwrap();
        let cf_res = cf_req.resolve().unwrap();
        let cf = cf_res.style.cell_frames.expect("cell_frames");
        assert_eq!(cf.cell_stroke, [8, 121, 98]);
        assert!(cf.cell_fill.is_some());
        assert_eq!(cf.ext_stroke, [180, 83, 9]);
        assert!(cf.ext_fill.is_some());
        assert!(cf.dash.is_empty());
        assert_eq!(cf.visible_layers, vec![Layer(1, 0), Layer(2, 0)]);

        cf_json["cellFrames"]["unknownField"] = serde_json::json!(1);
        assert!(serde_json::from_value::<Request>(cf_json).is_err());
    }

    #[test]
    fn mailbox_serialized_band_previews_preserve_seqlock_and_monotonic_pixels() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let w = 128i32;
        let bands = 4usize;
        let h = (bands * 64) as i32;
        let mail = Arc::new(Mailbox::new([0, 0, w, h], [w as usize, h as usize]));
        let band_locks: Arc<Vec<Mutex<u8>>> =
            Arc::new((0..bands).map(|_| Mutex::new(0u8)).collect());
        let done_producing = Arc::new(AtomicBool::new(false));

        // Consumer concurrently drains `Mailbox::take` while 4 producer threads publish
        // per-band serialized RGBA previews plus concurrent progress-only patches.
        let mail_c = Arc::clone(&mail);
        let done_c = Arc::clone(&done_producing);
        let consumer = std::thread::spawn(move || {
            let mut last_seen = [0u8; 4];
            while !done_c.load(Ordering::Acquire) {
                mail_c
                    .take(|rect, attempt, _complete, bytes, _progress| {
                        assert_eq!(attempt, 1);
                        if !bytes.is_empty() {
                            let b = (rect[1] / 64) as usize;
                            let v = bytes[0];
                            // Every pixel in a band snapshot must be uniform (no torn seqlock read).
                            assert!(
                                bytes.chunks_exact(4).all(|px| px == [v, v, v, 255]),
                                "torn seqlock read observed on band {b}"
                            );
                            assert!(
                                v >= last_seen[b],
                                "band {b} regressed from {} to {v}",
                                last_seen[b]
                            );
                            last_seen[b] = v;
                        }
                        Ok(())
                    })
                    .unwrap();
                std::thread::yield_now();
            }
            last_seen
        });

        std::thread::scope(|s| {
            for t in 0..4usize {
                let mail_p = Arc::clone(&mail);
                let locks_p = Arc::clone(&band_locks);
                s.spawn(move || {
                    let band_len = (w as usize) * 64;
                    for step in 1..=20u8 {
                        let b = (t + step as usize) % bands;
                        // Concurrent progress-only update does not hold the band pixel lock.
                        mail_p.publish(RgbaPatch {
                            progress_done: 10,
                            progress_total: 10_000,
                            rect_rel_px: [0; 4],
                            attempt: 1,
                            codec: 0,
                            rgba: &[],
                            complete: false,
                        });
                        // Per-band serialized non-empty RGBA preview matching `BandSlot::emit`.
                        let mut seq = locks_p[b].lock().unwrap();
                        *seq = seq.saturating_add(1);
                        let val = *seq;
                        let rgba = vec![[val, val, val, 255]; band_len];
                        mail_p.publish(RgbaPatch {
                            progress_done: 20,
                            progress_total: 10_000,
                            rect_rel_px: [0, (b * 64) as i32, w, ((b + 1) * 64) as i32],
                            attempt: 1,
                            codec: 0,
                            rgba: &rgba,
                            complete: false,
                        });
                    }
                });
            }
        });

        // Final complete pass for every band.
        let band_len = (w as usize) * 64;
        for b in 0..bands {
            let rgba = vec![[250, 250, 250, 255]; band_len];
            mail.publish(RgbaPatch {
                progress_done: 10_000,
                progress_total: 10_000,
                rect_rel_px: [0, (b * 64) as i32, w, ((b + 1) * 64) as i32],
                attempt: 1,
                codec: 0,
                rgba: &rgba,
                complete: true,
            });
        }
        mail.finish();
        done_producing.store(true, Ordering::Release);
        let _ = consumer.join().unwrap();

        let mut final_bands = [false; 4];
        mail.drain(|rect, attempt, complete, bytes, _| {
            if !bytes.is_empty() {
                assert_eq!(attempt, 1);
                assert!(complete);
                let b = (rect[1] / 64) as usize;
                assert!(bytes.chunks_exact(4).all(|px| px == [250, 250, 250, 255]));
                final_bands[b] = true;
            }
            Ok(())
        })
        .unwrap();
        // Either the consumer saw the final complete band or `drain` collected it; re-verify
        // every band's mailbox version is even (no stuck odd seqlock).
        for (b, slot) in mail.bands.iter().enumerate() {
            assert_eq!(
                slot.version.load(Ordering::Acquire) % 2,
                0,
                "band {b} left with odd seqlock version"
            );
        }
        let _ = final_bands;
    }
}
