use super::*;
use laylark_record::display::DisplayBlock;
use laylark_serve::{
    Design, GdsCacheConfig, GdsOptions, LayerEvent, LayerJob, LayerOutcome, LayerResult, OpenStage,
    PartialTile, PreparedGds, gds_cache_clear, gds_cache_stats,
};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

struct Dir(PathBuf);
impl Dir {
    fn new(file: &File) -> Self {
        let p = file.0.with_extension("cache");
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn cfg(&self) -> GdsCacheConfig {
        GdsCacheConfig { dir: self.0.clone(), max_bytes: 16 << 20 }
    }
    fn paths(&self) -> Vec<PathBuf> {
        laylark_serve::wait_pending_gds_cache_writes();
        fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().path()).collect()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        laylark_serve::wait_pending_gds_cache_writes();
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn open<'a>(
    b: &'a Budget<'a>,
    f: &File,
    workers: usize,
    cache: Option<GdsCacheConfig>,
    hit: bool,
) -> GdsDesign<'a> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let copy = events.clone();
    let d = GdsDesign::open_with_options(
        b,
        f.0.clone(),
        GdsOptions {
            workers: Some(workers),
            cache,
            progress: Some(Arc::new(move |e| copy.lock().unwrap().push(e))),
            ..Default::default()
        },
    )
    .unwrap();
    let log = events.lock().unwrap();
    assert_eq!(log.first().unwrap().stage, OpenStage::CheckingCache);
    let ready = log.last().unwrap();
    assert_eq!(ready.stage, OpenStage::Ready);
    assert_eq!(ready.cache_hit, hit);
    assert_eq!(ready.bytes_total, ready.bytes_done);
    assert_eq!(ready.cells_total, ready.cells_done);
    assert_eq!(log.iter().any(|e| e.stage == OpenStage::Scanning), !hit);
    d
}
#[test]
fn deterministic_waves_and_verified_cache() {
    let mut cells =
        vec![cell(b"TOP0", reference(7, vec![]).repeat(5000)), cell(b"LEAF", polygons(64))];
    for i in 0..9 {
        cells.push(cell(format!("C{i}").as_bytes(), polygons(i + 1)));
    }
    let f = File::new("waves", &library(cells));
    let dir = Dir::new(&f);
    let b = budget();
    let mut one = open(&b, &f, 1, None, false);
    assert!(dir.paths().is_empty());
    for hit in [false, true] {
        let mut many = open(&b, &f, 4, Some(dir.cfg()), hit);
        assert_eq!(one.query_sidecar(), many.query_sidecar());
        for endpoint in ["/manifest", "/evidence", "/report", "/status", "/inventory"] {
            assert_eq!(json(&mut one, endpoint), json(&mut many, endpoint));
        }
        many.set_runtime_limits(128);
        let mut e = Engine::open(&b, view(), OFFER, OFFER, Default::default()).unwrap();
        let q = Json::parse(&ask(1, 1, EXACT)).unwrap();
        let r =
            run_query(&mut e, &b, control::ticket(&q).unwrap(), &q, many.query_source()).unwrap();
        assert!(r.contains(r#""status":"ok""#));
    }
    let path = dir.paths().pop().unwrap();
    for offset in [0, 4, 90] {
        let mut bytes = fs::read(&path).unwrap();
        bytes[offset] ^= 1;
        fs::write(&path, bytes).unwrap();
        let d = open(&b, &f, 2, Some(dir.cfg()), false);
        assert_eq!(one.query_sidecar(), d.query_sidecar());
        d.wait_cache_write();
    }
    fs::write(&path, b"LLIX").unwrap();
    open(&b, &f, 2, Some(dir.cfg()), false);
    open(&b, &f, 2, Some(dir.cfg()), true);
}
#[test]
fn cache_metadata_sampling_and_lru() {
    let f = File::new("lru", &hierarchy(1, 1, vec![]));
    let dir = Dir::new(&f);
    let b = budget();
    let set_time = |p: &std::path::Path, t| {
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap()
    };
    let t = SystemTime::now() - Duration::from_secs(400);
    set_time(&f.0, t);
    open(&b, &f, 2, Some(dir.cfg()), false);
    let a = dir.paths().pop().unwrap();
    let size = fs::metadata(&a).unwrap().len();
    set_time(&f.0, t + Duration::from_secs(10));
    open(&b, &f, 2, Some(dir.cfg()), false);
    let old = dir.paths().into_iter().find(|p| *p != a).unwrap();
    set_time(&old, t);
    set_time(&f.0, t);
    open(&b, &f, 1, Some(dir.cfg()), true);
    let mut bytes = hierarchy(1, 1, vec![]);
    bytes[6 + 4] = 1;
    fs::write(&f.0, bytes).unwrap();
    set_time(&f.0, t);
    let mut cfg = dir.cfg();
    cfg.max_bytes = size * 2;
    open(&b, &f, 2, Some(cfg.clone()), false);
    assert!(a.exists() && !old.exists());
    let status: laylark_serve::CacheStats = gds_cache_stats(&dir.0, cfg.max_bytes).unwrap();
    assert_eq!(status.entries, 2);
    assert!(status.total_bytes <= cfg.max_bytes);
    fs::write(&f.0, hierarchy(2, 1, vec![])).unwrap();
    cfg.max_bytes = 1;
    open(&b, &f, 2, Some(cfg), false);
    assert!(dir.paths().is_empty());
    open(&b, &f, 2, Some(dir.cfg()), false);
    fs::write(dir.0.join("unrelated"), b"keep").unwrap();
    assert_eq!(gds_cache_clear(&dir.0).unwrap().entries, 0);
    assert_eq!(dir.paths(), [dir.0.join("unrelated")]);
}

#[test]
fn open_cancel_never_publishes_partial_cache() {
    let f = File::new("abort", &hierarchy(5000, 5, vec![]));
    let dir = Dir::new(&f);
    let b = budget();
    for stage in [OpenStage::Indexing, OpenStage::Scanning, OpenStage::WritingCache] {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let err = GdsDesign::open_with_options(
            &b,
            f.0.clone(),
            GdsOptions {
                cache: Some(dir.cfg()),
                cancel: Some(cancel),
                progress: Some(Arc::new(move |p| {
                    if p.stage == stage {
                        flag.store(true, Ordering::Relaxed)
                    }
                })),
                ..Default::default()
            },
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(err.to_string(), "open cancelled");
        assert!(dir.paths().is_empty());
    }
}
fn check_packet(bytes: &[u8], step: u32, bitmap: bool) {
    let mut buf = bytes;
    let mut frames = 0;
    let mut begin = false;
    while !buf.is_empty() {
        let size = |s: &[u8]| u32::from_le_bytes(s.try_into().unwrap()) as usize;
        let (text, bin) = (size(&buf[..4]), size(&buf[4..8]));
        buf = &buf[8..];
        let Json::Object(msg) = Json::parse(std::str::from_utf8(&buf[..text]).unwrap()).unwrap()
        else {
            panic!()
        };
        buf = &buf[text.next_multiple_of(8)..];
        if msg["op"] == Json::String("tx_begin".into()) {
            begin = true;
            assert_eq!(msg["step"], Json::Number(step.to_string()));
            assert_eq!(
                msg["target"],
                Json::String(if bitmap { "tiles" } else { "vectors" }.into())
            );
            if bitmap {
                assert_eq!(msg["plane_mask"], Json::Number(ALL_PLANES.to_string()));
            }
            assert_eq!(msg["preview"], Json::Bool(step > 1));
        }
        if bin != 0 {
            DisplayBlock::decode(&buf[..bin], u64::MAX).unwrap();
            frames += 1;
        }
        buf = &buf[bin.next_multiple_of(8)..];
    }
    assert!(begin && frames > 0);
}
fn jobs() -> [LayerJob; 4] {
    let job = LayerJob {
        layer: Layer(1, 0),
        bitmap: false,
        prefer_vectors: false,
        whole_scope: false,
        preview_step: None,
        focus_box: None,
        streamed_only: false,
        covered_box: view().device_box,
    };
    [
        job,
        LayerJob { layer: Layer(2, 0), bitmap: true, ..job },
        LayerJob { bitmap: true, preview_step: Some(4), ..job },
        LayerJob { bitmap: true, preview_step: Some(3), ..job },
    ]
}
fn check(mut results: Vec<LayerResult>) {
    results.sort_by_key(|r| r.index);
    assert_eq!(results.len(), 4);
    for (i, r) in results.into_iter().enumerate() {
        assert_eq!(r.layer, jobs()[i].layer);
        match r.outcome {
            LayerOutcome::Ready { lldb, step, bitmap } => {
                assert!(i < 3);
                assert_eq!(step, if i == 2 { 4 } else { 1 });
                assert_eq!(bitmap, i != 0);
                assert_eq!(r.diagnostics.actual_step, step);
                assert_eq!(r.diagnostics.actual_bitmap, bitmap);
                assert_eq!(r.diagnostics.requested_bitmap, jobs()[i].bitmap);
                assert_eq!(r.diagnostics.payload_bytes, lldb.len());
                assert_eq!(r.diagnostics.unique_pages, 1);
                assert_eq!(r.diagnostics.expanded_parts, 1);
                assert_eq!(r.diagnostics.reduce_reason, None);
                check_packet(&lldb, step, bitmap)
            }
            LayerOutcome::Reduce => {
                assert_eq!(i, 3);
                assert_eq!(r.diagnostics.reduce_reason, Some("invalid_scope"));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn auto_bitmap_keeps_all_planes() {
    let cells = [cell(b"TOP0", reference(0, vec![]).repeat(257)), cell(b"LEAF", polygons(1))];
    let f = File::new("auto-planes", &library(cells));
    let b = budget();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut rows = Vec::new();
    d.render_layers_parallel(view(), &jobs()[..1], 64 << 20, 1, &AtomicBool::new(false), |r| {
        rows.push(r)
    })
    .unwrap();
    assert!(!rows[0].diagnostics.requested_bitmap);
    let LayerOutcome::Ready { lldb, step, bitmap: true } = &rows[0].outcome else { panic!() };
    check_packet(lldb, *step, true);
}

#[test]
fn independent_layer_packets_and_cancellation() {
    let mut second = polygons(1);
    second[9] = 2;
    let f = File::new("parallel", &library([cell(b"AA", [polygons(1), second].concat())]));
    let b = budget();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut out = vec![];
    d.render_layers_parallel(view(), &jobs(), 64 << 20, 4, &cancel, |r| out.push(r)).unwrap();
    assert_eq!(out.iter().map(|r| r.diagnostics.page_rebuilds).sum::<usize>(), 1);
    assert_eq!(out.iter().map(|r| r.diagnostics.page_cache_hits).sum::<usize>(), 2);
    check(out);
    let mut seen = 0;
    d.render_layers_parallel(view(), &jobs(), 64 << 20, 1, &cancel, |r| {
        if seen == 0 {
            cancel.store(true, Ordering::Relaxed);
        } else {
            assert!(matches!(r.outcome, LayerOutcome::Cancelled));
        }
        seen += 1;
    })
    .unwrap();
    assert_eq!(seen, 4);
}

#[test]
fn shared_pages_preserve_packets_and_fall_back_when_full() {
    let f = File::new("shared", &library([cell(b"AA", polygons(5))]));
    let b = budget();
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let cancel = AtomicBool::new(false);
    let jobs = [jobs()[0]; 8];
    let mut baseline = None;
    for cap in [1, 1 << 20, 1 << 20] {
        d.set_runtime_limits(cap);
        let mut rows = Vec::new();
        d.render_layers_parallel(view(), &jobs, 512 << 20, 64, &cancel, |r| rows.push(r)).unwrap();
        rows.sort_by_key(|r| r.index);
        let misses = if cap == 1 { jobs.len() } else { 1 };
        assert_eq!(rows.iter().map(|r| r.diagnostics.page_rebuilds).sum::<usize>(), misses);
        assert_eq!(
            rows.iter().map(|r| r.diagnostics.page_cache_hits).sum::<usize>(),
            jobs.len() - misses
        );
        let packets: Vec<_> = rows
            .into_iter()
            .map(|r| {
                let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
                lldb
            })
            .collect();
        assert_eq!(&packets, baseline.get_or_insert_with(|| packets.clone()));
    }
    d.render_layers_parallel(view(), &jobs[..1], 1, 64, &cancel, |r| {
        assert!(matches!(r.outcome, LayerOutcome::Reduce));
        assert_eq!(r.diagnostics.reduce_reason, Some("budget"));
    })
    .unwrap();
}

#[test]
fn generated_parallel_packets() {
    let f = File::named(
        "parallel-lyk",
        "main.lyk",
        br#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="TOP",tech=T)
def top():
    place(box((0,0),(0.05,0.05)),layer=layer(1,0))
    place(box((0,0),(0.05,0.05)),layer=layer(2,0))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#,
    );
    let b = budget();
    let mut d = Design::new(&b, f.0.clone()).unwrap();
    let mut out = vec![];
    d.render_layers_parallel(view(), &jobs(), 64 << 20, 3, &AtomicBool::new(false), |r| {
        out.push(r)
    })
    .unwrap();
    check(out);
    let job = LayerJob { whole_scope: true, prefer_vectors: true, ..jobs()[0] };
    d.render_layers_parallel(view(), &[job], 64 << 20, 1, &AtomicBool::new(false), |r| {
        assert!(r.diagnostics.complete_vectors);
        let LayerOutcome::Ready { lldb, bitmap: false, .. } = r.outcome else { panic!() };
        check_packet(&lldb, 1, false);
    })
    .unwrap();
}

#[test]
fn review_r1_unsupported_transform_out_of_bounds_covered_box_and_need_blob_parallel() {
    // P1 #2: 2x SREF in parallel bitmap mode must report LayerOutcome::Unsupported (not silent Reduce),
    // while vector mode on the same design succeeds.
    let mut scaled_ref = Vec::new();
    scaled_ref.extend(rec(10, 0, &[]));
    scaled_ref.extend(rec(18, 6, b"LEAF"));
    scaled_ref.extend(rec(26, 1, &0u16.to_be_bytes()));
    scaled_ref.extend(rec(27, 5, &[0x41, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00])); // MAG = 2.0
    scaled_ref.extend(xy(&[0, 0]));
    scaled_ref.extend(rec(17, 0, &[]));
    let g_scaled = library([cell(b"LEAF", polygons(1)), cell(b"TOP0", scaled_ref)]);
    let f_scaled = File::new("r1-parallel-2x", &g_scaled);
    let b = budget();
    let d_scaled = GdsDesign::new(&b, f_scaled.0.clone()).unwrap();
    let mut outcomes = Vec::new();
    d_scaled
        .render_layers_parallel(
            view(),
            &[
                LayerJob {
                    layer: Layer(1, 0),
                    bitmap: true,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: None,
                    focus_box: None,
                    streamed_only: false,
                    covered_box: view().device_box,
                },
                LayerJob {
                    layer: Layer(1, 0),
                    bitmap: false,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: None,
                    focus_box: None,
                    streamed_only: false,
                    covered_box: view().device_box,
                },
            ],
            64 << 20,
            2,
            &AtomicBool::new(false),
            |r| outcomes.push(r),
        )
        .unwrap();
    outcomes.sort_by_key(|r| r.index);
    assert!(matches!(outcomes[0].outcome, LayerOutcome::Unsupported), "{:?}", outcomes[0].outcome);
    assert!(matches!(outcomes[1].outcome, LayerOutcome::Ready { bitmap: false, .. }));

    // P2 #7: covered_box exceeding view.device_box (132x132 vs 128x128) must be rejected, never Ready.
    let f_plain = File::new("r1-oob-box", &hierarchy(2, 1, vec![]));
    let d_plain = GdsDesign::new(&b, f_plain.0.clone()).unwrap();
    let mut oob = Vec::new();
    let oob_box = laylark_record::Bounds { min: [0, 0], max: [132, 132] };
    let neg_box = laylark_record::Bounds { min: [-4, 0], max: [124, 128] };
    d_plain
        .render_layers_parallel(
            view(),
            &[
                LayerJob {
                    layer: Layer(1, 0),
                    bitmap: true,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: Some(4),
                    focus_box: None,
                    streamed_only: false,
                    covered_box: oob_box,
                },
                LayerJob {
                    layer: Layer(1, 0),
                    bitmap: true,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: Some(4),
                    focus_box: None,
                    streamed_only: false,
                    covered_box: neg_box,
                },
            ],
            64 << 20,
            2,
            &AtomicBool::new(false),
            |r| oob.push(r),
        )
        .unwrap();
    assert_eq!(oob.len(), 2);
    for r in oob {
        assert!(
            matches!(r.outcome, LayerOutcome::Reduce),
            "OOB covered_box must be rejected: {:?}",
            r.outcome
        );
    }

    // #13: Parallel worker handles Need::Blob retry cleanly when multiple >256 KiB external elements
    // exceed the speculative soft page cache cap.
    let make_large_boundary = |idx: u8| {
        let x = i32::from(idx) * 20;
        let mut el = poly_on(1, 0, x, x + 10, 10);
        el.truncate(el.len() - 4);
        for prop in 1..=5u8 {
            el.extend(rec(43, 2, &[0, prop]));
            el.extend(rec(44, 6, &vec![b'A' + idx; 60_000]));
        }
        el.extend(rec(17, 0, &[]));
        el
    };
    let mut elems = Vec::new();
    for i in 0..4u8 {
        elems.extend(make_large_boundary(i));
    }
    let f_blobs = File::new("r1-parallel-blobs", &library([cell(b"BLOBS0", elems)]));
    // Tiny page_cache_bytes forces speculative preload in Need::Page to stop early, triggering Need::Blob retry.
    let d_blobs = GdsDesign::open_with_options(
        &b,
        f_blobs.0.clone(),
        GdsOptions { page_cache_bytes: Some(128 << 10), ..Default::default() },
    )
    .unwrap();
    let mut blob_out = Vec::new();
    d_blobs
        .render_layers_parallel(
            view(),
            &[LayerJob {
                layer: Layer(1, 0),
                bitmap: false,
                prefer_vectors: false,
                whole_scope: false,
                preview_step: None,
                focus_box: None,
                streamed_only: false,
                covered_box: view().device_box,
            }],
            32 << 20,
            1,
            &AtomicBool::new(false),
            |r| blob_out.push(r),
        )
        .unwrap();
    assert_eq!(blob_out.len(), 1);
    match &blob_out[0].outcome {
        LayerOutcome::Ready { lldb, step, bitmap } => {
            assert_eq!(*step, 1);
            assert!(!bitmap);
            check_packet(lldb, 1, false);
        }
        other => panic!("expected Ready after Need::Blob retry, got {other:?}"),
    }
}

#[test]
fn review_r1_strip_cancel_and_live_cache_config_update() {
    // P1 #4 & P2 #8: Stripping one-shot cancel from GdsDesign prevents poisoning refresh(),
    // and set_cache_config(None) immediately stops refresh() from writing to the old cache dir.
    let f = File::new("r1-cancel-refresh", &hierarchy(2, 1, vec![]));
    let dir = Dir::new(&f);
    let b = budget();
    let cancel = Arc::new(AtomicBool::new(false));
    let prepared = PreparedGds::prepare(
        f.0.clone(),
        GdsOptions { cache: Some(dir.cfg()), cancel: Some(cancel.clone()), ..Default::default() },
        256 << 20,
    )
    .unwrap();
    let mut d = GdsDesign::from_prepared(&b, prepared).unwrap();
    assert_eq!(dir.paths().len(), 1);

    // Flipping the expired open cancel token AFTER open must NOT poison refresh!
    cancel.store(true, Ordering::SeqCst);
    gds_cache_clear(&dir.0).unwrap();
    assert!(dir.paths().is_empty());

    // Disabling cache via set_cache_config(None) must take effect immediately on refresh!
    d.set_cache_config(None);
    fs::write(&f.0, hierarchy(4, 1, vec![])).unwrap();
    assert!(d.refresh(true, &mut |_, _| Ok(())).unwrap());
    assert!(
        dir.paths().is_empty(),
        "refresh() after set_cache_config(None) must not recreate cache"
    );
}

#[test]
fn review_r1_tampered_checksum_valid_cache_metadata_is_rejected_and_rebuilt() {
    // P2 #6: Re-signing a .llcache with tampered nonD4 or flipped reachable must be rejected and rebuilt!
    let f = File::new("r1-tamper-cache", &hierarchy(2, 1, vec![]));
    let dir = Dir::new(&f);
    let b = budget();
    let mut truth = open(&b, &f, 2, Some(dir.cfg()), false);
    let true_inv = json(&mut truth, "/inventory");
    assert!(true_inv.contains(r#""nonD4":0"#), "{true_inv}");

    let cache_path = dir.paths().pop().unwrap();
    let orig = fs::read(&cache_path).unwrap();
    // Header layout: "LLIX"(4) + version(4) + policy_tag(1) + len(8) + mtime_nanos(16)
    // + fingerprint(32) = 65 bytes, followed by 32-byte BLAKE3 checksum, payload at offset 97.
    let header = &orig[..65];
    let payload_orig = &orig[97..];

    // Parse payload offsets up to `stats.non_d4`:
    // base(32) + md5(16) + bytes(u64+len) + 3 docs(u64+len each) -> stats.non_d4 (u64)
    let mut pos = 32 + 16;
    for _ in 0..4 {
        let n = usize::try_from(u64::from_le_bytes(payload_orig[pos..pos + 8].try_into().unwrap()))
            .unwrap();
        pos += 8 + n;
    }
    let stats_offset = pos;
    let mut tampered = payload_orig.to_vec();
    tampered[stats_offset..stats_offset + 8].copy_from_slice(&123u64.to_le_bytes());
    let new_checksum = laylark_record::Hash::of(&tampered);
    let mut signed = Vec::with_capacity(orig.len());
    signed.extend_from_slice(header);
    signed.extend_from_slice(&new_checksum.0);
    signed.extend_from_slice(&tampered);
    fs::write(&cache_path, &signed).unwrap();

    // Opening must detect tampered nonD4=123, delete the bad cache, rebuild (cache_hit=false), and report nonD4=0!
    let mut rebuilt = open(&b, &f, 2, Some(dir.cfg()), false);
    let rebuilt_inv = json(&mut rebuilt, "/inventory");
    assert!(rebuilt_inv.contains(r#""nonD4":0"#), "tampered nonD4 must be rejected: {rebuilt_inv}");

    // Also tamper cells[1].reachable (flip 1 -> 0) and re-sign -> must also be rejected and rebuilt!
    rebuilt.wait_cache_write();
    let orig2 = fs::read(&cache_path).unwrap();
    let payload2 = &orig2[97..];
    // Advance past stats (4*8) + blob ranges count (u64) + cells count (u64) + cells[0] + cells[1] extents & safe -> reachable
    let mut p2 = stats_offset + 32;
    let blobs =
        usize::try_from(u64::from_le_bytes(payload2[p2..p2 + 8].try_into().unwrap())).unwrap();
    p2 += 8 + blobs * (32 + 16);
    let _cell_count = u64::from_le_bytes(payload2[p2..p2 + 8].try_into().unwrap());
    p2 += 8;
    // Skip cells[0] (2 extents of 1 byte each [Unknown=0 or Empty=1], safe(1), reachable(1), 4 empty counts of 8 bytes)
    let skip_extent = |buf: &[u8], off: usize| -> usize {
        match buf[off] {
            0 | 1 => off + 1,
            2 => off + 1 + 32,
            _ => panic!("bad extent tag"),
        }
    };
    p2 = skip_extent(payload2, p2);
    p2 = skip_extent(payload2, p2);
    p2 += 2 + 4 * 8; // cells[0] done
    // Now at cells[1]: own, extent, safe, reachable!
    p2 = skip_extent(payload2, p2);
    p2 = skip_extent(payload2, p2);
    let reachable_off = p2 + 1;
    assert_eq!(payload2[reachable_off], 1);
    let mut tampered2 = payload2.to_vec();
    tampered2[reachable_off] = 0;
    let new_sum2 = laylark_record::Hash::of(&tampered2);
    let mut signed2 = Vec::with_capacity(orig2.len());
    signed2.extend_from_slice(&orig2[..65]);
    signed2.extend_from_slice(&new_sum2.0);
    signed2.extend_from_slice(&tampered2);
    fs::write(&cache_path, &signed2).unwrap();

    let mut rebuilt2 = open(&b, &f, 2, Some(dir.cfg()), false);
    assert_eq!(json(&mut rebuilt2, "/inventory"), true_inv);
}

#[test]
fn review_r1_bounded_minibatch_determinism_and_sibling_error_propagation() {
    // P1 #5: Multi-root library with many refs exceeding global allowance stays deterministic across
    // 1 vs 4 workers under a bounded budget.
    let mut cells = vec![cell(b"LEAF", polygons(2))];
    let one_ref = reference(0, vec![]);
    let batch_refs = one_ref.repeat(4_000);
    for i in 0..45u32 {
        cells.push(cell(format!("R{i:03}").as_bytes(), batch_refs.clone()));
    }
    let f = File::new("r1-minibatch-45roots", &library(cells));
    let tight =
        Budget::new(laylark_view::budget::Usage { limit: 64 << 20, ..Default::default() }, None)
            .unwrap();
    let mut d1 = GdsDesign::open_with_options(
        &tight,
        f.0.clone(),
        GdsOptions { workers: Some(1), ..Default::default() },
    )
    .unwrap();
    let mut d4 = GdsDesign::open_with_options(
        &tight,
        f.0.clone(),
        GdsOptions { workers: Some(4), ..Default::default() },
    )
    .unwrap();
    assert_eq!(
        d1.query_sidecar(),
        d4.query_sidecar(),
        "1-worker and 4-worker mini-batch builds must be byte-identical"
    );
    assert_eq!(json(&mut d1, "/inventory"), json(&mut d4, "/inventory"));

    // P2 #12: Corrupt GDS with parallel workers returns real format error (never masked as Interrupted).
    let mut bad_bytes = hierarchy(1, 1, vec![]);
    // Corrupt structure record header near the end so index_library fails while digests runs in parallel.
    let len = bad_bytes.len();
    bad_bytes[len - 4..].copy_from_slice(&[0x00, 0x01, 0xff, 0xff]);
    let f_bad = File::new("r1-corrupt-sibling", &bad_bytes);
    let err = PreparedGds::prepare(
        f_bad.0.clone(),
        GdsOptions { workers: Some(4), ..Default::default() },
        64 << 20,
    )
    .err()
    .unwrap();
    assert_ne!(
        err.kind(),
        io::ErrorKind::Interrupted,
        "real GDS error must not be masked by sibling abort Interrupted: {err}"
    );
}

#[test]
fn review_r2_chunked_cache_metadata_tampering_rejected_and_rebuilt() {
    // P2 #2: On a chunked GDS (>50,000 refs -> refsOnDisk), checksum-valid tampers to
    // chunk counts/ordinals, `c.expanded`, or `stats.max_array` must be rejected in O(chunks)
    // without re-reading the GDS, triggering clean cache deletion and transparent rebuild.
    let cells =
        vec![cell(b"LEAF", polygons(1)), cell(b"TOP0", reference(0, vec![]).repeat(50_005))];
    let f = File::new("r2-chunked-tamper", &library(cells));
    let dir = Dir::new(&f);
    let b = budget();
    let mut truth = open(&b, &f, 2, Some(dir.cfg()), false);
    let true_inv = json(&mut truth, "/inventory");
    assert!(true_inv.contains(r#""refsOnDisk":true"#), "{true_inv}");
    assert!(true_inv.contains(r#""layerElements":[[0,1]]"#), "{true_inv}");
    assert!(true_inv.contains(r#""diskSubtreeElements":[[0,50005]]"#), "{true_inv}");
    // Confirm warm hit works cleanly before tampering.
    let mut warm = open(&b, &f, 2, Some(dir.cfg()), true);
    assert_eq!(json(&mut warm, "/inventory"), true_inv);

    let cache_path = dir.paths().pop().unwrap();
    let orig = fs::read(&cache_path).unwrap();
    let header = &orig[..65];
    let payload_orig = &orig[97..];

    // Parse payload offsets:
    // base(32) + md5(16) + 4 byte/string blobs -> stats (4 * u64) -> blobs -> cells[0..3].
    let mut pos = 32 + 16;
    for _ in 0..4 {
        let n = usize::try_from(u64::from_le_bytes(payload_orig[pos..pos + 8].try_into().unwrap()))
            .unwrap();
        pos += 8 + n;
    }
    let stats_offset = pos;
    let mut p = stats_offset + 32;
    let blobs =
        usize::try_from(u64::from_le_bytes(payload_orig[p..p + 8].try_into().unwrap())).unwrap();
    p += 8 + blobs * (32 + 16);
    let cell_count =
        usize::try_from(u64::from_le_bytes(payload_orig[p..p + 8].try_into().unwrap())).unwrap();
    assert_eq!(cell_count, 3, "ENTRY + LEAF + TOP0");
    p += 8;

    let skip_extent = |buf: &[u8], off: usize| -> usize {
        match buf[off] {
            0 | 1 => off + 1,
            2 => off + 1 + 32,
            other => panic!("unexpected extent tag {other}"),
        }
    };
    let read_u64 = |buf: &[u8], off: usize| -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    };
    let skip_cell = |buf: &[u8], mut off: usize| -> usize {
        off = skip_extent(buf, off);
        off = skip_extent(buf, off);
        off += 2; // safe + reachable
        let layers_n = usize::try_from(read_u64(buf, off)).unwrap();
        off += 8 + layers_n * 4;
        let disk_layers_n = usize::try_from(read_u64(buf, off)).unwrap();
        off += 8 + disk_layers_n * 4;
        let expanded_n = usize::try_from(read_u64(buf, off)).unwrap();
        off += 8 + expanded_n * 12;
        let chunks_n = usize::try_from(read_u64(buf, off)).unwrap();
        off += 8;
        for _ in 0..chunks_n {
            off += 32; // start, end, ordinal, count
            off = skip_extent(buf, off);
            let ch_n = usize::try_from(read_u64(buf, off)).unwrap();
            off += 8 + ch_n * 4;
        }
        off
    };

    // Skip cells[0] (ENTRY) and cells[1] (LEAF) to reach cells[2] (TOP0 with chunks).
    p = skip_cell(payload_orig, p);
    p = skip_cell(payload_orig, p);
    p = skip_extent(payload_orig, p);
    p = skip_extent(payload_orig, p);
    p += 2; // safe + reachable
    let top_layers_n = usize::try_from(read_u64(payload_orig, p)).unwrap();
    p += 8 + top_layers_n * 4;
    let top_disk_layers_n = usize::try_from(read_u64(payload_orig, p)).unwrap();
    p += 8 + top_disk_layers_n * 4;
    let top_expanded_n = usize::try_from(read_u64(payload_orig, p)).unwrap();
    assert_eq!(top_expanded_n, 1);
    let top_expanded_val_off = p + 8 + 4; // skip count(8) + Layer(4)
    p += 8 + top_expanded_n * 12;
    let top_chunks_n = usize::try_from(read_u64(payload_orig, p)).unwrap();
    assert!(top_chunks_n >= 2);
    let chunk0_off = p + 8;
    let chunk0_ordinal_off = chunk0_off + 16;
    let chunk0_count_off = chunk0_off + 24;

    let resign_and_verify = |label: &str, mutate: &dyn Fn(&mut [u8])| {
        let mut tampered = payload_orig.to_vec();
        mutate(&mut tampered);
        let sum = laylark_record::Hash::of(&tampered);
        let mut signed = Vec::with_capacity(orig.len());
        signed.extend_from_slice(header);
        signed.extend_from_slice(&sum.0);
        signed.extend_from_slice(&tampered);
        fs::write(&cache_path, &signed).unwrap();
        // Opening must reject the tampered cache (cache_hit == false) and rebuild cleanly.
        let mut rebuilt = open(&b, &f, 2, Some(dir.cfg()), false);
        assert_eq!(
            json(&mut rebuilt, "/inventory"),
            true_inv,
            "tampered case `{label}` must be rebuilt cleanly"
        );
    };

    // (a) Tamper stats.max_array = 999 while library has zero AREFs.
    resign_and_verify("stats.max_array-with-zero-arefs", &|buf| {
        buf[stats_offset + 8..stats_offset + 16].copy_from_slice(&999u64.to_le_bytes());
    });
    // (b) Tamper TOP0 expanded count to 1 (strictly less than min_expanded across chunks).
    resign_and_verify("expanded-below-chunk-lower-bound", &|buf| {
        buf[top_expanded_val_off..top_expanded_val_off + 8].copy_from_slice(&1u64.to_le_bytes());
    });
    // (c) Tamper chunk[0].count -= 1 so sum(chunk.count) != declared_refs.
    resign_and_verify("chunk-count-mismatch", &|buf| {
        let c = u64::from_le_bytes(buf[chunk0_count_off..chunk0_count_off + 8].try_into().unwrap());
        buf[chunk0_count_off..chunk0_count_off + 8].copy_from_slice(&(c - 1).to_le_bytes());
    });
    // (d) Tamper chunk[0].ordinal so it overlaps chunk[1].ordinal.
    resign_and_verify("chunk-ordinal-overlap", &|buf| {
        buf[chunk0_ordinal_off..chunk0_ordinal_off + 8].copy_from_slice(&500u64.to_le_bytes());
    });

    // After rebuild, subsequent open hits the cleanly rebuilt cache again.
    let mut warm_after = open(&b, &f, 2, Some(dir.cfg()), true);
    assert_eq!(json(&mut warm_after, "/inventory"), true_inv);
}

fn bitmap_job(d: &GdsDesign<'_>, v: Viewport, step: Option<u32>) -> LayerResult {
    single_job(
        d,
        v,
        LayerJob { bitmap: true, preview_step: step, covered_box: v.device_box, ..jobs()[0] },
    )
}

fn single_job(d: &GdsDesign<'_>, v: Viewport, job: LayerJob) -> LayerResult {
    let mut row = None;
    d.render_layers_parallel(v, &[job], 128 << 20, 1, &AtomicBool::new(false), |r| row = Some(r))
        .unwrap();
    row.unwrap()
}

fn streamed(d: &GdsDesign<'_>, v: Viewport, stop: bool) -> (Vec<PartialTile>, LayerResult) {
    let mut tiles = vec![];
    let mut result = None;
    let job = LayerJob { bitmap: true, covered_box: v.device_box, ..jobs()[0] };
    let cancel = AtomicBool::new(false);
    d.render_layers_parallel_with_tiles(v, &[job], 128 << 20, 1, &cancel, |event| match event {
        LayerEvent::Partial(t) => {
            assert!(result.is_none());
            assert_eq!(t.index, 0);
            tiles.push(t);
            cancel.store(stop, Ordering::Relaxed);
        }
        LayerEvent::Finished(r) => assert!(result.replace(r).is_none()),
    })
    .unwrap();
    (tiles, result.unwrap())
}

#[test]
fn focused_dispatch_allows_out_of_order_completion_before_terminal() {
    let b = budget();
    let f = File::new("focused", &library([cell(b"LEAF", polygons(1))]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [3072, 1536];
    v.grid.center = [Ratio { num: 1536, den: 1 }, Ratio { num: 768, den: 1 }];
    let focus = Bounds { min: [1024, 512], max: [2048, 1024] };
    for (step, workers, total, visible) in [(1, 1, 72, 8), (1, 6, 72, 8), (4, 6, 2, 1)] {
        let job = LayerJob {
            bitmap: true,
            preview_step: Some(step),
            covered_box: v.device_box,
            focus_box: Some(focus),
            streamed_only: true,
            ..jobs()[0]
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut focused = 0;
        let mut bytes = 0;
        let mut finished = false;
        d.render_layers_parallel_with_tiles(
            v,
            &[job],
            128 << 20,
            workers,
            &AtomicBool::new(false),
            |event| match event {
                LayerEvent::Partial(t) => {
                    assert!(!finished);
                    let inside = (0..2)
                        .all(|i| t.area.max[i] > focus.min[i] && t.area.min[i] < focus.max[i]);
                    // Only serial completion order is also dispatch order.
                    if workers == 1 {
                        assert_eq!(inside, seen.len() < visible);
                    }
                    focused += usize::from(inside);
                    assert!(seen.insert(t.area.min));
                    assert_eq!(t.step, step);
                    bytes += t.blocks_lldb.len();
                }
                LayerEvent::Finished(r) => {
                    assert_eq!((seen.len(), focused), (total, visible));
                    assert!(r.diagnostics.streamed_complete);
                    assert!(bytes > 0);
                    assert_eq!(r.diagnostics.payload_bytes, bytes);
                    assert!(
                        matches!(r.outcome, LayerOutcome::Ready { lldb, step: s, bitmap: true }
                        if lldb.is_empty() && s == step)
                    );
                    finished = true;
                }
            },
        )
        .unwrap();
        assert!(finished);
    }
}

#[test]
fn spiral_stream_matches_publication_including_empty_hits_and_cancels() {
    let b = budget();
    let f = File::new("spiral", &library([cell(b"LEAF", polygons(1))]));
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [1536; 2];
    v.grid.center = [Ratio { num: 768, den: 1 }; 2];
    for hits in [0, 36] {
        let (tiles, r) = streamed(&d, v, false);
        assert_eq!(r.diagnostics.tile_hits, hits);
        assert_eq!(tiles.len(), 36);
        assert_eq!(tiles[0].area.min, [512, 768]);
        assert!(tiles.iter().all(|t| t.step == 1 && t.attempt == 1));
        assert!(tiles.iter().any(|t| t.blocks_lldb.is_empty()));
        let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
        let bytes = blocks(&lldb).concat();
        assert!(!bytes.is_empty());
        assert_eq!(tiles.into_iter().flat_map(|t| t.blocks_lldb).collect::<Vec<_>>(), bytes);
        assert_exact_pixels(&mut d, &b, v, pixels(blocks(&lldb)));
    }
    let (tiles, r) = streamed(&d, v, true);
    assert_eq!(tiles.len(), 1);
    assert!(matches!(r.outcome, LayerOutcome::Cancelled));
}

#[test]
fn absent_bitmap_layer_finishes_without_tile_work() {
    let b = budget();
    let mut shapes = polygons(1);
    shapes[9] = 2;
    let f = File::new("absent-layer", &library([cell(b"TOP0", shapes)]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [1536; 2];
    let (tiles, r) = streamed(&d, v, false);
    assert!(tiles.is_empty());
    assert_eq!((r.diagnostics.tile_hits, r.diagnostics.tile_misses), (0, 0));
    let LayerOutcome::Ready { lldb, step: 1, bitmap: true } = r.outcome else { panic!() };
    assert!(blocks(&lldb).is_empty());
}

#[test]
fn spiral_dispatch_crosses_layers_and_concurrent_publications_match() {
    let b = budget();
    let mut shapes = polygons(100);
    shapes.extend(
        [
            rec(12, 0, &[]),
            rec(13, 2, &1u16.to_be_bytes()),
            rec(22, 2, &0u16.to_be_bytes()),
            xy(&[768, 768]),
            rec(25, 6, b"AB"),
            rec(17, 0, &[]),
            rec(8, 0, &[]),
            rec(13, 2, &1u16.to_be_bytes()),
            rec(14, 2, &0u16.to_be_bytes()),
            xy(&[600, 600, 610, 600, 610, 630, 600, 630, 600, 600]),
            rec(17, 0, &[]),
        ]
        .concat(),
    );
    for layer in [2, 4] {
        let mut polygon = polygons(1);
        polygon[9] = layer;
        shapes.extend(polygon);
    }
    let mut leaf = polygons(1);
    leaf[9] = 3;
    shapes.extend(reference(0, vec![]).repeat(257));
    let f = File::new("spiral-layers", &library([cell(b"TOP0", shapes), cell(b"LEAF", leaf)]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [1536; 2];
    v.grid.center = [Ratio { num: 768, den: 1 }; 2];
    let mut jobs = [1, 2, 3, 4].map(|l| LayerJob {
        bitmap: true,
        layer: Layer(l, 0),
        covered_box: v.device_box,
        ..jobs()[0]
    });
    jobs[3].bitmap = false;
    jobs[3].prefer_vectors = true;
    let cancel = AtomicBool::new(false);
    let mut expected = [const { None }; 4];
    d.render_layers_parallel(v, &jobs, 512 << 20, 1, &cancel, |r| {
        let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!("{r:?}") };
        expected[r.index] = Some(lldb);
    })
    .unwrap();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    single_job(&d, v, jobs[1]);
    jobs[1].bitmap = false; // Auto with a warm grid
    jobs[2].bitmap = false; // Cold Auto admits the 257 placements to coverage
    let mut dispatch = vec![];
    for (threads, stop) in [(1, false), (6, false), (6, true)] {
        let mut seen = vec![];
        let mut done = [false; 4];
        d.render_layers_parallel_with_tiles(v, &jobs, 512 << 20, threads, &cancel, |event| {
            match event {
                LayerEvent::Partial(t) => {
                    assert!(!done[t.index]);
                    assert_eq!((t.attempt, t.step), (1, 1));
                    seen.push((t.index, t.area));
                    if stop {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
                LayerEvent::Finished(r) => {
                    assert!(!std::mem::replace(&mut done[r.index], true));
                    if stop && r.index < 3 {
                        assert!(matches!(r.outcome, LayerOutcome::Cancelled));
                    }
                    if !stop {
                        let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!("{r:?}") };
                        if r.index < 3 {
                            check_packet(&lldb, 1, true);
                        }
                        if r.index == 0 {
                            let mask =
                                blocks(&lldb).iter().fold(0u16, |bits, b| bits | (1 << b[37]));
                            assert_eq!(mask, ALL_PLANES);
                        }
                        assert_eq!(Some(&lldb), expected[r.index].as_ref());
                    }
                }
            }
        })
        .unwrap();
        assert_eq!(done, [true; 4]);
        if stop {
            assert_eq!(seen.len(), 1);
            continue;
        }
        assert_eq!(seen.len(), 108);
        if threads > 1 {
            // Completion order may vary when workers start later ranks immediately.
            assert!(dispatch.iter().all(|tile| seen.contains(tile)));
            continue;
        }
        assert_eq!(seen[0].1.min, [512, 768]);
        for rank in seen.chunks_exact(3) {
            assert!(rank.iter().all(|(_, area)| *area == rank[0].1));
            assert!(rank.iter().map(|(i, _)| *i).eq([0, 1, 2]));
        }
        dispatch = seen;
    }
}

fn blocks(mut buf: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![];
    while !buf.is_empty() {
        let size = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) as usize;
        let (text, bin) = (size(&buf[..4]), size(&buf[4..8]));
        buf = &buf[8 + text.next_multiple_of(8)..];
        if bin > 0 {
            out.push(&buf[..bin]);
        }
        buf = &buf[bin.next_multiple_of(8)..];
    }
    out
}

fn pixels(frames: Vec<&[u8]>) -> std::collections::BTreeSet<(u8, i32, i32)> {
    use laylark_record::display::{Encoding, Payload};
    let mut set = std::collections::BTreeSet::new();
    for bytes in frames {
        let Payload::Tile { origin, width, height, plane, encoding, data, .. } =
            DisplayBlock::decode(bytes, u64::MAX).unwrap().payload
        else {
            panic!()
        };
        let w = usize::from(width);
        let mut bits = vec![encoding == Encoding::Full; w * usize::from(height)];
        if encoding == Encoding::Raw {
            for (i, b) in bits.iter_mut().enumerate() {
                *b = data[i / 8] & (1 << (i % 8)) != 0;
            }
        } else if encoding == Encoding::Runs {
            let mut cursor = 0;
            let mut iter = data.iter();
            let mut var = || {
                let mut n = 0;
                for (j, &b) in iter.by_ref().enumerate() {
                    n |= usize::from(b & 127) << (7 * j);
                    if b < 128 {
                        return Some(n);
                    }
                }
                None
            };
            while let Some(gap) = var() {
                let start = cursor + gap;
                cursor = start + var().unwrap();
                bits[start..cursor].fill(true);
            }
        }
        for (i, b) in bits.into_iter().enumerate() {
            if b {
                assert!(set.insert((
                    plane as u8,
                    origin[0] + i32::try_from(i % w).unwrap(),
                    origin[1] + i32::from(height) - 1 - i32::try_from(i / w).unwrap()
                )));
            }
        }
    }
    set
}

#[test]
fn overview_sparse_array_fallback_and_zoom() {
    let b = budget();
    let f = File::new("overview-sparse", &hierarchy(1, 2, vec![]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.grid.dbu_per_pixel.num = 200;
    let r = bitmap_job(&d, v, Some(4));
    assert!(r.diagnostics.approximate);
    let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
    check_packet(&lldb, 4, true);
    let occupied = pixels(blocks(&lldb));
    assert_eq!(occupied.len(), 4);
    assert!(occupied.iter().all(|p| p.0 == 0));
    let f = File::new("overview-dense", &hierarchy(1, 512, vec![]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    v.grid.dbu_per_pixel.num = 100_000;
    v.device_box.max = [1024; 2];
    let (tiles, r) = streamed(&d, v, false);
    assert!(tiles.iter().any(|t| t.step == 4 && t.attempt == 2));
    assert!(r.diagnostics.approximate);
    assert!(r.diagnostics.expanded_parts < 100);
    let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
    check_packet(&lldb, 4, true);
    let r = bitmap_job(&d, view(), None);
    assert!(!r.diagnostics.approximate);
    let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
    check_packet(&lldb, 1, true);
}

#[test]
fn reject_fractional_non_d4_and_absolute_width() {
    let b = budget();
    let mut fractional = hierarchy(1, 2, vec![]);
    let at = fractional.windows(4).position(|w| w == 20004i32.to_be_bytes()).unwrap();
    fractional[at + 3] += 1;
    let mag = [rec(26, 1, &[0, 0]), rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0])].concat();
    let mut v = view();
    v.grid.dbu_per_pixel.num = 5000;
    for (name, g) in [("fractional-preview", fractional), ("mag-preview", hierarchy(1, 0, mag))] {
        let f = File::new(name, &g);
        let d = GdsDesign::new(&b, f.0.clone()).unwrap();
        let r = bitmap_job(&d, v, Some(4));
        assert!(!r.diagnostics.approximate);
        assert!(matches!(r.outcome, LayerOutcome::Unsupported));
    }
    let path = [
        rec(9, 0, &[]),
        rec(13, 2, &[0, 1]),
        rec(14, 2, &[0, 0]),
        rec(15, 3, &(-10i32).to_be_bytes()),
        xy(&[0, 0, 100, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    let f = File::new("abs-width-preview", &library([cell(b"LEAF", path)]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    assert!(!bitmap_job(&d, v, Some(4)).diagnostics.approximate);
}

#[test]
fn pan_matches_single_shot_all_planes_and_rebinds_index() {
    let b = budget();
    let f = File::new("seams", &library([cell(b"LEAF", polygons(128))]));
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [1536, 512];
    v.grid.center[0].num = 768;
    v.grid.center[1].num = 256;
    v.grid.dpr.num = 4;
    v.grid.cross_width = 5;
    let first = bitmap_job(&d, v, None);
    assert_eq!(first.diagnostics.tile_misses, 12);
    v.grid.offset[0] = -350;
    let job = LayerJob { bitmap: true, covered_box: v.device_box, ..jobs()[0] };
    let mut result = None;
    d.render_layers_parallel(
        v,
        &[LayerJob { layer: Layer(2, 0), ..job }, job],
        128 << 20,
        1,
        &AtomicBool::new(false),
        |r| {
            if r.index == 1 {
                result = Some(r)
            }
        },
    )
    .unwrap();
    let r = result.unwrap();
    assert_eq!((r.diagnostics.tile_hits, r.diagnostics.tile_misses), (10, 4));
    let LayerOutcome::Ready { lldb, .. } = r.outcome else { panic!() };
    check_packet(&lldb, 1, true);
    assert!(String::from_utf8_lossy(&lldb).contains(r#""request":"2","tx_id":"2""#));
    let actual = pixels(blocks(&lldb));
    assert!(!actual.is_empty());
    assert_exact_pixels(&mut d, &b, v, actual);
}

fn assert_exact_pixels(
    d: &mut GdsDesign<'_>,
    b: &Budget<'_>,
    v: Viewport,
    actual: std::collections::BTreeSet<(u8, i32, i32)>,
) {
    let mut e = Engine::open(b, v, OFFER, OFFER, Default::default()).unwrap();
    let mut req = begin(TILES, 1, 1);
    req.scope.covered_box = v.device_box;
    let (plan, feed) = d.prepare(req, v).unwrap();
    let mut run = e.start(req, plan).unwrap();
    loop {
        match run.advance(req.key, feed).unwrap() {
            Progress::Pending => {}
            Progress::Missing(n) => feed.supply(n).unwrap(),
            Progress::Ready(p) => {
                assert_eq!(actual, pixels(p.batch.frames().iter().map(|f| f.bytes()).collect()));
                break;
            }
            Progress::Retry(_) => panic!(),
        }
    }
}

#[test]
fn deferred_root_prevents_vector_reuse_even_with_all_leaf_pages() {
    let g = library([
        cell(b"LEAF", polygons(1)),
        cell(b"NEAR", reference(0, vec![])),
        cell(b"FAR0", sref_to(b"LEAF", 10_000, 0).repeat(50_001)),
    ]);
    let b = budget();
    let f = File::new("deferred-reuse", &g);
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    assert!(json(&mut d, "/inventory").contains(r#""refsOnDisk":true"#));
    let r = single_job(&d, view(), jobs()[0]);
    assert!(matches!(r.outcome, LayerOutcome::Ready { bitmap: false, .. }));
    assert_eq!(r.diagnostics.unique_pages, 1);
    assert!(!r.diagnostics.complete_vectors);
}

#[test]
fn auto_pan_plans_only_the_uncached_edge() {
    // The dense left strip forces bitmap admission, then leaves the viewport.
    // A fresh full-view admission scan would choose vectors for the two survivors.
    let refs = [
        sref_to(b"LEAF", 16, 32).repeat(257),
        sref_to(b"LEAF", 700, 32),
        sref_to(b"LEAF", 1040, 32),
    ]
    .concat();
    let f = File::new("auto-edge", &library([cell(b"TOP0", refs), cell(b"LEAF", polygons(1))]));
    let b = budget();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let mut v = view();
    v.device_box.max = [1024, 512];
    v.grid.center = [Ratio { num: 512, den: 1 }, Ratio { num: 256, den: 1 }];
    let auto = LayerJob { covered_box: v.device_box, ..jobs()[0] };
    let first = single_job(&d, v, auto);
    assert!(matches!(first.outcome, LayerOutcome::Ready { bitmap: true, .. }));
    assert_eq!(first.diagnostics.tile_misses, 8);

    v.grid.offset[0] = -64;
    let pan = single_job(&d, v, auto);
    assert!(matches!(pan.outcome, LayerOutcome::Ready { bitmap: true, .. }));
    assert_eq!((pan.diagnostics.tile_hits, pan.diagnostics.tile_misses), (8, 2));
    assert_eq!(pan.diagnostics.expanded_parts, 1);
    let cold = single_job(&d, v, LayerJob { prefer_vectors: true, ..auto });
    assert!(matches!(cold.outcome, LayerOutcome::Ready { bitmap: false, .. }));
    assert_eq!(cold.diagnostics.expanded_parts, 2);
}

#[test]
fn whole_vectors_include_offscreen_cells_once_even_with_dense_instances() {
    let mut refs = sref_to(b"LEAF", 16, 32).repeat(10_000);
    let mut cells = vec![cell(b"LEAF", polygons(1))];
    for n in 0..40 {
        let name = format!("F{n:03}");
        refs.extend(sref_to(name.as_bytes(), 50000 + n, 32));
        cells.push(cell(name.as_bytes(), polygons(n + 2)));
    }
    cells.push(cell(b"TOP0", refs));
    let f = File::new("whole", &library(cells));
    let b = budget();
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let job = LayerJob { whole_scope: true, prefer_vectors: true, ..jobs()[0] };
    let result = single_job(&d, view(), job);
    assert!(matches!(result.outcome, LayerOutcome::Ready { bitmap: false, .. }));
    assert!(result.diagnostics.complete_vectors);
    assert_eq!(result.diagnostics.unique_pages, 41);
    assert_eq!(result.diagnostics.expanded_parts, 41);
    d.render_layers_parallel(view(), &[job], 1024, 1, &AtomicBool::new(false), |r| {
        assert!(matches!(r.outcome, LayerOutcome::Reduce));
        assert!(!r.diagnostics.actual_bitmap);
    })
    .unwrap();
}

#[test]
fn explicit_vectors_bypass_warm_auto_coverage() {
    let b = budget();
    let f = File::new("prefer-vectors", &hierarchy(1, 0, vec![]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let auto = jobs()[0];
    let first = single_job(&d, view(), auto);
    assert!(first.diagnostics.complete_vectors);
    assert_eq!(bitmap_job(&d, view(), None).diagnostics.tile_misses, 1);
    let explicit = single_job(&d, view(), LayerJob { prefer_vectors: true, ..auto });
    assert!(matches!(explicit.outcome, LayerOutcome::Ready { bitmap: false, .. }));
    assert!(explicit.diagnostics.complete_vectors);
    let cached = single_job(&d, view(), auto);
    assert!(matches!(cached.outcome, LayerOutcome::Ready { bitmap: true, .. }));
    assert_eq!(cached.diagnostics.tile_hits, 1);
}

#[test]
fn boundary_tile_retries_only_visible_geometry() {
    let array = [
        rec(11, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(19, 2, &512u16.to_be_bytes().repeat(2)),
        xy(&[1400, 0, 1912, 0, 1400, 512]),
        rec(17, 0, &[]),
    ]
    .concat();
    let scaled = [
        rec(10, 0, &[]),
        rec(18, 6, b"LEAF"),
        rec(26, 1, &[0, 0]),
        rec(27, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]),
        xy(&[1400, 0]),
        rec(17, 0, &[]),
    ]
    .concat();
    // At 8 DBU/pixel all 512 columns fit inside the world tile, starting
    // at device x=175. None overlap the requested 128 pixels.
    let mut v = view();
    v.grid.dbu_per_pixel.num = 8;
    v.grid.center = [Ratio { num: 512, den: 1 }; 2];
    for (label, offscreen) in [("boundary-array", array), ("boundary-mag", scaled)] {
        let g =
            library([cell(b"TOP0", [polygons(1), offscreen].concat()), cell(b"LEAF", polygons(1))]);
        let b = budget();
        let f = File::new(label, &g);
        let d = GdsDesign::new(&b, f.0.clone()).unwrap();
        let (tiles, r) = streamed(&d, v, false);
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].area, v.device_box);
        let LayerOutcome::Ready { lldb, step: 1, bitmap: true } = r.outcome else {
            panic!("{label}: {r:?}")
        };
        assert!(!pixels(blocks(&lldb)).is_empty());
        assert!(!r.diagnostics.approximate);
        assert_eq!(r.diagnostics.reduce_reason, None);
        assert_eq!(r.diagnostics.expanded_parts, 1);
        assert_eq!(tiles[0].blocks_lldb, blocks(&lldb).concat());
        assert_eq!(d.tile_cache_bytes(), 0, "{label}");

        let mut tall = v;
        tall.device_box.max[1] = 1024;
        tall.grid.center[1].num = 4096;
        let (tiles, r) = streamed(&d, tall, false);
        assert_eq!(tiles.len(), 4);
        let LayerOutcome::Ready { lldb, step: 1, .. } = r.outcome else { panic!("{label}: {r:?}") };
        assert_eq!(
            tiles.into_iter().flat_map(|t| t.blocks_lldb).collect::<Vec<_>>(),
            blocks(&lldb).concat()
        );
        let LayerOutcome::Ready { lldb: reference, .. } = bitmap_job(&d, tall, None).outcome else {
            panic!()
        };
        assert_eq!(lldb, reference);
    }
}

#[test]
fn owner_charges_resident_tiles_once_across_pans_and_cancel() {
    use laylark_view::budget::Class;
    let limit = 2 << 20;
    let b = Budget::new(Usage { limit, ..Default::default() }, None).unwrap();
    let f = File::new("tile-budget", &hierarchy(1, 0, vec![]));
    let d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let base = b.managed_bytes();
    let mut v = view();
    v.device_box.max = [2048; 2];
    v.grid.center = [Ratio { num: 1024, den: 1 }; 2];
    let job = LayerJob { bitmap: true, covered_box: v.device_box, ..jobs()[0] };
    for pan in 0..4 {
        v.grid.offset[0] = -512 * pan;
        let cancel = AtomicBool::new(pan == 3);
        d.render_layers_parallel(v, &[job], limit, 1, &cancel, |r| {
            assert_eq!(b.managed_bytes(), base + (limit - base) / 6);
            if pan == 3 {
                assert!(matches!(r.outcome, LayerOutcome::Cancelled));
            } else {
                assert!(matches!(r.outcome, LayerOutcome::Ready { .. }), "{r:?}");
                assert_eq!(r.diagnostics.tile_hits, if pan == 0 { 0 } else { 48 });
            }
        })
        .unwrap();
        assert!(d.tile_cache_bytes() >= 16 * 1024);
        assert_eq!(b.managed_bytes(), base + d.tile_cache_bytes());
        let _rest = b.reserve(Class::Scratch, limit - b.managed_bytes()).unwrap();
        assert_eq!(b.managed_bytes(), limit);
        assert!(b.reserve(Class::Scratch, 1).is_err());
    }
    drop(d);
    assert_eq!(b.managed_bytes(), 0);
}

#[test]
fn sparse_crops_fit_credit_and_match_exact_raster() {
    use laylark_record::display::{Encoding, Payload};
    let b = budget();
    let f = File::new("sparse-crop", &hierarchy(1, 0, vec![]));
    let mut d = GdsDesign::new(&b, f.0.clone()).unwrap();
    let v = Viewport { credit: 4096, ..view() };
    for hits in [0, 1] {
        let r = bitmap_job(&d, v, None);
        assert_eq!(r.diagnostics.tile_hits, hits);
        let LayerOutcome::Ready { lldb, step: 1, bitmap: true } = r.outcome else {
            panic!("{r:?}")
        };
        assert!(lldb.len() <= 4096);
        let frames = blocks(&lldb);
        assert!(!frames.is_empty());
        assert!(frames.iter().all(|bytes| matches!(
            DisplayBlock::decode(bytes, u64::MAX).unwrap().payload,
            Payload::Tile { encoding: Encoding::Runs, .. }
        )));
        assert_exact_pixels(&mut d, &b, v, pixels(frames));
    }
}

#[test]
fn rgba_shared_grid_streams_paths_polygons_and_hollow_folds() {
    use laylark_serve::{
        EngineMode, Fill, ResolvedPass, RgbaEngines, RgbaRenderRequest, RgbaStage, StyleSnapshot,
    };
    let mut shapes = polygons(1);
    for (kind, points) in [(8, vec![3, 3, 18, 3, 3, 18, 3, 3]), (9, vec![19, 3, 19, 122])] {
        shapes.extend(rec(kind, 0, &[]));
        shapes.extend(rec(13, 2, &[0, 2]));
        shapes.extend(rec(14, 2, &[0, 0]));
        if kind == 9 {
            shapes.extend(rec(15, 3, &4i32.to_be_bytes()))
        }
        shapes.extend(xy(&points));
        shapes.extend(rec(17, 0, &[]));
    }
    let f = File::new("bands", &library([cell(b"AA", shapes)]));
    let b = budget();
    let d = GdsDesign::open(&b, f.0.clone()).unwrap();
    let pass = |n| ResolvedPass {
        layers: vec![Layer(n, 0)],
        fill: Some(Fill::new([n as u8; 3], 1u64 << 62, |s, _| s)),
        width: 1,
        ..Default::default()
    };
    let mut q = RgbaRenderRequest {
        root: None,
        max_depth: None,
        generation: "a".into(),
        token: 1,
        attempt: 1,
        dbu_per_px: Ratio { num: 1, den: 1 },
        anchor_dbu: [0, 0],
        anchor_world_px: [0, 0],
        rect_rel_px: [0, 0, 32, 128],
        ks: 1,
        precision_px: 0,
        stage: RgbaStage::Center,
        engine_mode: EngineMode::Direct,
        exact_strict: false,
        viewport_override: None,
        object_filter: laylark_serve::ObjectFilter::default(),
        style: StyleSnapshot { passes: vec![pass(1), pass(2)], ..Default::default() },
    };
    let engines = RgbaEngines::default();
    let render = |q: &RgbaRenderRequest| {
        let image = Mutex::new(vec![[0; 4]; 32 * 128]);
        let summary = d
            .render_rgba(&engines, q, 128 << 20, 2, &AtomicBool::new(false), &|p| {
                if p.complete {
                    let i = p.rect_rel_px[1] as usize * 32;
                    image.lock().unwrap()[i..i + p.rgba.len()].copy_from_slice(p.rgba)
                }
            })
            .unwrap();
        assert!(summary.degraded_layers.is_empty() && !summary.unsupported);
        (image.into_inner().unwrap(), summary.folded_count)
    };
    let (img, _) = render(&q);
    assert_eq!(img[33], [1, 1, 1, 255]);
    assert_eq!(img[5 * 32 + 5], [2, 2, 2, 255]);
    for y in [63, 64, 65] {
        assert_eq!(img[y * 32 + 19], [2, 2, 2, 255])
    }
    q.engine_mode = EngineMode::Cached;
    assert_eq!(render(&q).0, img);
    q.precision_px = 2;
    q.dbu_per_px.num = 100;
    q.style.passes.truncate(1);
    q.style.passes[0].fill = None;
    q.style.passes[0].frame = Some([7; 3]);
    let (img, n) = render(&q);
    assert!(n > 0);
    assert!(img.contains(&[7, 7, 7, 255]));
    assert!(
        d.render_rgba(&engines, &q, 128 << 20, 2, &AtomicBool::new(true), &|_| panic!())
            .unwrap()
            .cancelled
    );
}
