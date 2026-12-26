//! Replay the prototype's viewport requests with their original cache weights.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::Arc,
};

use laylark_record::{
    Hash,
    blob::{BlobStore, MemoryBlobStore},
    cache::{Admission, CacheClass, CacheStats, Level2, available_bytes, trim_store},
};
use laylark_testkit::{read_text, record_equal};

#[test]
fn lru_keeps_pins_refreshes_neighbors_and_spills_by_class() -> std::io::Result<()> {
    use CacheClass::{LargeArguments, Ordinary};
    let bytes = [b"aaa", b"bbb", b"ccc", b"ddd", b"eee", b"fff"];
    let [a, b, c, d, e, f] = bytes.map(|bytes| Hash::of(bytes));
    let store = MemoryBlobStore::default();
    let mut cache = Level2::new(available_bytes(30, 10, 3, 5));
    for (ordinal, class) in [LargeArguments, Ordinary, Ordinary, Ordinary].into_iter().enumerate() {
        cache
            .insert(Hash::of(bytes[ordinal]), Arc::from(bytes[ordinal].as_slice()), class, None)
            .unwrap();
    }
    let lease = cache.pin(c).unwrap();
    cache.set_viewport([d], [b]);
    assert_eq!(
        cache.insert(e, Arc::from(bytes[4].as_slice()), Ordinary, Some(&store)).unwrap(),
        Admission::Cached
    );
    assert!(cache.get(a).is_some());
    assert!(cache.get(b).is_none());
    let mut out =
        store.list().unwrap().into_iter().flat_map(|info| info.hash.0).collect::<Vec<_>>();
    assert_eq!(out, b.0);
    cache.set_viewport([d, a, e], []);
    assert_eq!(
        cache.insert(f, Arc::from(bytes[5].as_slice()), Ordinary, Some(&store)).unwrap(),
        Admission::Bitmap
    );
    assert!(!cache.resize(6, Some(&store)).unwrap());
    assert_eq!(cache.used(), 12);
    drop(lease);
    cache.set_viewport([d], []);
    assert!(cache.resize(6, Some(&store)).unwrap());
    assert_eq!(cache.used(), 6);
    assert!(cache.pin(a).is_some());
    assert!(cache.pin(d).is_some());
    assert_eq!(trim_store(&store, 3, &[b, c, e], &BTreeSet::from([e])).unwrap(), 3);
    assert_eq!(store.list().unwrap()[0].hash, e);
    let stats = cache.stats();
    for value in [stats.hits, stats.misses, stats.evictions, stats.bypasses] {
        out.extend(value.to_le_bytes());
    }
    assert_eq!(stats, CacheStats { hits: 1, misses: 1, evictions: 3, bypasses: 1 });
    let mut ring = Level2::new(6);
    ring.insert(a, Arc::from(bytes[0].as_slice()), Ordinary, None).unwrap();
    ring.insert(b, Arc::from(bytes[1].as_slice()), Ordinary, None).unwrap();
    ring.set_viewport([], [a]);
    ring.insert(c, Arc::from(bytes[2].as_slice()), Ordinary, None).unwrap();
    assert!(ring.pin(a).is_some());
    assert!(ring.pin(b).is_none());
    out.extend(a.0);
    record_equal!("cache/eviction.bin", &out)
}

#[test]
#[ignore = "capture ER0 traces with tools/difftest/drivers/record/cache_trace.py"]
fn er0_disk_lru() -> std::io::Result<()> {
    let trace = read_text("impl/target/record/cache-trace/trace.tsv");
    assert!(!trace.trim().is_empty());
    let mut report = String::from(
        "case\tcapacity_percent\tER0_hits\tL2_hits\tER0_misses\tL2_misses\tER0_evictions\tL2_evictions\tER0_bytes_read\tL2_bytes_read\tER0_evicted_pinned\tL2_bitmap\n",
    );
    let mut case = "";
    let mut items = BTreeMap::new();
    let mut hashes = BTreeSet::new();
    let mut views = Vec::new();
    let mut runs = Vec::new();
    for line in trace.lines() {
        let mut fields = line.split('\t');
        match fields.next().unwrap() {
            "case" => case = fields.next().unwrap(),
            "item" => {
                let id = fields.next().unwrap().parse::<u64>().unwrap();
                let length = fields.next().unwrap().parse::<usize>().unwrap();
                // Replay needs the same byte weights and distinct addresses, with no actual geometry.
                let seed = id.to_le_bytes();
                let bytes: Arc<[u8]> = seed.into_iter().cycle().take(length).collect();
                let hash = Hash::of(&bytes);
                assert!(hashes.insert(hash), "fixture item collision in {case}");
                items.insert(id, (hash, bytes));
            }
            "view" => views.push(fields.map(|id| id.parse().unwrap()).collect::<Vec<_>>()),
            "run" => runs.push(fields.map(|n| n.parse().unwrap()).collect::<Vec<u64>>()),
            "end" => {
                for run in &runs {
                    let [percent, capacity, hits, misses, evictions, read, broken_pins] =
                        run.as_slice()
                    else {
                        panic!("invalid ER0 run");
                    };
                    let (actual, bytes_read) = replay(*capacity, &views, &items);
                    if *broken_pins == 0 {
                        assert_eq!(
                            (actual.hits, actual.misses, actual.evictions, bytes_read),
                            (*hits, *misses, *evictions, *read),
                            "{case} at {percent}%"
                        );
                    } else {
                        assert!(
                            actual.bypasses > 0,
                            "{case} at {percent}% must signal bitmap pressure"
                        );
                    }
                    writeln!(report, "{case}\t{percent}\t{hits}\t{}\t{misses}\t{}\t{evictions}\t{}\t{read}\t{bytes_read}\t{broken_pins}\t{}",
                             actual.hits, actual.misses, actual.evictions, actual.bypasses).unwrap();
                }
                items.clear();
                hashes.clear();
                views.clear();
                runs.clear();
            }
            _ => panic!("unexpected ER0 trace row"),
        }
    }
    record_equal!("cache-trace/comparison.tsv", report.as_bytes())
}

fn replay(
    capacity: u64,
    views: &[Vec<u64>],
    items: &BTreeMap<u64, (Hash, Arc<[u8]>)>,
) -> (CacheStats, u64) {
    let mut cache = Level2::new(capacity);
    let mut bytes_read = 0;
    for view in views {
        cache.set_viewport([], []);
        let mut retained = BTreeSet::new();
        for id in view {
            let (hash, bytes) = &items[id];
            cache.add_visible(*hash);
            if cache.get(*hash).is_none() {
                bytes_read += u64::try_from(bytes.len()).unwrap();
                if cache.insert(*hash, bytes.clone(), CacheClass::Ordinary, None).unwrap()
                    == Admission::Bitmap
                {
                    continue;
                }
            }
            retained.insert(*hash);
            assert!(cache.used() <= capacity);
        }
        assert!(retained.into_iter().all(|hash| cache.pin(hash).is_some()));
    }
    (cache.stats(), bytes_read)
}
