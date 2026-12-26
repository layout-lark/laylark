use laylark_record::{
    Hash, RecordError, Result,
    blob::{BlobInfo, BlobStage, BlobStore, MemoryBlobStore, ReadAt},
    cache::{Admission, CacheClass, Pressure},
};
use laylark_view::{
    Error,
    budget::{Budget, Class, Usage},
};
use std::{
    cell::Cell,
    io::{self, Write},
    mem::ManuallyDrop,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Get(Hash),
    Stage,
    Write,
    Commit,
}

type Hook<'a> = &'a dyn Fn(Event) -> Result<()>;

#[derive(Default)]
struct Store<'a> {
    hook: Cell<Option<Hook<'a>>>,
    blobs: MemoryBlobStore,
}

struct Stage<'a> {
    inner: Box<dyn BlobStage + 'a>,
    hook: Hook<'a>,
}

impl Write for Stage<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        (self.hook)(Event::Write).map_err(io::Error::other)?;
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl BlobStage for Stage<'_> {
    fn commit(self: Box<Self>, info: BlobInfo) -> Result<()> {
        (self.hook)(Event::Commit)?;
        self.inner.commit(info)
    }
}

impl BlobStore for Store<'_> {
    fn get(&self, hash: Hash) -> Result<Option<Box<dyn ReadAt + '_>>> {
        (self.hook.get().unwrap())(Event::Get(hash))?;
        self.blobs.get(hash)
    }
    fn stage(&self) -> Result<Box<dyn BlobStage + '_>> {
        let hook = self.hook.get().unwrap();
        hook(Event::Stage)?;
        Ok(Box::new(Stage { inner: self.blobs.stage()?, hook }))
    }
    fn list(&self) -> Result<Vec<BlobInfo>> {
        self.blobs.list()
    }
    fn delete(&self, hash: Hash) -> Result<()> {
        self.blobs.delete(hash)
    }
}

fn budget<'a>(store: &'a Store<'a>, limit: u64) -> Budget<'a> {
    Budget::new(Usage { limit, ..Usage::default() }, Some(store)).unwrap()
}

fn cache(b: &Budget<'_>, bytes: &[u8]) -> Hash {
    let h = Hash::of(bytes);
    assert_eq!(b.cache(h, bytes.into(), CacheClass::Ordinary).unwrap(), Admission::Cached);
    h
}

#[test]
fn stage_can_reserve_scratch() {
    let store = Store::default();
    let b = budget(&store, 1024);
    let h = cache(&b, &[1; 512]);
    let calls = Cell::new(0);
    let hook = |_| {
        calls.set(calls.get() + 1);
        assert_eq!(b.cached_bytes(), 512);
        assert_eq!(b.pressure().unwrap(), Pressure::Fits);
        let _scratch = b.reserve(Class::Scratch, 16).unwrap();
        assert_eq!(b.update(b.usage()).unwrap(), Pressure::Fits);
        assert_eq!(b.pin(h).unwrap().bytes(), &[1; 512]);
        assert_eq!(cache(&b, &[1; 512]), h);
        Ok(())
    };
    store.hook.set(Some(&hook));
    let held = b.reserve(Class::Scratch, 768).unwrap();
    assert_eq!(calls.get(), 4);
    assert_eq!(b.cached_bytes(), 0);
    assert_eq!(b.charged(Class::Scratch), 768);
    assert!(store.blobs.get(h).unwrap().is_some());
    drop(held);
    assert_eq!(b.charged(Class::Scratch), 0);
}

#[test]
fn admission_rechecks_pins_and_entries_added_by_callbacks() {
    let store = Store::default();
    let b = budget(&store, 12);
    let a = cache(&b, b"aaaa");
    let other = cache(&b, b"bbbb");
    let pin = Cell::new(None);
    let hook = |event| {
        if event == Event::Get(a) {
            pin.set(Some(b.pin(a).unwrap()));
            cache(&b, b"cccc");
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    let incoming = cache(&b, b"12345678");
    assert_eq!(b.cached_bytes(), 12);
    assert!(b.pin(incoming).is_some());
    assert!(b.pin(a).is_some());
    assert_eq!(pin.take().unwrap().bytes(), b"aaaa");
    for h in [other, Hash::of(b"cccc")] {
        assert!(b.pin(h).is_none());
        assert!(store.blobs.get(h).unwrap().is_some());
    }
}

#[test]
fn reservation_uses_current_charges_after_stage() {
    let store = Store::default();
    let b = budget(&store, 12);
    let a = cache(&b, b"aaaa");
    let other = cache(&b, b"bbbb");
    // Break the drop-order cycle between the hook and its lease. Release it explicitly below.
    let nested = Cell::new(ManuallyDrop::new(None));
    let hook = |event| {
        if event == Event::Stage && b.charged(Class::Scratch) == 0 {
            nested.set(ManuallyDrop::new(Some(b.reserve(Class::Scratch, 2).unwrap())));
            b.update(Usage { limit: 10, ..b.usage() }).unwrap();
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    let held = b.reserve(Class::Scratch, 5).unwrap();
    assert_eq!(b.usage().limit, 10);
    assert_eq!(b.cached_bytes(), 0);
    assert_eq!(b.charged(Class::Scratch), 7);
    for h in [a, other] {
        assert!(store.blobs.get(h).unwrap().is_some());
    }
    drop(held);
    assert_eq!(b.charged(Class::Scratch), 2);
    drop(ManuallyDrop::into_inner(nested.take()));
    assert_eq!(b.charged(Class::Scratch), 0);
}

#[test]
fn failed_spill_keeps_all_residents_and_live_leases() {
    for admission in [false, true] {
        for failure in [Event::Get(Hash::of(b"bbbb")), Event::Stage, Event::Write, Event::Commit] {
            let store = Store::default();
            let b = budget(&store, 10);
            let held = b.reserve(Class::Decoded, 2).unwrap();
            let first = cache(&b, b"aaaa");
            let second = cache(&b, b"bbbb");
            let hook = |event| {
                if event == failure && store.blobs.get(first)?.is_some() {
                    return Err(io::Error::other("storage unavailable").into());
                }
                Ok(())
            };
            store.hook.set(Some(&hook));
            let result = if admission {
                b.cache(Hash::of(b"12345"), b"12345".as_slice().into(), CacheClass::Ordinary)
                    .map(drop)
            } else {
                b.reserve(Class::Decoded, 5).map(drop)
            };
            assert!(matches!(result, Err(Error::Record(RecordError::Io(_)))));
            assert_eq!(b.cached_bytes(), 8);
            assert_eq!(b.pin(first).unwrap().bytes(), b"aaaa");
            assert_eq!(b.pin(second).unwrap().bytes(), b"bbbb");
            assert_eq!(b.charged(Class::Decoded), 2);
            drop(held);
            assert_eq!(b.charged(Class::Decoded), 0);
        }
    }
}

#[test]
fn shrink_during_admission_keeps_both_entries_on_second_spill_failure() {
    let second = Hash::of(b"bbbb");
    for failure in [Event::Get(second), Event::Stage, Event::Write, Event::Commit] {
        let store = Store::default();
        let b = budget(&store, 8);
        let first = cache(&b, b"aaaa");
        cache(&b, b"bbbb");
        let hook = |event| {
            if event == Event::Get(first) && b.usage().limit == 8 {
                let _a = b.pin(first).unwrap();
                let _b = b.pin(second).unwrap();
                assert_eq!(b.update(Usage { limit: 4, ..b.usage() }).unwrap(), Pressure::Reduce);
            }
            if event == failure && store.blobs.get(first)?.is_some() {
                return Err(io::Error::other("second spill failed").into());
            }
            Ok(())
        };
        store.hook.set(Some(&hook));
        let bytes = b"cccc".as_slice();
        assert!(matches!(
            b.cache(Hash::of(bytes), bytes.into(), CacheClass::Ordinary),
            Err(Error::Record(RecordError::Io(_)))
        ));
        assert_eq!(b.cached_bytes(), 8, "{failure:?}");
        assert_eq!(b.pin(first).unwrap().bytes(), b"aaaa");
        assert_eq!(b.pin(second).unwrap().bytes(), b"bbbb");
    }
}

#[test]
fn shrink_with_a_remaining_pin_cancels_the_whole_admission() {
    let store = Store::default();
    let b = budget(&store, 8);
    let first = cache(&b, b"aaaa");
    let second = cache(&b, b"bbbb");
    let pin = Cell::new(None);
    let hook = |event| {
        if event == Event::Get(first) && b.usage().limit == 8 {
            let _a = b.pin(first).unwrap();
            pin.set(b.pin(second));
            assert_eq!(b.update(Usage { limit: 4, ..b.usage() }).unwrap(), Pressure::Reduce);
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    let bytes = b"cccc".as_slice();
    assert_eq!(
        b.cache(Hash::of(bytes), bytes.into(), CacheClass::Ordinary).unwrap(),
        Admission::Bitmap
    );
    assert_eq!(b.cached_bytes(), 8);
    assert!(store.list().unwrap().is_empty());
    assert!(b.pin(first).is_some());
    assert_eq!(pin.take().unwrap().bytes(), b"bbbb");
    assert_eq!(b.pressure().unwrap(), Pressure::Fits);
    assert_eq!(b.cached_bytes(), 4);
}

#[test]
fn newer_update_restoring_the_original_limit_supersedes_a_pending_shrink() {
    let store = Store::default();
    let b = budget(&store, 4);
    let h = cache(&b, b"aaaa");
    let hook = |event| {
        if event == Event::Stage {
            for limit in [8, 4] {
                assert_eq!(b.update(Usage { limit, ..b.usage() }).unwrap(), Pressure::Fits);
            }
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    assert_eq!(b.update(Usage::default()).unwrap(), Pressure::Fits);
    assert_eq!(b.usage().limit, 4);
    assert!(b.pin(h).is_some());
}

#[test]
fn a_get_miss_does_not_start_an_obsolete_write() {
    for pin_candidate in [true, false] {
        let store = Store::default();
        let b = budget(&store, 4);
        let h = cache(&b, b"aaaa");
        let pin = Cell::new(None);
        let hook = |event| {
            if event == Event::Get(h) {
                if pin_candidate {
                    pin.set(b.pin(h));
                } else {
                    b.update(Usage { limit: 8, ..b.usage() }).unwrap();
                }
            } else {
                return Err(io::Error::other("unexpected write").into());
            }
            Ok(())
        };
        store.hook.set(Some(&hook));
        let bytes = b"bbbb".as_slice();
        let expected = if pin_candidate { Admission::Bitmap } else { Admission::Cached };
        assert_eq!(b.cache(Hash::of(bytes), bytes.into(), CacheClass::Ordinary).unwrap(), expected);
        assert!(b.pin(h).is_some());
        assert!(store.list().unwrap().is_empty());
    }
}

#[test]
fn a_miss_rechecks_reservation_pressure_before_writing() {
    let store = Store::default();
    let b = budget(&store, 4);
    let h = cache(&b, b"aaaa");
    let hook = |event| {
        assert_eq!(event, Event::Get(h));
        b.update(Usage { limit: 8, ..b.usage() }).unwrap();
        Ok(())
    };
    store.hook.set(Some(&hook));
    let held = b.reserve(Class::Scratch, 4).unwrap();
    assert_eq!(b.cached_bytes(), 4);
    assert_eq!(b.charged(Class::Scratch), 4);
    drop(held);
    assert_eq!(b.charged(Class::Scratch), 0);
}

#[test]
fn released_lease_expands_an_over_budget_admission_without_partial_eviction() {
    let store = Store::default();
    let b = budget(&store, 12);
    let held = b.reserve(Class::Scratch, 4).unwrap();
    let first = cache(&b, b"aaaa");
    let second = cache(&b, b"bbbb");
    let pins = [b.pin(first).unwrap(), b.pin(second).unwrap()];
    assert_eq!(b.update(Usage { limit: 6, ..b.usage() }).unwrap(), Pressure::Reduce);
    drop((pins, held));
    let hook = |event| {
        assert_eq!(b.cached_bytes(), 8);
        if let Event::Get(h) = event {
            assert_eq!(h, first);
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    cache(&b, b"cc");
    assert_eq!(b.cached_bytes(), 6);
    assert!(b.pin(second).is_some());
    assert!(store.blobs.get(first).unwrap().is_some());
}

#[test]
fn constantly_reordered_misses_consume_the_read_limit() {
    let store = Store::default();
    let b = budget(&store, 8);
    cache(&b, b"aaaa");
    cache(&b, b"bbbb");
    let calls = Cell::new(0);
    let hook = |event| {
        let Event::Get(h) = event else { panic!("obsolete write") };
        calls.set(calls.get() + 1);
        assert!(calls.get() <= 34);
        drop(b.pin(h).unwrap());
        Ok(())
    };
    store.hook.set(Some(&hook));
    assert!(matches!(b.reserve(Class::Decoded, 1), Err(Error::Reduce)));
    assert_eq!(calls.get(), 34);
    assert_eq!(b.cached_bytes(), 8);
    assert_eq!(b.charged(Class::Decoded), 0);
}

#[test]
fn duplicate_after_a_shrink_retains_the_requested_entry() {
    let store = Store::default();
    let b = budget(&store, 8);
    let first = cache(&b, b"aaaa");
    let second = cache(&b, b"bbbb");
    let pins = [b.pin(first).unwrap(), b.pin(second).unwrap()];
    assert_eq!(b.update(Usage { limit: 4, ..b.usage() }).unwrap(), Pressure::Reduce);
    drop(pins);
    store.hook.set(Some(&|_| Ok(())));
    cache(&b, b"aaaa");
    assert_eq!(b.cached_bytes(), 4);
    assert!(b.pin(first).is_some());
    assert!(store.blobs.get(first).unwrap().is_none());
    assert!(store.blobs.get(second).unwrap().is_some());
}

#[test]
fn impossible_admission_does_no_io_or_partial_eviction() {
    let store = Store::default();
    let b = budget(&store, 8);
    let a = cache(&b, b"aaaa");
    let pinned = b.pin(cache(&b, b"bbbb")).unwrap();
    store.hook.set(Some(&|_| panic!("unexpected spill")));
    let bytes = b"12345".as_slice();
    assert_eq!(
        b.cache(Hash::of(bytes), bytes.into(), CacheClass::Ordinary).unwrap(),
        Admission::Bitmap
    );
    assert!(matches!(
        b.cache(Hash::of(b"wrong"), bytes.into(), CacheClass::Ordinary),
        Err(Error::Record(RecordError::HashMismatch { .. }))
    ));
    assert_eq!(b.cached_bytes(), 8);
    assert!(b.pin(a).is_some());
    assert_eq!(pinned.bytes(), b"bbbb");
}

#[test]
fn nested_admission_can_replace_the_candidate() {
    let store = Store::default();
    let b = budget(&store, 4);
    let first = cache(&b, b"aaaa");
    let replaced = Cell::new(false);
    let hook = |event| {
        if event == Event::Get(first) && !replaced.replace(true) {
            cache(&b, b"bbbb");
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    cache(&b, b"cccc");
    assert_eq!(b.cached_bytes(), 4);
    assert!(store.blobs.get(first).unwrap().is_some());
    assert!(store.blobs.get(Hash::of(b"bbbb")).unwrap().is_some());
}

#[test]
fn pin_during_commit_blocks_reservation_until_released() {
    let store = Store::default();
    let b = budget(&store, 4);
    let hash = cache(&b, b"aaaa");
    let pin = Cell::new(None);
    let hook = |event| {
        if event == Event::Commit {
            pin.set(b.pin(hash));
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    assert!(matches!(b.reserve(Class::Scratch, 1), Err(Error::Reduce)));
    assert_eq!(b.charged(Class::Scratch), 0);
    assert_eq!(b.cached_bytes(), 4);
    drop(pin.take().unwrap());
    let _held = b.reserve(Class::Scratch, 1).unwrap();
    assert_eq!(b.cached_bytes(), 0);
}

#[test]
fn callbacks_cannot_extend_a_shrink_indefinitely() {
    let store = Store::default();
    let b = budget(&store, 1024);
    cache(&b, &[0]);
    let hook = |event| {
        if matches!(event, Event::Get(_)) {
            cache(&b, &[u8::try_from(b.cached_bytes()).unwrap()]);
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    assert!(matches!(b.update(Usage::default()), Err(Error::Reduce)));
    assert_eq!(b.usage().limit, 1024);
    assert!(b.pin(Hash::of(&[0])).is_some());
    store.hook.set(Some(&|_| Ok(())));
    assert_eq!(b.update(Usage::default()).unwrap(), Pressure::Fits);
    assert_eq!(b.cached_bytes(), 0);
}

#[test]
fn a_newer_host_budget_can_cancel_eviction() {
    let store = Store::default();
    let b = budget(&store, 4);
    let h = cache(&b, b"aaaa");
    let hook = |event| {
        if event == Event::Stage {
            b.update(Usage { limit: 8, ..b.usage() }).unwrap();
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    assert_eq!(b.update(Usage::default()).unwrap(), Pressure::Fits);
    assert_eq!(b.usage().limit, 8);
    assert!(b.pin(h).is_some());
}

#[test]
fn recursive_spills_stop_and_release_the_depth_guard() {
    let store = Store::default();
    let b = budget(&store, 4);
    let h = cache(&b, b"aaaa");
    let stopped = Cell::new(false);
    let hook = |event| {
        if event == Event::Get(h) {
            match b.reserve(Class::Scratch, 1) {
                Err(Error::Reduce) => stopped.set(true),
                Ok(lease) => drop(lease),
                Err(e) => panic!("{e:?}"),
            }
        }
        Ok(())
    };
    store.hook.set(Some(&hook));
    drop(b.reserve(Class::Scratch, 1).unwrap());
    assert!(stopped.get());
    assert_eq!(b.charged(Class::Scratch), 0);
    assert_eq!(b.cached_bytes(), 0);
    store.hook.set(Some(&|_| Ok(())));
    cache(&b, b"bbbb");
    drop(b.reserve(Class::Scratch, 1).unwrap());
}
