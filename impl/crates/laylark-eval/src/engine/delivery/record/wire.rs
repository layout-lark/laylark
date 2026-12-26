//! Re-read the sealed physical stream. Coordinates and REAL8 values come from
//! the exact bytes delivered to the writer, including imported references.
use super::*;
use laylark_gds::{
    ByteRange,
    reader::{Input, RawReader, ReadLimits},
    record::RecordKind as K,
};
use laylark_record::{
    CompactElement as C, ElementData, Transform,
    blob::ReadAt,
    sidecar::{Block, BlockKind, ContentIndex, PackedBlob},
    spill::{FinishedSpill, SpillSlice, SpillWriter},
};

enum PackBlock {
    Memory(Arc<[u8]>),
    Pooled(Hash, u64),
}

impl PackBlock {
    fn length(&self) -> u64 {
        match self {
            Self::Memory(bytes) => bytes.length(),
            Self::Pooled(_, len) => *len,
        }
    }
}

#[derive(Default)]
pub(super) struct Pack {
    pub index: ContentIndex,
    blocks: Vec<(BlockKind, PackBlock)>,
}
impl Pack {
    pub(super) fn new() -> Self {
        Self {
            index: Default::default(),
            blocks: vec![(BlockKind::Skeleton, PackBlock::Memory(Arc::from([])))],
        }
    }
    pub(super) fn push(&mut self, kind: BlockKind, bytes: Arc<[u8]>) -> Result<u32> {
        let i = u32::try_from(self.blocks.len()).map_err(|_| limit("memory"))?;
        self.blocks.try_reserve(1).map_err(|_| limit("memory"))?;
        self.blocks.push((kind, PackBlock::Memory(bytes)));
        Ok(i)
    }
    pub(super) fn put(&mut self, hash: Hash, bytes: Arc<[u8]>) -> Result<()> {
        if self.index.packed.contains_key(&hash) {
            return Ok(());
        }
        let length = bytes.len() as u64;
        let block = self.push(BlockKind::SegmentPack, bytes)?;
        self.index.packed.insert(hash, PackedBlob { block, offset: 0, length });
        Ok(())
    }
    pub(super) fn put_pooled(&mut self, hash: Hash, length: u64) -> Result<()> {
        if self.index.packed.contains_key(&hash) {
            return Ok(());
        }
        let block = u32::try_from(self.blocks.len()).map_err(|_| limit("memory"))?;
        self.blocks.try_reserve(1).map_err(|_| limit("memory"))?;
        self.blocks.push((BlockKind::SegmentPack, PackBlock::Pooled(hash, length)));
        self.index.packed.insert(hash, PackedBlob { block, offset: 0, length });
        Ok(())
    }
    pub(super) fn encode(
        mut self,
        header: &Header,
        skeleton: Vec<u8>,
        pages: &domain::Pages,
        budget: &mut crate::Budget<'_>,
        spill: Option<&crate::SpillConfig>,
    ) -> Result<EncodedSidecar> {
        self.blocks.first_mut().ok_or_else(corrupt)?.1 = PackBlock::Memory(skeleton.into());
        self.push(BlockKind::ContentIndex, self.index.encode()?.into())?;
        if spill.is_some_and(crate::SpillConfig::is_enabled) {
            pages.flush()?;
        }
        let mut sources = Vec::new();
        sources.try_reserve_exact(self.blocks.len()).map_err(|_| limit("memory"))?;
        let mut size =
            128u64.checked_add(header.encode()?.len() as u64).ok_or_else(|| limit("memory"))?;
        for (kind, payload) in &self.blocks {
            size = size
                .checked_add(32)
                .and_then(|n| n.checked_add(payload.length()))
                .ok_or_else(|| limit("memory"))?;
            let slice = match payload {
                PackBlock::Memory(bytes) => SpillSlice::from_arc(Arc::clone(bytes)),
                PackBlock::Pooled(hash, _) => pages.open_slice(*hash)?.ok_or_else(corrupt)?,
            };
            sources.push((*kind, slice));
        }
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(sources.len()).map_err(|_| limit("memory"))?;
        for (kind, slice) in &sources {
            blocks.push(Block::new(*kind, *kind != BlockKind::Skeleton, slice));
        }
        if let Some(cfg) = spill
            && cfg.is_enabled()
            && size > cfg.memory_threshold_bytes
        {
            let write_buf = size.min(cfg.effective_chunk_bytes() as u64);
            budget.reserve(write_buf)?;
            let mut writer = SpillWriter::new(cfg.clone());
            sidecar::write(header, &blocks, &mut writer)?;
            return Ok(match writer.finish_split()? {
                FinishedSpill::Memory(bytes) => EncodedSidecar::Inline(bytes),
                FinishedSpill::Spilled(store) => EncodedSidecar::Spilled(store),
            });
        }
        budget.reserve(size)?;
        let mut out = Vec::new();
        out.try_reserve_exact(usize::try_from(size).map_err(|_| limit("memory"))?)
            .map_err(|_| limit("memory"))?;
        sidecar::write(header, &blocks, &mut out)?;
        Ok(EncodedSidecar::Inline(out))
    }
}
#[derive(Default)]
pub(super) struct Physical {
    pub counts: [u64; 7],
    pub refs: BTreeMap<u64, (u32, PlacementTransform)>,
}
pub(super) fn inspect(
    job: &domain::Job,
    budget: &mut crate::Budget<'_>,
    c: &l::FrozenCell,
    pack: &mut Pack,
) -> Result<Physical> {
    let segment = c.segment();
    let new_header = !pack.index.packed.contains_key(&segment.hash());
    // LLRC segment v1 has a 44-byte prefix/counts, four bytes per layer,
    // 69 per page with hash and 37 per layer bound. Dictionary entries
    // follow compact references/text. Charge both encoded Vec and packed Arc.
    let mut dictionary = BTreeSet::new();
    if new_header {
        budget.reserve(88)?;
        charge_n(budget, segment.layers().len(), 8)?;
        charge_n(budget, segment.directory().len(), 138)?;
    }
    let mut out = Physical::default();

    for (i, entry) in segment.directory().iter().enumerate() {
        if new_header {
            charge_n(budget, entry.layer_bounds.len(), 74)?;
        }
        let bytes = domain::load_page(&job.pages, &job.blobs, entry.hash)?;
        if job.pages.is_spilled() {
            pack.put_pooled(entry.hash, bytes.len() as u64)?;
        } else {
            pack.put(entry.hash, bytes.clone())?;
        }
        let page = segment.open_page(i, &bytes)?;
        for element in page.elements() {
            budget.step()?;
            let element = element?;
            let blob;
            let page_id = u32::try_from(i).map_err(|_| limit("memory"))?;
            let raw = match element.data {
                ElementData::External { hash, length } => {
                    budget.reserve(length.checked_mul(2).ok_or_else(|| limit("memory"))?)?;
                    blob = domain::load_page(&job.pages, &job.blobs, hash)?;
                    pack.put(hash, blob.clone())?;
                    blob.as_ref()
                }
                ElementData::Raw(bytes) => bytes,
                ElementData::Rectangle { .. } | ElementData::Polygon(_) => {
                    out.increment(0)?;
                    continue;
                }
                ElementData::Compact(data) => {
                    if new_header {
                        let field = match data {
                            C::SRef { name, .. } | C::ARef { name, .. } => Some((false, name)),
                            C::Text { text, .. } => Some((true, text)),
                            _ => None,
                        };
                        if let Some((is_text, bytes)) = field {
                            let key = (is_text, Hash::of(bytes));
                            if !dictionary.contains(&key) {
                                budget.reserve(100)?;
                                charge_n(budget, bytes.len(), 2)?;
                                dictionary.insert(key);
                            }
                        }
                    }
                    let idx = match data {
                        C::Boundary { .. } => 0,
                        C::Path { .. } => 1,
                        C::Text { .. } => 2,
                        C::SRef { origin, transform, .. } => {
                            out.refs.insert(
                                element.ordinal,
                                (
                                    page_id,
                                    PlacementTransform::Gds { origin, transform, array: None },
                                ),
                            );
                            5
                        }
                        C::ARef { points, columns, rows, transform, .. } => {
                            let array = Some(ArrayReference { points, columns, rows });
                            out.refs.insert(
                                element.ordinal,
                                (
                                    page_id,
                                    PlacementTransform::Gds {
                                        origin: *points.first().ok_or_else(corrupt)?,
                                        transform,
                                        array,
                                    },
                                ),
                            );
                            6
                        }
                    };
                    out.increment(idx)?;
                    continue;
                }
            };
            let idx = match raw.get(2) {
                Some(8) => 0,
                Some(9) => 1,
                Some(12) => 2,
                Some(45) => 3,
                Some(21) => 4,
                Some(code @ (10 | 11)) => {
                    let t = reference(raw, *code == 11)?;
                    out.refs.insert(element.ordinal, (page_id, t));
                    if *code == 10 { 5 } else { 6 }
                }
                _ => return Err(corrupt()),
            };
            out.increment(idx)?;
        }
    }
    if new_header {
        pack.put(segment.hash(), segment.encode_header()?.into())?;
    }
    Ok(out)
}
impl Physical {
    fn increment(&mut self, index: usize) -> Result<()> {
        let count = self.counts.get_mut(index).ok_or_else(corrupt)?;
        *count = count.checked_add(1).ok_or_else(|| limit("steps"))?;
        Ok(())
    }
}
fn reference(raw: &[u8], array: bool) -> Result<PlacementTransform> {
    let mut t = Transform::default();
    let mut points = [[0; 2]; 3];
    let mut dims = None;
    let mut xy = false;
    let mut reader = RawReader::new(
        Input::Slice(raw),
        ByteRange { start: 0, end: raw.len() as u64 },
        ReadLimits {
            max_bytes: raw.len() as u64,
            max_records: raw.len() as u64,
            max_structures: 1,
            max_record_bytes: 65534,
            max_reference_depth: 1,
        },
    );
    while let Some(r) = reader.next_record().map_err(|_| corrupt())? {
        let b = r.payload();
        let value = || b.try_into().map_err(|_| corrupt());
        match r.kind().ok_or_else(corrupt)? {
            K::Transform => t.flags = u16::from_be_bytes(b.try_into().map_err(|_| corrupt())?),
            K::Magnification => t.mag = Some(value()?),
            K::Angle => t.angle = Some(value()?),
            K::ColumnsRows if b.len() == 4 => {
                let &[a, b, c, d] = b else { return Err(corrupt()) };
                dims = Some((u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])))
            }
            K::Xy if b.len() == if array { 24 } else { 8 } => {
                for (p, data) in points.iter_mut().flatten().zip(b.as_chunks::<4>().0) {
                    *p = i32::from_be_bytes(*data)
                }
                xy = true;
            }
            _ => {}
        }
    }
    if !xy || dims.is_some() != array {
        return Err(corrupt());
    }
    let array = dims.map(|(columns, rows)| ArrayReference { points, columns, rows });
    Ok(PlacementTransform::Gds {
        origin: *points.first().ok_or_else(corrupt)?,
        transform: t,
        array,
    })
}

/// Build a canonical `PlacementTransform::Gds` from a virtually flattened sub-reference.
pub(super) fn instance_transform(grid: &l::Grid, r: &l::Instance) -> Result<PlacementTransform> {
    let spec = r.reference();
    let p = &spec.pose;
    let mag = p
        .mag
        .as_ref()
        .map(laylark_gds::real8::Real8::encode_exact)
        .transpose()
        .map_err(|_| corrupt())?;
    let angle = p
        .angle
        .as_ref()
        .map(laylark_gds::real8::Real8::encode_exact)
        .transpose()
        .map_err(|_| corrupt())?;
    let transform = Transform {
        flags: p.flags(),
        mag: mag.map(laylark_gds::real8::Real8::bytes),
        angle: angle.map(laylark_gds::real8::Real8::bytes),
    };
    if let Some(a) = &spec.array {
        let [s, c, b] = a.native_points(&p.origin);
        let points = [
            grid.xy(&s).map_err(|_| corrupt())?,
            grid.xy(&c).map_err(|_| corrupt())?,
            grid.xy(&b).map_err(|_| corrupt())?,
        ];
        Ok(PlacementTransform::Gds {
            origin: points[0],
            transform,
            array: Some(ArrayReference { points, columns: a.cols, rows: a.rows }),
        })
    } else {
        let origin = grid.xy(&p.origin).map_err(|_| corrupt())?;
        Ok(PlacementTransform::Gds { origin, transform, array: None })
    }
}

/// Build and pack a filtered copy of `donor`'s own segment omitting pin-rendered labels.
/// Called at most once per distinct donor that has non-empty `pin_label_ordinals`.
pub(super) fn build_flat_segment(
    pages: &domain::Pages,
    blobs: &laylark_record::blob::MemoryBlobStore,
    donor: &l::FrozenCell,
    pack: &mut Pack,
) -> Result<Hash> {
    let own_skips: BTreeSet<u64> = donor
        .pin_label_ordinals()
        .iter()
        .filter_map(|&ord| donor.gds_to_own_ordinal(ord))
        .collect();
    let mut staged_pages: Vec<(Hash, Arc<[u8]>)> = Vec::new();
    let mut builder = laylark_record::SegmentBuilder::new(|h, bytes| {
        staged_pages.push((h, Arc::from(bytes)));
        Ok(())
    });
    let segment = donor.segment();
    let mut scratch = Vec::new();
    for (i, entry) in segment.directory().iter().enumerate() {
        let bytes = domain::load_page(pages, blobs, entry.hash)?;
        let page = segment.open_page(i, &bytes)?;
        for elem in page.elements() {
            let elem = elem?;
            if own_skips.contains(&elem.ordinal) {
                continue;
            }
            if let ElementData::Compact(c) = elem.data {
                builder.push_compact(c)?;
            } else {
                scratch.clear();
                elem.write_gds(&mut scratch, |h| Ok(Some(domain::load_page(pages, blobs, h)?)))?;
                builder.push_gds_element(&scratch)?;
            }
        }
    }
    let flat = builder.finish()?;
    for (h, bytes) in staged_pages {
        if pages.is_spilled() {
            let len = bytes.len() as u64;
            pages.insert_arc(h, bytes)?;
            pack.put_pooled(h, len)?;
        } else {
            pack.put(h, bytes)?;
        }
    }
    pack.put(flat.hash(), flat.encode_header()?.into())?;
    Ok(flat.hash())
}
