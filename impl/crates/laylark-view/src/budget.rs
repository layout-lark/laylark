//! One scheduler owns the charges and L2 cache. Borrow a lease for shared data.
mod input;
use crate::{Error, Result};
pub use input::InputBytes;
use laylark_record::{
    Hash,
    blob::BlobStore,
    cache::{
        Admission, CacheClass, CachePin, Charges, Level2, Pressure, SpillTarget, available_bytes,
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    sync::Arc,
};

/// Host and evaluator charges exclusive of cache payloads and live W16 leases.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub limit: u64,
    pub kernel: u64,
    pub evaluator: u64,
    pub serial_minimum: u64,
    pub cpu: u64,
    pub gpu: u64,
}

impl Usage {
    fn workspace(self, live: [u64; 5]) -> Option<u64> {
        live.into_iter().chain([self.cpu, self.gpu]).try_fold(0u64, u64::checked_add)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Class {
    Pinned,
    Decoded,
    Scratch,
    Transfer,
    Display,
}

pub struct Budget<'a> {
    usage: Cell<Usage>,
    generation: Cell<u64>,
    live: Cell<[u64; 5]>,
    cache: RefCell<Level2>,
    cache_capacity: Cell<u64>,
    spill: Option<&'a dyn BlobStore>,
    spill_depth: Cell<u8>,
}

struct Spill {
    stored: BTreeSet<Hash>,
    remaining: usize,
    missing: Option<Hash>,
}

struct SpillGuard<'a>(&'a Cell<u8>);

impl Drop for SpillGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// The owner keeps this token until the last borrow ends. A copy needs another lease.
#[must_use]
pub struct Lease<'a> {
    budget: &'a Budget<'a>,
    class: Class,
    bytes: u64,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut live = self.budget.live.get();
        live[self.class as usize] -= self.bytes;
        self.budget.live.set(live);
    }
}

impl Lease<'_> {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn present(&mut self) {
        let mut live = self.budget.live.get();
        live[self.class as usize] -= self.bytes;
        live[Class::Display as usize] += self.bytes;
        self.budget.live.set(live);
        self.class = Class::Display;
    }
}

/// This snapshot stays in L2 accounting while borrowed. A pin never copies the payload.
pub struct Cached<'a> {
    owner: &'a Budget<'a>,
    bytes: Arc<[u8]>,
    _pin: CachePin,
}

impl Cached<'_> {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl<'a> Budget<'a> {
    pub fn new(usage: Usage, spill: Option<&'a dyn BlobStore>) -> Result<Self> {
        let budget = Self {
            usage: Cell::new(usage),
            generation: Cell::new(0),
            live: Cell::new([0; 5]),
            cache: RefCell::new(Level2::new(0)),
            cache_capacity: Cell::new(0),
            spill,
            spill_depth: Cell::new(0),
        };
        budget.update(usage)?;
        Ok(budget)
    }

    pub fn usage(&self) -> Usage {
        self.usage.get()
    }
    pub fn charged(&self, class: Class) -> u64 {
        self.live.get()[class as usize]
    }
    /// All live owner charges, including resident L2 payloads.
    pub fn managed_bytes(&self) -> u64 {
        let usage = self.usage();
        self.live
            .get()
            .into_iter()
            .chain([usage.kernel, usage.evaluator, usage.cpu, usage.gpu])
            .fold(self.cached_bytes(), u64::saturating_add)
    }

    pub fn cached_bytes(&self) -> u64 {
        self.cache.borrow().used()
    }

    fn begin_spill(&self) -> Spill {
        Spill {
            stored: BTreeSet::new(),
            remaining: self.cache.borrow().resident_count().saturating_add(32),
            missing: None,
        }
    }

    fn spill_one(&self, spill: &mut Spill, target: SpillTarget<'_>) -> Result<bool> {
        let Some(store) = self.spill else { return Ok(false) };
        let candidate = self.cache.borrow().spill_candidate(target, &spill.stored)?;
        let Some((hash, bytes)) = candidate else { return Ok(false) };
        // A callback may itself need to spill before the outer operation can advance.
        if self.spill_depth.get() >= 8 {
            return Err(Error::Reduce);
        }
        self.spill_depth.set(self.spill_depth.get() + 1);
        let _guard = SpillGuard(&self.spill_depth);
        // A miss must pass through the caller's full plan again before starting a write.
        // Count reads even when the callback changes the candidate on every attempt.
        if spill.missing.take() == Some(hash) {
            store.put(hash, &bytes)?;
        } else {
            spill.remaining = spill.remaining.checked_sub(1).ok_or(Error::Reduce)?;
            if store.get(hash)?.is_none() {
                spill.missing = Some(hash);
                return Ok(true);
            }
        }
        spill.stored.insert(hash);
        Ok(true)
    }

    fn reconcile(&self, update: Option<Usage>, reserve: Option<(Class, u64)>) -> Result<Pressure> {
        let mut spill = self.begin_spill();
        let initial = self.generation.get();
        loop {
            // A callback may have published a newer host budget or kept a lease.
            let pending = update.filter(|_| self.generation.get() == initial);
            let usage = pending.unwrap_or_else(|| self.usage.get());
            if usage.serial_minimum > usage.evaluator {
                return Err(Error::Protocol("invalid serial minimum"));
            }
            let mut live = self.live.get();
            if let Some((class, bytes)) = reserve {
                let charge = &mut live[class as usize];
                *charge = charge.checked_add(bytes).ok_or(Error::Reduce)?;
            }
            let workspace = usage.workspace(live);
            let charges = Charges {
                budget: usage.limit,
                kernel: usage.kernel,
                evaluator: usage.evaluator,
                serial_minimum: usage.serial_minimum,
                workspace: workspace.unwrap_or(u64::MAX),
            };
            let capacity =
                available_bytes(usage.limit, usage.kernel, usage.evaluator, charges.workspace);
            if self.spill_one(&mut spill, SpillTarget::Resize(capacity))? {
                continue;
            }
            let result = self.cache.borrow_mut().rebalance(charges, None)?;
            self.cache_capacity.set(capacity);
            if pending.is_some() {
                self.usage.set(usage);
                self.generation.set(initial.wrapping_add(1));
            }
            if result == Pressure::Fits {
                if workspace.is_none() {
                    return Ok(Pressure::Reduce);
                }
                if reserve.is_some() {
                    self.live.set(live);
                }
            }
            return Ok(result);
        }
    }

    /// Shrinking can leave existing leases over budget. Block new work until the host releases them.
    pub fn update(&self, usage: Usage) -> Result<Pressure> {
        self.reconcile(Some(usage), None)
    }

    pub fn pressure(&self) -> Result<Pressure> {
        self.reconcile(None, None)
    }

    pub fn reserve(&self, class: Class, bytes: u64) -> Result<Lease<'_>> {
        match self.reconcile(None, Some((class, bytes)))? {
            Pressure::Fits => Ok(Lease { budget: self, class, bytes }),
            Pressure::Reduce => Err(Error::Reduce),
            Pressure::SerialLimit => Err(Error::SerialLimit),
        }
    }

    /// Transfer an existing immutable payload into L2. Keep a live copy separately charged.
    pub fn cache(&self, hash: Hash, bytes: Arc<[u8]>, class: CacheClass) -> Result<Admission> {
        let mut spill = self.begin_spill();
        loop {
            let usage = self.usage.get();
            let remaining = usage.limit.checked_sub(usage.kernel).ok_or(Error::SerialLimit)?;
            if remaining < usage.serial_minimum {
                return Err(Error::SerialLimit);
            }
            let Some(capacity) = usage
                .workspace(self.live.get())
                .and_then(|w| remaining.checked_sub(usage.evaluator)?.checked_sub(w))
            else {
                return Ok(Admission::Bitmap);
            };
            // A duplicate needs no new bytes, but it must survive any outstanding shrink.
            let resident =
                if self.cached_bytes() > capacity { self.cache.borrow().pin(hash) } else { None };
            if (self.cache_capacity.get() != capacity || resident.is_some())
                && !self.prepare_capacity(capacity)?
            {
                return Ok(Admission::Bitmap);
            }
            let target = if resident.is_some() {
                SpillTarget::Resize(capacity)
            } else {
                SpillTarget::Insert(hash, &bytes)
            };
            if !self.spill_one(&mut spill, target)? {
                let mut cache = self.cache.borrow_mut();
                if resident.is_some() {
                    cache.resize(capacity, None)?;
                }
                return Ok(cache.insert(hash, bytes, class, None)?);
            }
        }
    }

    // A dropped lease can increase capacity even while L2 is over budget. Temporarily
    // pin the unpinned residents so resize only updates the limit. The bytes left
    // after subtracting those residents are the minimum a duplicate must retain.
    fn prepare_capacity(&self, capacity: u64) -> Result<bool> {
        let mut cache = self.cache.borrow_mut();
        let mut remaining = cache.used();
        let mut pins = Vec::new();
        while let Some((hash, bytes)) =
            cache.spill_candidate(SpillTarget::Resize(capacity), &BTreeSet::new())?
        {
            pins.try_reserve(1).map_err(|_| Error::Capacity)?;
            pins.push(cache.pin(hash).expect("resident spill candidate"));
            remaining -= bytes.len() as u64;
        }
        cache.resize(capacity, None)?;
        self.cache_capacity.set(capacity);
        Ok(remaining <= capacity)
    }

    pub fn pin(&self, hash: Hash) -> Option<Cached<'_>> {
        let mut cache = self.cache.borrow_mut();
        let bytes = cache.get(hash)?;
        Some(Cached { owner: self, bytes, _pin: cache.pin(hash)? })
    }
}
