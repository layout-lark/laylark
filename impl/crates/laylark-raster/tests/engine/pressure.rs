use super::*;

#[test]
fn deterministic_pressure_ladder() -> std::io::Result<()> {
    let (seg, bytes) = seal(8, false);
    let parts = [Part::Page(page(&seg))];
    let mut trace = String::new();
    trace.try_reserve(8192).unwrap();
    let mut seen = [false; 4];
    for limit in [40_000, 2600, 1600, 1350, 1260, 1200, 1100, 900, 400] {
        let b = budget(limit);
        let pin = b.reserve(Class::Pinned, bytes.len() as u64).unwrap();
        let data =
            Data { segment: Some(&seg), bytes: Some(InputBytes::pinned(&pin, &bytes).unwrap()) };
        let mut e = open(&b);
        let req = begin(&e, 1, Target::Vectors);
        let mut r = e.start(req, plan(&parts)).unwrap();
        write!(trace, "{limit}").unwrap();
        loop {
            match r.advance(req.key, &data) {
                Ok(Progress::Pending) => continue,
                Ok(Progress::Retry(report)) => {
                    assert_eq!(b.charged(Class::Transfer), 0);
                    write!(trace, " retry:{}:{:?}", report.scope.step, report.reason).unwrap();
                }
                Ok(Progress::Ready(p)) => {
                    let scope = p.report.scope;
                    let level = if scope.target == Target::Vectors {
                        0
                    } else if scope.step == 1 {
                        1
                    } else {
                        2
                    };
                    seen[level] = true;
                    writeln!(trace, " ready:{level}:{}:{:?}", scope.step, p.stats).unwrap();
                    for f in p.batch.frames() {
                        let block = DisplayBlock::decode(f.bytes(), u64::MAX).unwrap();
                        assert!(matches!(
                            (level, block.payload),
                            (0, Payload::Vectors { .. }) | (1..=2, Payload::Tile { .. })
                        ));
                    }
                    break;
                }
                Err(Error::Reduce) => {
                    seen[3] = true;
                    assert_eq!(b.charged(Class::Transfer), 0);
                    assert_eq!(b.charged(Class::Display), 0);
                    assert_eq!(b.charged(Class::Scratch), 0);
                    assert!(matches!(r.advance(req.key, &data), Err(Error::Stale)));
                    writeln!(trace, " reduce").unwrap();
                    break;
                }
                _ => panic!("unexpected pressure event"),
            }
        }
    }
    assert_eq!(seen, [true; 4], "{trace}");
    laylark_testkit::record_equal!("engine/pressure.txt", trace.as_bytes())
}

#[test]
fn evict_offscreen_then_retry_and_respect_zero_work() -> std::io::Result<()> {
    let b = budget(10_000);
    let mut e = open(&b);
    let (s, bytes) = seal(1, false);
    let pin = b.reserve(Class::Pinned, bytes.len() as u64).unwrap();
    let data = Data { segment: Some(&s), bytes: Some(InputBytes::pinned(&pin, &bytes).unwrap()) };
    let parts = [Part::Page(page(&s))];
    let mut req = begin(&e, 1, TILES);
    req.scope.covered_box = Bounds { min: [32, 0], max: [64, 32] };
    let mut p = plan(&parts);
    p.work = 0;
    assert!(matches!(e.start(req, p), Err(Error::Reduce)));
    drop(finish(e.start(req, plan(&parts)).unwrap(), &data).unwrap());
    assert_eq!(b.charged(Class::Scratch), 768);
    b.update(Usage { limit: 2000, ..Usage::default() }).unwrap();
    let output = finish(e.start(begin(&e, 2, TILES), plan(&parts)).unwrap(), &data).unwrap();
    assert_eq!(output.stats.evictions, 1);
    assert_eq!(output.stats.retries, 1);
    assert_eq!(output.report.scope.step, 1);
    let mut trace = String::new();
    trace.try_reserve(1024).unwrap();
    writeln!(trace, "{:?} {}", output.stats, output.report).unwrap();
    laylark_testkit::record_equal!("engine/evict.txt", trace.as_bytes())
}

#[test]
fn cancellation_and_credit_exhaustion_never_publish_prefixes() {
    let b = budget(50_000);
    let mut e = open(&b);
    let parts = [Part::Device(e.session().stamp(), laylark_raster::Shape::Rect([1, 1], [31, 31]))];
    let mut p = plan(&parts);
    p.tile_samples = [16, 16];
    let req = begin(&e, 1, TILES);
    let mut r = e.start(req, p).unwrap();
    let d = Data::default();
    for _ in 0..4 {
        assert!(matches!(r.advance(req.key, &d), Ok(Progress::Pending)));
    }
    assert!(b.charged(Class::Transfer) > 0);
    let wrong = Key { tx_id: 2, ..req.key };
    assert!(matches!(r.advance(wrong, &d), Err(Error::Stale)));
    let json =
        Json::parse(r#"{"op":"cancel","revision":"1","view":"1","request":"1","tx_id":"1"}"#)
            .unwrap();
    assert!(matches!(r.control(&json), Ok(Event::Cancelled(_))));
    assert!(matches!(r.advance(req.key, &d), Err(Error::Stale)));
    assert_eq!(b.charged(Class::Transfer), 0);
    drop(r);
    assert!(matches!(e.start(req, p), Err(Error::Stale)));
    let json=Json::parse(r#"{"op":"budget","credit":"60","limit":"50000","kernel":"0","evaluator":"0","serial_minimum":"0","cpu":"0","gpu":"0"}"#).unwrap();
    e.control(&json, None).unwrap();
    assert!(matches!(finish(e.start(begin(&e, 2, TILES), p).unwrap(), &d), Err(Error::Reduce)));
    assert_eq!(b.charged(Class::Transfer), 0);
    assert_eq!(b.charged(Class::Display), 0);
}

#[test]
fn one_byte_below_admission_and_failed_input_do_not_clear_display() {
    let b = budget(64);
    let mut e = open(&b);
    let mut req = begin(&e, 1, Target::Tiles { plane_mask: 1 });
    req.scope.covered_box = Bounds { min: [0, 0], max: [16, 32] };
    let mut p = plan(&[]);
    p.steps = &[1];
    let old = finish(e.start(req, p).unwrap(), &Data::default()).unwrap();
    assert!(old.batch.frames().is_empty());
    assert_eq!(b.charged(Class::Scratch), 64);
    b.update(Usage { limit: 63, ..Default::default() }).unwrap();
    req.key.request = 2;
    req.key.tx_id = 2;
    assert!(matches!(finish(e.start(req, p).unwrap(), &Data::default()), Err(Error::Reduce)));
    assert_eq!(b.charged(Class::Scratch), 64);
    b.update(Usage { limit: 4096, ..Default::default() }).unwrap();
    let json = |msg: Message<'_>| Json::parse(&msg.to_string()).unwrap();
    req.key.request = 3;
    req.key.tx_id = 3;
    e.control(&json(Message::Begin(req, Quality::Exact)), None).unwrap();
    assert!(e.control(&json(Message::Frame(req.key, 0, &[])), None).is_err());
    assert!(matches!(e.control(&json(Message::Commit(req.key, 0)), None), Err(Error::Stale)));
    assert_eq!(b.charged(Class::Transfer), 0);
}
