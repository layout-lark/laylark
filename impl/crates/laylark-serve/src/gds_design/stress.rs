//! Opt in with LAYLARK_STRESS_GDS (one path or an OS path list).
use super::*;
use laylark_raster::engine::{Engine, Progress};
use laylark_record::sidecar::Json;
use laylark_record::{Bounds, Layer};
use laylark_view::session::{control, *};
use std::time::Instant;

const OFFER: Offer = Offer {
    lldb_version: 1,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    filter_groups: true,
    electrical: laylark_record::display::Capabilities {
        connectivity: false,
        assertions: false,
        check_full: false,
    },
};
fn usage(b: &Budget<'_>) -> u64 {
    [Class::Pinned, Class::Decoded, Class::Scratch, Class::Transfer, Class::Display]
        .into_iter()
        .map(|c| b.charged(c))
        .sum::<u64>()
        + b.cached_bytes()
}
fn measure(d: &mut GdsDesign<'_>, layer: Layer, view: Viewport) -> Result<Target> {
    let b = d.budget;
    let mut engine = Engine::open(b, view, OFFER, OFFER, Default::default())?;
    let key = Key { stamp: engine.session().stamp(), request: 1, tx_id: 1 };
    let begin = Begin {
        key,
        scope: Scope {
            target: Target::Vectors,
            layer,
            group: 0,
            step: 1,
            covered_box: view.device_box,
        },
        expected: None,
    };
    let (plan, feed) = d.prepare(begin, view)?;
    let mut peak = usage(b);
    let mut misses = 0;
    eprint!(" {:?} parts={} ", plan.admission, plan.parts.len());
    let mut run = engine.start(begin, plan)?;
    loop {
        let progress = run.advance(key, feed)?;
        peak = peak.max(usage(b));
        match progress {
            Progress::Pending | Progress::Retry(_) => {}
            Progress::Missing(n) => {
                feed.supply(n)?;
                misses += 1;
            }
            Progress::Ready(p) => {
                eprint!(
                    "budget={peak} reads={misses} step={} frames={} ",
                    p.report.scope.step,
                    p.batch.frames().len()
                );
                return Ok(p.report.scope.target);
            }
        }
    }
}
#[test]
#[ignore]
fn mpw() {
    let Some(paths) = std::env::var_os("LAYLARK_STRESS_GDS") else { return };
    for p in std::env::split_paths(&paths) {
        let b = Budget::new(
            laylark_view::budget::Usage { limit: 256 << 20, ..Default::default() },
            None,
        )
        .unwrap();
        let t = Instant::now();
        eprintln!("opening {:?}", p.file_name());
        let mut d = GdsDesign::open(&b, p).unwrap();
        let elapsed = t.elapsed();
        let data = &d.data;
        let graph = &data.graph;
        let stats = &data.stats;
        let root = graph.roots()[0];
        let big = data.file.stamp.0 > 1 << 30;
        let Extent::Known(bounds) = graph.node(root).unwrap().extent else { panic!() };
        let total: u64 =
            data.index.structures.values().map(|s| data.segments[&s.segment].element_count()).sum();
        eprintln!(
            "open={:?} side={} root={:?} layers={} pages={} total={total} nonD4={} large={} max={} fractional={} disk={} chunks={} names={}",
            elapsed,
            data.bytes.len(),
            graph
                .roots()
                .iter()
                .map(|&r| (
                    r,
                    String::from_utf8_lossy(graph.node(r).unwrap().name),
                    graph.node(r).unwrap().extent
                ))
                .collect::<Vec<_>>(),
            graph.layers().len(),
            data.index.structures.values().map(|s| s.pages.len()).sum::<usize>(),
            stats.non_d4,
            stats.large_arrays,
            stats.max_array,
            stats.fractional,
            data.cells.iter().filter(|v| !v.chunks.is_empty()).count(),
            data.cells.iter().map(|v| v.chunks.len()).sum::<usize>(),
            data.names.len()
        );
        let t = Instant::now();
        let inventory = data.layout().inventory().unwrap();
        eprintln!("inventory={} time={:?}", inventory.len(), t.elapsed());
        drop(inventory);
        let center: [i64; 2] = std::array::from_fn(|i| (bounds.min[i] + bounds.max[i]) / 2);
        let ratio = |num| Ratio { num, den: 1 };
        let mut view = Viewport {
            grid: Grid {
                center: center.map(ratio),
                dbu_per_pixel: ratio(1),
                dpr: ratio(1),
                offset: [0; 2],
                cross_width: 1,
                halo: false,
            },
            device_box: Bounds { min: [0; 2], max: [512; 2] },
            credit: 32 << 20,
        };
        let width = (0..2).map(|i| bounds.max[i] - bounds.min[i]).max().unwrap();
        let layers: &[(u16, u16)] = if big {
            &[(0, 0), (1, 0), (16, 0), (117, 2), (127, 0), (31, 1), (255, 52)]
        } else {
            &[(0, 0), (16, 1), (34, 0), (2, 0), (50, 0)]
        };
        let mut fit_bitmap = false;
        let mut zoom_vectors = false;
        for zoom in [1, 100] {
            view.grid.dbu_per_pixel = ratio((width + 512 * zoom - 1) / (512 * zoom));
            for &(l, dt) in layers {
                let layer = Layer(l, dt);
                let expanded =
                    d.data.cells[root as usize].expanded.get(&layer).copied().unwrap_or(0);
                let unique = d
                    .data
                    .index
                    .structures
                    .values()
                    .flat_map(|s| d.data.segments[&s.segment].directory())
                    .filter(|p| p.layer_bounds.iter().any(|b| b.layer == layer))
                    .count();
                let t = Instant::now();
                eprint!("zoom={zoom} layer={l}/{dt} unique={unique} expanded={expanded} ");
                let result = measure(&mut d, Layer(l, dt), view);
                eprintln!("result={result:?} {:?}", t.elapsed());
                match result {
                    Ok(Target::Tiles { .. }) if zoom == 1 => fit_bitmap = true,
                    Ok(Target::Vectors) if zoom == 100 && !d.parts.rows.is_empty() => {
                        zoom_vectors = true
                    }
                    Ok(_) | Err(Error::Reduce) => {}
                    Err(e) => panic!("unexpected render failure: {e:?}"),
                }
            }
        }
        assert!(fit_bitmap && zoom_vectors);
        assert!(matches!(d.request("/gds", b""), Err(413)));
        let mut engine = Engine::open(&b, view, OFFER, OFFER, Default::default()).unwrap();
        let [x, y] = center;
        for (id, fields) in [
            (
                1,
                format!(
                    r#""op":"pick","root":{root},"window":["{}","{}","{}","{}"],"layers":[[0,0]],"mode":"through","limit":4,"max_depth":64,"path_scratch":"1048576""#,
                    x - 5,
                    y - 5,
                    x + 5,
                    y + 5
                ),
            ),
            (2, format!(r#""op":"exact","node":{root},"ordinal":"0""#)),
        ] {
            d.data.loaded.clear();
            let json = Json::parse(&format!(
                r#"{{"revision":"1","view":"1","request":"{id}","group":0,{fields}}}"#
            ))
            .unwrap();
            let ticket = control::ticket(&json).unwrap();
            let t = Instant::now();
            let r = crate::run_query(&mut engine, &b, ticket, &json, d.query_source()).unwrap();
            assert!(r.contains(r#""status":"ok""#) || r.contains(r#""stage":"exact""#), "{r}");
            assert!((1..=5).contains(&d.data.loaded.len()));
            if id == 1 {
                assert!(r.contains(r#""kind":"el""#));
            }
            eprintln!(
                "query={id} time={:?} pages={} ok={} hit={}",
                t.elapsed(),
                d.data.loaded.len(),
                r.contains(r#""status":"ok""#) || r.contains(r#""stage":"exact""#),
                r.contains(r#""kind":"el""#)
            );
        }
    }
}

#[test]
#[ignore]
fn wave_two() {
    use crate::{LayerJob, LayerOutcome};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let Some(paths) = std::env::var_os("LAYLARK_STRESS_GDS") else { return };
    let dir = PathBuf::from(
        std::env::var_os("LAYLARK_STRESS_CACHE").expect("set a temporary cache directory"),
    );
    let workers = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 16);
    for p in std::env::split_paths(&paths) {
        let budget = Budget::new(
            laylark_view::budget::Usage { limit: 512 << 20, ..Default::default() },
            None,
        )
        .unwrap();
        let cache = GdsCacheConfig { dir: dir.clone(), max_bytes: 1 << 30 };
        let hit = Arc::new(AtomicBool::new(false));
        let stages = Arc::new(Mutex::new(None));
        let t = Instant::now();
        let opts = GdsOptions {
            cache: Some(cache.clone()),
            progress: Some(Arc::new({
                let hit = hit.clone();
                move |v| {
                    let mut last = stages.lock().unwrap();
                    if *last != Some(v.stage) {
                        eprintln!("{:?} after {:?}", v.stage, t.elapsed());
                        *last = Some(v.stage);
                    }
                    if v.stage == OpenStage::Ready {
                        hit.store(v.cache_hit, Ordering::Relaxed);
                    }
                }
            })),
            ..Default::default()
        };
        let before = gds_cache_stats(&dir, cache.max_bytes).unwrap();
        let cold = GdsDesign::open_with_options(&budget, p.clone(), opts.clone()).unwrap();
        let opened = t.elapsed();
        assert!(!hit.load(Ordering::Relaxed));
        let content = cold.content;
        let inventory = cold.data.layout().inventory().unwrap();
        let size = cold.data.bytes.len();
        drop(cold);
        let cached =
            gds_cache_stats(&dir, cache.max_bytes).unwrap().total_bytes - before.total_bytes;
        let warm = Instant::now();
        let d = GdsDesign::open_with_options(&budget, p.clone(), opts).unwrap();
        let hot = warm.elapsed();
        assert!(hit.load(Ordering::Relaxed));
        assert_eq!(content, d.content);
        assert_eq!(inventory, d.data.layout().inventory().unwrap());
        eprintln!(
            "file={:?} workers={workers} cold={opened:?} hot={hot:?} cache={cached} LLRC={size} inventory={}",
            p.file_name(),
            inventory.len()
        );
        drop(inventory);
        let graph = &d.data.graph;
        let big = d.data.file.stamp.0 > 1 << 30;
        let Extent::Known(bounds) = graph.node(graph.roots()[0]).unwrap().extent else { panic!() };
        let width = (0..2).map(|i| bounds.max[i] - bounds.min[i]).max().unwrap();
        let ratio = |num| Ratio { num, den: 1 };
        let view = Viewport {
            device_box: Bounds { min: [0; 2], max: [512; 2] },
            credit: 32 << 20,
            grid: Grid {
                center: std::array::from_fn(|i| ratio((bounds.min[i] + bounds.max[i]) / 2)),
                dbu_per_pixel: ratio((width + 511) / 512),
                dpr: ratio(1),
                offset: [0; 2],
                cross_width: 1,
                halo: false,
            },
        };
        let layers = if big {
            vec![
                Layer(0, 0),
                Layer(1, 0),
                Layer(16, 0),
                Layer(117, 2),
                Layer(127, 0),
                Layer(31, 1),
                Layer(255, 52),
            ]
        } else {
            graph.layers().to_vec()
        };
        for step in [Some(4), None] {
            let jobs: Vec<_> = layers
                .iter()
                .map(|&layer| LayerJob {
                    layer,
                    bitmap: true,
                    prefer_vectors: false,
                    whole_scope: false,
                    preview_step: step,
                    focus_box: None,
                    streamed_only: false,
                    covered_box: view.device_box,
                })
                .collect();
            let start = Instant::now();
            let (mut ready, mut reduced, mut errors, mut total) = (0, 0, 0, 0);
            let mut first = None;
            d.render_layers_parallel(
                view,
                &jobs,
                512 << 20,
                workers,
                &AtomicBool::new(false),
                |r| match r.outcome {
                    LayerOutcome::Ready { lldb, step: s, bitmap } => {
                        first.get_or_insert(start.elapsed());
                        assert!(bitmap);
                        if let Some(step) = step {
                            assert_eq!(s, step);
                        }
                        total += lldb.len();
                        ready += 1;
                    }
                    LayerOutcome::Reduce | LayerOutcome::Unsupported => reduced += 1,
                    LayerOutcome::Error(e) => {
                        errors += 1;
                        eprintln!("layer {:?} error {e}", r.layer);
                    }
                    LayerOutcome::Cancelled => panic!(),
                },
            )
            .unwrap();
            eprintln!(
                "layers={} step={step:?} elapsed={:?} first={first:?} ready={ready} reduce={reduced} errors={errors} packet_bytes={total}",
                jobs.len(),
                start.elapsed()
            );
            assert!(ready > 0);
        }
        drop(d);
        if big {
            let cancel = Arc::new(AtomicBool::new(false));
            let when = Arc::new(Mutex::new(None));
            let flag = cancel.clone();
            let mark = when.clone();
            let r = GdsDesign::open_with_options(
                &budget,
                p,
                GdsOptions {
                    cancel: Some(cancel),
                    progress: Some(Arc::new(move |v| {
                        if v.stage == OpenStage::Indexing && v.bytes_done > 2 << 20 {
                            *mark.lock().unwrap() = Some(Instant::now());
                            flag.store(true, Ordering::Relaxed);
                        }
                    })),
                    ..Default::default()
                },
            );
            assert_eq!(r.err().unwrap().kind(), io::ErrorKind::Interrupted);
            eprintln!("open cancellation={:?}", when.lock().unwrap().unwrap().elapsed());
        }
    }
}
