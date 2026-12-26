use super::*;
use laylark_raster::Shape;
use laylark_view::session::Stamp;
use std::sync::atomic::{AtomicBool, Ordering};

/// One byte per overview sample, independent of the instance count.
pub(super) struct Occupancy<'a> {
    scope: Scope,
    stamp: Stamp,
    width: usize,
    bits: Vec<u8>,
    _lease: Lease<'a>,
    pub(super) used: bool,
}

impl<'a> Occupancy<'a> {
    pub(super) fn new(scope: Scope, stamp: Stamp, budget: &'a Budget<'a>) -> Result<Self> {
        let b = scope.covered_box;
        let [w, h] = [0, 1].map(|i| b.max[i].abs_diff(b.min[i]) / u64::from(scope.step));
        let len = w.checked_mul(h).filter(|&n| n > 0 && n <= 16 << 20).ok_or(Error::Reduce)?;
        let lease = budget.reserve(Class::Scratch, len)?;
        Ok(Self {
            scope,
            stamp,
            width: usize::try_from(w).map_err(|_| Error::Reduce)?,
            bits: vec![0; usize::try_from(len).map_err(|_| Error::Reduce)?],
            _lease: lease,
            used: false,
        })
    }
    pub(super) fn add(&mut self, a: [i64; 2], b: [i64; 2]) -> bool {
        let step = i64::from(self.scope.step);
        if (0..2).any(|i| a[i].abs_diff(b[i]) > 2 * u64::from(self.scope.step)) {
            return false;
        }
        let area = self.scope.covered_box;
        let [x, y] = [0, 1].map(|i| {
            let at = |v: i64| {
                usize::try_from((v.clamp(area.min[i], area.max[i]) - area.min[i]) / step)
                    .expect("bounded occupancy")
            };
            let lo = a[i].min(b[i]);
            // Preserve even a point which snapped to one device coordinate.
            let hi = a[i].max(b[i]).saturating_sub(1).max(lo);
            let end = if hi < area.min[i] {
                0
            } else if hi >= area.max[i] {
                at(area.max[i])
            } else {
                at(hi) + 1
            };
            at(lo)..end
        });
        if !x.is_empty() && !y.is_empty() {
            self.used = true;
            for row in y {
                let start = row * self.width;
                self.bits[start + x.start..start + x.end].fill(1);
            }
        }
        true
    }
    pub(super) fn emit(
        &self,
        parts: &mut Storage<'a, Part<'static>>,
        remaining: &mut usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<()> {
        if !self.used {
            return Ok(());
        }
        let [x, y] = self.scope.covered_box.min;
        let step = i64::from(self.scope.step);
        for (j, row) in self.bits.chunks_exact(self.width).enumerate() {
            if cancel.is_some_and(|v| v.load(Ordering::Relaxed)) {
                return Err(Error::Stale);
            }
            let mut i = 0;
            while i < row.len() {
                if row[i] == 0 {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < row.len() && row[i] != 0 {
                    i += 1;
                }
                if parts.rows.len() >= MAX_PARTS {
                    return Err(Error::Reduce);
                }
                let bottom = y + i64::try_from(j).map_err(|_| Error::Reduce)? * step;
                let shape = Shape::FillRect(
                    [x + i64::try_from(start).map_err(|_| Error::Reduce)? * step, bottom],
                    [x + i64::try_from(i).map_err(|_| Error::Reduce)? * step, bottom + step],
                );
                parts.push(remaining, Part::Device(self.stamp, shape))?;
            }
        }
        Ok(())
    }
}

#[test]
fn uncullable_page_cannot_certify_its_parent() {
    // Test the page directory directly. The external importer will already
    // reject a PATH without XY before it reaches planning.
    let mut segment = laylark_record::SegmentBuilder::new(|_, _| Ok(()));
    segment
        .push_gds_element(&[0, 4, 9, 0, 0, 6, 13, 2, 0, 1, 0, 6, 14, 2, 0, 0, 0, 4, 17, 0])
        .unwrap();
    let segment = segment.finish().unwrap();
    assert!(segment.directory()[0].uncullable);
    let leaf = CellInfo::local(&segment);
    assert!(!leaf.safe);
    assert!(matches!(leaf.extent, Extent::Unknown));
    let mut parent = CellInfo { safe: true, ..Default::default() };
    parent.include(&leaf, 10);
    assert!(!parent.safe);
}
