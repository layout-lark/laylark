//! Viewport-pinned LRU cache for immutable record payloads.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    Hash, RecordError, Result,
    blob::{BlobStore, ReadAt},
    verify_hash,
};

/// The two eviction classes, in eviction order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CacheClass {
    Ordinary,
    LargeArguments,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Cached,
    /// The viewer can use a bitmap when the visible geometry cannot fit.
    Bitmap,
}

/// An operation for which a scheduler may need to spill before taking exclusive access.
#[derive(Clone, Copy)]
pub enum SpillTarget<'a> {
    Resize(u64),
    Insert(Hash, &'a [u8]),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub bypasses: u64,
}

/// A pin for an independent consumer, such as a display readback.
#[derive(Debug)]
pub struct CachePin {
    _lease: Arc<()>,
}

struct Entry {
    bytes: Arc<[u8]>,
    class: CacheClass,
    last: u64,
    pin: Arc<()>,
}

/// Resident payload bytes available to L2 after accounting for other memory.
pub fn available_bytes(budget: u64, kernel: u64, evaluator: u64, workspace: u64) -> u64 {
    budget.saturating_sub(kernel).saturating_sub(evaluator).saturating_sub(workspace)
}

/// Session byte charges supplied by the scheduler. Shared bytes are charged once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Charges {
    pub budget: u64,
    pub kernel: u64,
    pub evaluator: u64,
    pub serial_minimum: u64,
    pub workspace: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pressure {
    Fits,
    /// Return control to the shared scheduler before allocating more workspace.
    Reduce,
    /// Only the irreducible serial evaluation chain can trigger this outcome.
    SerialLimit,
}

/// L2 owns cache entries. A viewport pin or a live consumer pin prevents eviction.
/// Callers can retain immutable byte snapshots independently of the cache budget.
pub struct Level2 {
    capacity: u64,
    used: u64,
    clock: u64,
    entries: BTreeMap<Hash, Entry>,
    order: BTreeSet<(CacheClass, u64, Hash)>,
    visible: BTreeSet<Hash>,
    stats: CacheStats,
}

impl Level2 {
    /// Reclaim unpinned L2 entries first. The caller owns viewer and evaluator leases.
    pub fn rebalance(&mut self, usage: Charges, spill: Option<&dyn BlobStore>) -> Result<Pressure> {
        let Charges { budget, kernel, evaluator, serial_minimum, workspace } = usage;
        if serial_minimum > evaluator {
            return Err(RecordError::Format("serial minimum exceeds evaluator charge"));
        }
        let capacity = available_bytes(budget, kernel, evaluator, workspace);
        let fits = self.resize(capacity, spill)?;
        let Some(remaining) = budget.checked_sub(kernel) else {
            return Ok(Pressure::SerialLimit);
        };
        if serial_minimum > remaining {
            return Ok(Pressure::SerialLimit);
        }
        if !fits || evaluator > remaining || workspace > remaining - evaluator {
            return Ok(Pressure::Reduce);
        }
        Ok(Pressure::Fits)
    }

    pub fn new(capacity: u64) -> Self {
        Self {
            capacity,
            used: 0,
            clock: 0,
            entries: BTreeMap::new(),
            order: BTreeSet::new(),
            visible: BTreeSet::new(),
            stats: CacheStats::default(),
        }
    }

    pub fn used(&self) -> u64 {
        self.used
    }
    pub fn resident_count(&self) -> usize {
        self.entries.len()
    }
    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    /// Replace viewport pins and refresh resident offscreen neighbors in the supplied
    /// order, with the most important neighbor last.
    pub fn set_viewport(
        &mut self,
        visible: impl IntoIterator<Item = Hash>,
        nearby: impl IntoIterator<Item = Hash>,
    ) {
        self.visible = visible.into_iter().collect();
        for hash in nearby {
            if !self.visible.contains(&hash) {
                self.touch(hash);
            }
        }
    }

    /// Pin an additional address as the current viewport discovers it.
    pub fn add_visible(&mut self, hash: Hash) {
        self.visible.insert(hash);
    }

    pub fn pin(&self, hash: Hash) -> Option<CachePin> {
        self.entries.get(&hash).map(|entry| CachePin { _lease: entry.pin.clone() })
    }

    pub fn get(&mut self, hash: Hash) -> Option<Arc<[u8]>> {
        self.touch(hash);
        if let Some(entry) = self.entries.get(&hash) {
            self.stats.hits = self.stats.hits.saturating_add(1);
            Some(entry.bytes.clone())
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            None
        }
    }

    /// Admit immutable content. An optional L3 store receives victims before removal.
    /// If pins make admission impossible, leave existing entries in place.
    pub fn insert(
        &mut self,
        hash: Hash,
        bytes: Arc<[u8]>,
        class: CacheClass,
        spill: Option<&dyn BlobStore>,
    ) -> Result<Admission> {
        if self.entries.contains_key(&hash) {
            self.touch(hash);
            return Ok(Admission::Cached);
        }
        let length = bytes.length();
        if length > self.capacity {
            self.stats.bypasses = self.stats.bypasses.saturating_add(1);
            return Ok(Admission::Bitmap);
        }
        verify_hash(hash, &bytes)?;
        if !self.make_room(self.capacity - length, spill, true)? {
            self.stats.bypasses = self.stats.bypasses.saturating_add(1);
            return Ok(Admission::Bitmap);
        }
        let last = self.tick();
        self.used += length;
        self.order.insert((class, last, hash));
        self.entries.insert(hash, Entry { bytes, class, last, pin: Arc::new(()) });
        Ok(Admission::Cached)
    }

    /// A shrink evicts available candidates and may leave pinned bytes above capacity.
    pub fn resize(&mut self, capacity: u64, spill: Option<&dyn BlobStore>) -> Result<bool> {
        let fits = self.make_room(capacity, spill, false)?;
        self.capacity = capacity;
        Ok(fits)
    }

    fn unpinned(&self, hash: Hash) -> Option<&Entry> {
        let entry = self.entries.get(&hash)?;
        (!self.visible.contains(&hash) && Arc::strong_count(&entry.pin) == 1).then_some(entry)
    }

    /// Walk the unpinned LRU prefix needed for this target, stopping early on request.
    fn plan(&self, target: u64, mut visit: impl FnMut(Hash, &Entry) -> bool) -> u64 {
        let mut remaining = self.used;
        for &(_, _, hash) in &self.order {
            if remaining <= target {
                break;
            }
            if let Some(entry) = self.unpinned(hash) {
                remaining -= entry.bytes.length();
                if !visit(hash, entry) {
                    break;
                }
            }
        }
        remaining
    }

    /// Return one snapshot still needing storage for this operation. Recheck after each
    /// callback, then finish with `resize` or `insert` without a store. Deferring removal
    /// until then preserves all residents on I/O failure, even for a multi-entry spill.
    pub fn spill_candidate(
        &self,
        operation: SpillTarget<'_>,
        stored: &BTreeSet<Hash>,
    ) -> Result<Option<(Hash, Arc<[u8]>)>> {
        let target = match operation {
            SpillTarget::Resize(capacity) => capacity,
            SpillTarget::Insert(hash, bytes) => {
                let Some(target) = self.capacity.checked_sub(bytes.length()) else {
                    return Ok(None);
                };
                if self.used <= target || self.entries.contains_key(&hash) {
                    return Ok(None);
                }
                // Validate the immutable input before the first write, just as insert does.
                if stored.is_empty() {
                    verify_hash(hash, bytes)?;
                }
                target
            }
        };
        let all_or_none = matches!(operation, SpillTarget::Insert(..));
        let mut next = None;
        let remaining = self.plan(target, |hash, entry| {
            if next.is_none() && !stored.contains(&hash) {
                next = Some((hash, entry.bytes.clone()));
            }
            all_or_none || next.is_none()
        });
        if all_or_none && remaining > target {
            return Ok(None);
        }
        Ok(next)
    }

    fn make_room(
        &mut self,
        target: u64,
        spill: Option<&dyn BlobStore>,
        all_or_none: bool,
    ) -> Result<bool> {
        let mut victims = Vec::new();
        let remaining = self.plan(target, |hash, _| {
            victims.push(hash);
            true
        });
        if all_or_none && remaining > target {
            return Ok(false);
        }
        if let Some(store) = spill {
            for &hash in &victims {
                if store.get(hash)?.is_none() {
                    store.put(hash, &self.entries[&hash].bytes)?;
                }
            }
        }
        for hash in victims {
            self.evict_unpinned(hash);
        }
        Ok(self.used <= target)
    }

    fn evict_unpinned(&mut self, hash: Hash) {
        let Some(entry) = self.unpinned(hash) else { return };
        let length = entry.bytes.length();
        self.order.remove(&(entry.class, entry.last, hash));
        self.used -= length;
        self.entries.remove(&hash);
        self.stats.evictions = self.stats.evictions.saturating_add(1);
    }

    fn touch(&mut self, hash: Hash) {
        if self.entries.contains_key(&hash) {
            let last = self.tick();
            let entry = self.entries.get_mut(&hash).expect("checked resident cache entry");
            self.order.remove(&(entry.class, entry.last, hash));
            entry.last = last;
            self.order.insert((entry.class, last, hash));
        }
    }

    fn tick(&mut self) -> u64 {
        if self.clock == u64::MAX {
            self.clock = 0;
            for (class, _, hash) in std::mem::take(&mut self.order) {
                self.clock += 1;
                self.entries.get_mut(&hash).expect("ordered cache entry").last = self.clock;
                self.order.insert((class, self.clock, hash));
            }
        }
        self.clock += 1;
        self.clock
    }
}

pub const DEFAULT_STORE_QUOTA: u64 = 10 * 1024 * 1024 * 1024;

/// Evict deduplicated persistent payloads against a caller-selected quota. `oldest_first`
/// supplies the application's LRU order, with untracked entries treated as oldest.
pub fn trim_store(
    store: &dyn BlobStore,
    quota: u64,
    oldest_first: &[Hash],
    protected: &BTreeSet<Hash>,
) -> Result<u64> {
    let mut entries: BTreeMap<_, _> =
        store.list()?.into_iter().map(|info| (info.hash, info.length)).collect();
    let mut total = entries
        .values()
        .try_fold(0_u64, |total, &length| total.checked_add(length).ok_or(RecordError::Limit))?;
    let ranked: BTreeSet<_> = oldest_first.iter().copied().collect();
    let mut order: Vec<_> =
        entries.keys().filter(|hash| !ranked.contains(*hash)).copied().collect();
    order.extend_from_slice(oldest_first);
    for hash in order {
        if total <= quota {
            break;
        }
        if !protected.contains(&hash)
            && let Some(length) = entries.remove(&hash)
        {
            store.delete(hash)?;
            total -= length;
        }
    }
    Ok(total)
}
