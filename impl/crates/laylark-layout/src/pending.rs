//! Chunked spillable storage for `CellBuilder` pending placements.
//!
//! Plain ordinary-layer boxes are accumulated into fixed-size blocks (`16,384` entries,
//! ~384 KiB in RAM, 320 KiB serialized at 20 B/entry). When in-memory `PlainBox` bytes
//! reach the configured threshold and spilling is enabled, sealed full blocks are flushed
//! sequentially to an RAII `SpillBlockLog` and their RAM budget is released immediately.
//!
//! Full entries (references, flattens, pins, negative masks, non-plain shapes) stay in
//! RAM so `annotate_placement`, negative-mask collection, virtual-flatten materialization,
//! and `CellBuilder::transaction()` rollback require zero disk reads.

use laylark_record::spill::{SpillBlockLog, SpillConfig};

use crate::{
    Budget, LayoutError, Result,
    cell::{Pending, PendingEntry},
    reserve,
};

pub(crate) const PLAIN_BOX_BLOCK_CAP: usize = 16_384;
pub(crate) const PLAIN_BOX_WIRE_BYTES: usize = 20;
pub(crate) const PLAIN_BOX_RAM_BYTES: u64 = 24;

#[derive(Clone, Copy)]
struct PlainBoxItem {
    layer_idx: u32,
    coords: [i32; 4],
}

impl PlainBoxItem {
    fn encode_into(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.layer_idx.to_le_bytes());
        for c in self.coords {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }

    fn decode(chunk: &[u8]) -> Self {
        let layer_idx = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let x0 = i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let y0 = i32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        let x1 = i32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
        let y1 = i32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
        Self { layer_idx, coords: [x0, y0, x1, y1] }
    }
}

enum PendingBlock {
    PlainRam(Vec<PlainBoxItem>),
    PlainSpilled { offset: u64, count: usize },
    Full(Box<Pending>),
}

struct BlockSlot {
    start_seq: u64,
    kind: PendingBlock,
}

#[derive(Clone, Copy)]
pub(crate) struct PendingCheckpoint {
    block_count: usize,
    last_plain_len: usize,
    total_len: usize,
}

pub(crate) enum PendingRef<'a> {
    PlainBox { layer_idx: u32, coords: [i32; 4] },
    Full(&'a Pending),
}

#[derive(Default)]
pub(crate) struct PendingStore {
    blocks: Vec<BlockSlot>,
    total_len: usize,
    plain_ram_bytes: u64,
    spill_cursor: usize,
    spill_config: Option<SpillConfig>,
    ram_threshold_bytes: u64,
    log: Option<SpillBlockLog>,
    encode_buf: Vec<u8>,
}

impl PendingStore {
    pub(crate) fn new() -> Self {
        Self { ram_threshold_bytes: u64::MAX, ..Self::default() }
    }

    pub(crate) fn configure_spill(&mut self, config: SpillConfig, ram_threshold_bytes: u64) {
        if config.is_enabled() {
            self.spill_config = Some(config);
            self.ram_threshold_bytes = ram_threshold_bytes;
        } else {
            self.spill_config = None;
            self.ram_threshold_bytes = u64::MAX;
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.total_len
    }

    #[cfg(test)]
    pub(crate) fn spilled_block_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|slot| matches!(slot.kind, PendingBlock::PlainSpilled { .. }))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn spill_path(&self) -> Option<&std::path::Path> {
        self.log.as_ref().and_then(SpillBlockLog::spill_path)
    }

    pub(crate) fn get_full(&self, seq: u64) -> Option<&Pending> {
        if self.blocks.is_empty() {
            return None;
        }
        let pos = self.blocks.partition_point(|slot| slot.start_seq <= seq);
        let slot = self.blocks.get(pos.checked_sub(1)?)?;
        match &slot.kind {
            PendingBlock::Full(item) if slot.start_seq == seq => Some(item),
            _ => None,
        }
    }

    pub(crate) fn iter_full(&self) -> impl Iterator<Item = &Pending> {
        self.blocks.iter().filter_map(|slot| match &slot.kind {
            PendingBlock::Full(item) => Some(item.as_ref()),
            _ => None,
        })
    }

    pub(crate) fn iter_full_mut(&mut self) -> impl Iterator<Item = &mut Pending> {
        self.blocks.iter_mut().filter_map(|slot| match &mut slot.kind {
            PendingBlock::Full(item) => Some(item.as_mut()),
            _ => None,
        })
    }

    pub(crate) fn push_plain_box(
        &mut self,
        layer_idx: u32,
        coords: [i32; 4],
        budget: &mut Budget,
    ) -> Result<()> {
        let item = PlainBoxItem { layer_idx, coords };
        let need_new_block = match self.blocks.last() {
            Some(BlockSlot { kind: PendingBlock::PlainRam(items), .. }) => {
                items.len() >= PLAIN_BOX_BLOCK_CAP
            }
            _ => true,
        };
        if need_new_block {
            if self.plain_ram_bytes >= self.ram_threshold_bytes {
                self.spill_sealed_blocks(budget)?;
            }
            reserve(&mut self.blocks, 1)?;
            let mut items = Vec::new();
            reserve(&mut items, 64)?;
            items.push(item);
            self.blocks.push(BlockSlot {
                start_seq: self.total_len as u64,
                kind: PendingBlock::PlainRam(items),
            });
        } else if let Some(BlockSlot { kind: PendingBlock::PlainRam(items), .. }) =
            self.blocks.last_mut()
        {
            reserve(items, 1)?;
            items.push(item);
        }
        self.total_len += 1;
        self.plain_ram_bytes = self.plain_ram_bytes.saturating_add(PLAIN_BOX_RAM_BYTES);
        Ok(())
    }

    pub(crate) fn push_full(&mut self, item: Box<Pending>) -> Result<()> {
        reserve(&mut self.blocks, 1)?;
        self.blocks
            .push(BlockSlot { start_seq: self.total_len as u64, kind: PendingBlock::Full(item) });
        self.total_len += 1;
        Ok(())
    }

    fn spill_sealed_blocks(&mut self, budget: &mut Budget) -> Result<()> {
        let Some(cfg) = self.spill_config.as_ref() else {
            return Ok(());
        };
        // Spill oldest sealed `PlainRam` blocks (all blocks currently in `self.blocks` are
        // sealed when we are about to open a new block) until resident plain RAM drops below
        // the threshold.
        let mut cursor = self.spill_cursor;
        let len = self.blocks.len();
        while cursor < len && self.plain_ram_bytes >= self.ram_threshold_bytes {
            let slot = &mut self.blocks[cursor];
            if let PendingBlock::PlainRam(items) = &mut slot.kind {
                let count = items.len();
                if count > 0 {
                    if self.log.is_none() {
                        self.log = Some(SpillBlockLog::create(cfg)?);
                    }
                    let byte_len = count
                        .checked_mul(PLAIN_BOX_WIRE_BYTES)
                        .ok_or_else(crate::budget::capacity)?;
                    self.encode_buf.clear();
                    if self.encode_buf.capacity() < byte_len {
                        let extra = byte_len - self.encode_buf.len();
                        reserve(&mut self.encode_buf, extra)?;
                    }
                    for item in items.iter().copied() {
                        item.encode_into(&mut self.encode_buf);
                    }
                    let offset = self.log.as_mut().expect("spill log").append(&self.encode_buf)?;
                    slot.kind = PendingBlock::PlainSpilled { offset, count };
                    let freed = (count as u64).saturating_mul(PLAIN_BOX_RAM_BYTES);
                    self.plain_ram_bytes = self.plain_ram_bytes.saturating_sub(freed);
                    budget.release(freed);
                }
            }
            cursor += 1;
        }
        self.spill_cursor = cursor;
        Ok(())
    }

    pub(crate) fn checkpoint(&self) -> PendingCheckpoint {
        let last_plain_len = match self.blocks.last() {
            Some(BlockSlot { kind: PendingBlock::PlainRam(items), .. }) => items.len(),
            Some(BlockSlot { kind: PendingBlock::PlainSpilled { count, .. }, .. }) => *count,
            _ => 0,
        };
        PendingCheckpoint {
            block_count: self.blocks.len(),
            last_plain_len,
            total_len: self.total_len,
        }
    }

    pub(crate) fn rollback(
        &mut self,
        cp: PendingCheckpoint,
        budget: &mut Budget,
        mut on_drop_full: impl FnMut(Box<Pending>),
    ) {
        while self.blocks.len() > cp.block_count {
            let slot = self.blocks.pop().expect("block above checkpoint");
            match slot.kind {
                PendingBlock::Full(item) => on_drop_full(item),
                PendingBlock::PlainRam(items) => {
                    let freed = (items.len() as u64).saturating_mul(PLAIN_BOX_RAM_BYTES);
                    self.plain_ram_bytes = self.plain_ram_bytes.saturating_sub(freed);
                    budget.release(freed);
                }
                PendingBlock::PlainSpilled { .. } => {}
            }
        }
        if let Some(last) = self.blocks.last_mut() {
            match &mut last.kind {
                PendingBlock::PlainRam(items) if items.len() > cp.last_plain_len => {
                    let removed = items.len() - cp.last_plain_len;
                    items.truncate(cp.last_plain_len);
                    let freed = (removed as u64).saturating_mul(PLAIN_BOX_RAM_BYTES);
                    self.plain_ram_bytes = self.plain_ram_bytes.saturating_sub(freed);
                    budget.release(freed);
                }
                PendingBlock::PlainSpilled { count, .. } if *count > cp.last_plain_len => {
                    *count = cp.last_plain_len;
                }
                _ => {}
            }
        }
        self.spill_cursor = self.spill_cursor.min(self.blocks.len());
        self.total_len = cp.total_len;
    }

    pub(crate) fn for_each_entry(
        &self,
        mut visit: impl FnMut(u64, PendingRef<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut raw_buf = Vec::new();
        for slot in &self.blocks {
            match &slot.kind {
                PendingBlock::Full(item) => {
                    visit(slot.start_seq, PendingRef::Full(item))?;
                }
                PendingBlock::PlainRam(items) => {
                    for (offset, item) in items.iter().enumerate() {
                        visit(
                            slot.start_seq + offset as u64,
                            PendingRef::PlainBox { layer_idx: item.layer_idx, coords: item.coords },
                        )?;
                    }
                }
                PendingBlock::PlainSpilled { offset, count } => {
                    if *count == 0 {
                        continue;
                    }
                    let byte_len = count
                        .checked_mul(PLAIN_BOX_WIRE_BYTES)
                        .ok_or_else(crate::budget::capacity)?;
                    if raw_buf.len() < byte_len {
                        let extra = byte_len - raw_buf.len();
                        reserve(&mut raw_buf, extra)?;
                        raw_buf.resize(byte_len, 0);
                    }
                    let log = self.log.as_ref().ok_or(LayoutError::Record(
                        laylark_record::RecordError::Format("missing pending spill log"),
                    ))?;
                    log.read_exact(*offset, &mut raw_buf[..byte_len])?;
                    for (i, chunk) in
                        raw_buf[..byte_len].chunks_exact(PLAIN_BOX_WIRE_BYTES).enumerate()
                    {
                        let item = PlainBoxItem::decode(chunk);
                        visit(
                            slot.start_seq + i as u64,
                            PendingRef::PlainBox { layer_idx: item.layer_idx, coords: item.coords },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn into_stream(self) -> PendingStream {
        PendingStream {
            blocks: self.blocks.into_iter(),
            log: self.log,
            ram_iter: Vec::new().into_iter(),
            ram_block_count: 0,
            raw_buf: Vec::new(),
            spilled_pos: 0,
            spilled_end: 0,
            active_seq: 0,
        }
    }
}

pub(crate) struct PendingStream {
    blocks: std::vec::IntoIter<BlockSlot>,
    log: Option<SpillBlockLog>,
    ram_iter: std::vec::IntoIter<PlainBoxItem>,
    ram_block_count: usize,
    raw_buf: Vec<u8>,
    spilled_pos: usize,
    spilled_end: usize,
    active_seq: u64,
}

impl PendingStream {
    pub(crate) fn next_entry(
        &mut self,
        budget: &mut Budget,
    ) -> Result<Option<(u64, PendingEntry)>> {
        loop {
            if let Some(item) = self.ram_iter.next() {
                let seq = self.active_seq;
                self.active_seq += 1;
                return Ok(Some((
                    seq,
                    PendingEntry::PlainBox { layer_idx: item.layer_idx, coords: item.coords },
                )));
            }
            if self.ram_block_count > 0 {
                let freed =
                    (std::mem::take(&mut self.ram_block_count) as u64) * PLAIN_BOX_RAM_BYTES;
                budget.release(freed);
            }
            if self.spilled_pos < self.spilled_end {
                let chunk =
                    &self.raw_buf[self.spilled_pos..self.spilled_pos + PLAIN_BOX_WIRE_BYTES];
                self.spilled_pos += PLAIN_BOX_WIRE_BYTES;
                let item = PlainBoxItem::decode(chunk);
                let seq = self.active_seq;
                self.active_seq += 1;
                return Ok(Some((
                    seq,
                    PendingEntry::PlainBox { layer_idx: item.layer_idx, coords: item.coords },
                )));
            }
            let Some(slot) = self.blocks.next() else {
                return Ok(None);
            };
            match slot.kind {
                PendingBlock::Full(item) => {
                    return Ok(Some((slot.start_seq, PendingEntry::Full(item))));
                }
                PendingBlock::PlainRam(items) => {
                    self.active_seq = slot.start_seq;
                    self.ram_block_count = items.len();
                    self.ram_iter = items.into_iter();
                }
                PendingBlock::PlainSpilled { offset, count } => {
                    if count == 0 {
                        continue;
                    }
                    let byte_len = count
                        .checked_mul(PLAIN_BOX_WIRE_BYTES)
                        .ok_or_else(crate::budget::capacity)?;
                    if self.raw_buf.len() < byte_len {
                        let extra = byte_len - self.raw_buf.len();
                        reserve(&mut self.raw_buf, extra)?;
                        self.raw_buf.resize(byte_len, 0);
                    }
                    let log = self.log.as_ref().ok_or(LayoutError::Record(
                        laylark_record::RecordError::Format("missing pending spill log"),
                    ))?;
                    log.read_exact(offset, &mut self.raw_buf[..byte_len])?;
                    self.active_seq = slot.start_seq;
                    self.spilled_pos = 0;
                    self.spilled_end = byte_len;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CellBuilder, CellInfo, Charge, Grid, Layer, Limits, ReadContext, Readback, Shape, UnitSpec,
        Window,
    };
    use laylark_geom::{Box2, GeomContext, Point};
    use laylark_num::Num;
    use laylark_record::Hash;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    fn test_grid() -> Grid {
        Grid::new(Num::ratio(1, 1000).unwrap(), Num::ratio(1, 1000).unwrap(), UnitSpec::default())
            .unwrap()
    }

    fn test_box(ctx: &mut GeomContext, x0: i64, y0: i64, x1: i64, y1: i64) -> Shape {
        Shape::Box(Box2::new(ctx, Point::new(x0, y0), Point::new(x1, y1)).unwrap())
    }

    #[test]
    fn spilled_pending_matches_in_memory_with_negative_masks_and_readback() {
        let mut ctx = GeomContext::default();
        let m1 = Layer::new(1, 0).unwrap();
        let neg = m1.negative().unwrap();
        let count = PLAIN_BOX_BLOCK_CAP * 2 + 123;

        let mut build = |spill: Option<SpillConfig>| {
            let live = Arc::new(Mutex::new((0u64, 0u64)));
            let live_hook = Arc::clone(&live);
            let mut b = CellBuilder::with_budget(
                CellInfo { name: "SP".into(), cell_source: None, check_flatten: false },
                test_grid(),
                Limits::default(),
                move |ch| {
                    let mut st = live_hook.lock().unwrap();
                    match ch {
                        Charge::Release(n) => {
                            st.0 = st.0.saturating_sub(n);
                        }
                        Charge::ReleaseTransient | Charge::ReleaseAll => {
                            st.0 = 0;
                        }
                        Charge::Placement => {
                            st.0 += PLAIN_BOX_RAM_BYTES;
                            st.1 = st.1.max(st.0);
                        }
                        Charge::Element { points } => {
                            st.0 += points * 8 + 16;
                            st.1 = st.1.max(st.0);
                        }
                        _ => {}
                    }
                    true
                },
            )
            .unwrap();
            if let Some(cfg) = spill {
                b = b.with_pending_spill(cfg, PLAIN_BOX_BLOCK_CAP as u64 * PLAIN_BOX_RAM_BYTES);
            }
            for i in 0..count {
                let x = i64::try_from(i).unwrap() * 2;
                let s = test_box(&mut ctx, x, 0, x + 1, 1);
                b.place(&mut ctx, m1.clone(), s, None).unwrap();
            }
            // Place a negative mask cutting box #0 (which is inside the FIRST spilled block!).
            let cut_box = test_box(&mut ctx, 0, 0, 1, 1);
            b.place(&mut ctx, neg.clone(), cut_box, None).unwrap();
            let spilled_blocks = b.pending.spilled_block_count();
            let mut empty_load = |_: Hash| Ok(Arc::from(&[][..]));
            let win = Box2::new(&mut ctx, Point::new(0, 0), Point::new(5, 2)).unwrap();
            let mut rc = ReadContext::new(&mut ctx, &mut empty_load);
            let active_region = b.region(&mut rc, &m1, Window::Box(&win)).unwrap();
            let active_area = active_region.area(rc.geom).unwrap();

            let mut pages: BTreeMap<Hash, Arc<[u8]>> = BTreeMap::new();
            let frozen = b
                .freeze(&mut ctx, |h, bytes| {
                    pages.insert(h, Arc::from(bytes));
                    Ok(())
                })
                .unwrap();
            let (end_live, peak_live) = *live.lock().unwrap();
            (frozen, pages, active_area, spilled_blocks, end_live, peak_live)
        };

        let (ram_cell, ram_pages, ram_area, ram_spilled, ram_end, ram_peak) = build(None);
        assert_eq!(ram_spilled, 0);
        assert_eq!(ram_end, 0);

        let spill_cfg = SpillConfig {
            memory_threshold_bytes: 1024,
            max_disk_bytes: 64 << 20,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: None,
        };
        let (sp_cell, sp_pages, sp_area, sp_spilled, sp_end, sp_peak) = build(Some(spill_cfg));
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert!(sp_spilled >= 2, "expected >=2 spilled blocks, got {sp_spilled}");
            assert!(
                sp_peak < ram_peak,
                "expected spilled peak ({sp_peak}) < RAM peak ({ram_peak})"
            );
        }
        assert_eq!(sp_end, 0);
        assert_eq!(sp_area, ram_area);
        assert_eq!(sp_area, Num::from(2), "negative mask must cut box #0 in active readback");
        assert_eq!(sp_cell.usage(), ram_cell.usage());
        assert_eq!(
            sp_cell.usage().elements,
            (count - 1) as u64,
            "negative mask must erase box #0 from spilled block #0"
        );
        assert_eq!(sp_cell.segment().hash(), ram_cell.segment().hash());
        assert_eq!(sp_pages.len(), ram_pages.len());
    }

    #[test]
    fn transaction_rollback_across_spilled_boundary_block() {
        let mut ctx = GeomContext::default();
        let m1 = Layer::new(1, 0).unwrap();
        let spill_cfg = SpillConfig {
            memory_threshold_bytes: 1024,
            max_disk_bytes: 64 << 20,
            chunk_bytes: 64 * 1024,
            page_cache_bytes: 4096,
            dir: None,
        };
        let mut b = CellBuilder::new(
            CellInfo { name: "RB".into(), cell_source: None, check_flatten: false },
            test_grid(),
            Limits::default(),
        )
        .with_pending_spill(spill_cfg, PLAIN_BOX_BLOCK_CAP as u64 * PLAIN_BOX_RAM_BYTES);

        // Place 100 boxes in block 0 (unspilled partial block).
        for i in 0..100i64 {
            let s = test_box(&mut ctx, i * 2, 0, i * 2 + 1, 1);
            b.place(&mut ctx, m1.clone(), s, None).unwrap();
        }
        assert_eq!(b.next_sequence(), 100);

        // Start a transaction that fills block 0 + spills it + creates block 1, then fails!
        let res: std::result::Result<(), ()> = b.transaction(|cell| {
            let end = i64::try_from(PLAIN_BOX_BLOCK_CAP).unwrap() + 500;
            for i in 100..end {
                let s = test_box(&mut ctx, i * 2, 0, i * 2 + 1, 1);
                cell.place(&mut ctx, m1.clone(), s, None).unwrap();
            }
            #[cfg(not(target_arch = "wasm32"))]
            assert!(cell.pending.spill_path().is_some());
            #[cfg(not(target_arch = "wasm32"))]
            assert!(cell.pending.spilled_block_count() >= 1);
            Err(())
        });
        assert!(res.is_err());
        assert_eq!(b.next_sequence(), 100);

        // Append 10 more boxes after rollback and verify exact 110 elements survive freeze.
        for i in 100..110i64 {
            let s = test_box(&mut ctx, i * 2, 0, i * 2 + 1, 1);
            b.place(&mut ctx, m1.clone(), s, None).unwrap();
        }
        let mut pages = BTreeMap::new();
        let frozen = b
            .freeze(&mut ctx, |h, bytes| {
                pages.insert(h, bytes.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(frozen.usage().placements, 110);
        assert_eq!(frozen.usage().elements, 110);
    }

    #[test]
    fn freeze_retains_permanent_cell_charges_while_abort_releases_all() {
        let mut ctx = GeomContext::default();
        let m1 = Layer::new(1, 0).unwrap();

        let make_builder = |transient: Arc<Mutex<u64>>, retained: Arc<Mutex<u64>>| {
            CellBuilder::with_budget(
                CellInfo { name: "RET".into(), cell_source: None, check_flatten: false },
                test_grid(),
                Limits::default(),
                move |ch| {
                    let mut tr = transient.lock().unwrap();
                    let mut rt = retained.lock().unwrap();
                    match ch {
                        Charge::Release(n) => {
                            *tr = tr.saturating_sub(n);
                        }
                        Charge::RetainTransient(n) => {
                            let moved = n.min(*tr);
                            *tr -= moved;
                            *rt += moved;
                        }
                        Charge::ReleaseTransient => {
                            *tr = 0;
                        }
                        Charge::ReleaseAll => {
                            *tr = 0;
                            *rt = 0;
                        }
                        Charge::Cell | Charge::Declaration => *rt += 48,
                        Charge::Copy => *rt += 512,
                        Charge::Retained(n) => *rt += n,
                        Charge::Placement => *tr += PLAIN_BOX_RAM_BYTES,
                        Charge::Element { points } => *tr += points * 8 + 16,
                        Charge::RawBytes(n) => *tr += n,
                        Charge::Seal { events } => *tr += events.min(16_384) * 32,
                    }
                    true
                },
            )
            .unwrap()
        };

        // 1. Successful freeze releases transient bytes to 0 while keeping retained charges > 0.
        let tr = Arc::new(Mutex::new(0u64));
        let rt = Arc::new(Mutex::new(0u64));
        let mut b = make_builder(Arc::clone(&tr), Arc::clone(&rt));
        b.anchor(&mut ctx, "o".into(), crate::Anchor::Point(Point::new(Num::ZERO, Num::ZERO)))
            .unwrap();
        let bx = test_box(&mut ctx, 0, 0, 2, 2);
        b.place(&mut ctx, m1.clone(), bx, Some("net_a".into())).unwrap();
        let _cell = b.freeze(&mut ctx, |_, _| Ok(())).unwrap();
        assert_eq!(*tr.lock().unwrap(), 0, "transient bytes must release on freeze");
        // Cell (48) + anchor Declaration (48) + netted Full event (24) = 120 bytes retained.
        assert_eq!(*rt.lock().unwrap(), 120, "retained FrozenCell charges must survive freeze");

        // 2. Dropping an unfrozen builder releases both transient AND retained bytes.
        let tr2 = Arc::new(Mutex::new(0u64));
        let rt2 = Arc::new(Mutex::new(0u64));
        {
            let mut b2 = make_builder(Arc::clone(&tr2), Arc::clone(&rt2));
            b2.anchor(&mut ctx, "o".into(), crate::Anchor::Point(Point::new(Num::ZERO, Num::ZERO)))
                .unwrap();
            assert!(*rt2.lock().unwrap() > 0);
        }
        assert_eq!(*tr2.lock().unwrap(), 0);
        assert_eq!(*rt2.lock().unwrap(), 0, "dropped unfrozen builder must release all bytes");
    }

    #[test]
    fn segment_builder_page_flush_preserves_first_element_of_new_page() {
        let mut ctx = GeomContext::default();
        let m1 = Layer::new(1, 0).unwrap();
        let state = Arc::new(Mutex::new((0u64, 0usize, true)));
        let hook_state = Arc::clone(&state);
        let mut b = CellBuilder::with_budget(
            CellInfo { name: "PAGE".into(), cell_source: None, check_flatten: false },
            test_grid(),
            Limits::default(),
            move |ch| {
                let mut st = hook_state.lock().unwrap();
                match ch {
                    Charge::Placement => {
                        st.0 += PLAIN_BOX_RAM_BYTES;
                    }
                    Charge::Element { points } => {
                        st.0 += points * 8 + 16;
                    }
                    Charge::Release(n) => {
                        assert!(
                            n <= st.0,
                            "over-released {n} bytes when only {} were charged",
                            st.0
                        );
                        st.0 -= n;
                        st.1 += 1;
                        if st.0 < 48 {
                            st.2 = false;
                        }
                    }
                    Charge::ReleaseTransient | Charge::ReleaseAll => {
                        st.0 = 0;
                    }
                    _ => {}
                }
                true
            },
        )
        .unwrap();
        for i in 0..20_000i64 {
            let s = test_box(&mut ctx, i * 2, 0, i * 2 + 1, 1);
            b.place(&mut ctx, m1.clone(), s, None).unwrap();
        }
        let mut page_count = 0usize;
        let _cell = b
            .freeze(&mut ctx, |_, _| {
                page_count += 1;
                Ok(())
            })
            .unwrap();
        let (_, releases, stayed_positive_after_flush) = *state.lock().unwrap();
        assert!(page_count >= 2, "expected >=2 flushed pages, got {page_count}");
        assert!(releases >= 1, "expected at least one mid-stream page release");
        assert!(
            stayed_positive_after_flush,
            "mid-stream page flush must not release the first element buffered on the new page"
        );
    }
}
