//! World-aligned coverage. Only unstyled plane payloads live across requests.
use super::*;
use laylark_record::{
    Bounds, Layer,
    display::{DisplayBlock, Encoding, Payload, Plane},
};
use laylark_view::session::{Scope, Stamp, Target};
use std::sync::{Arc, Mutex};

pub(super) fn side(step: u32) -> u16 {
    if step > 1 { 512 } else { 256 }
}

pub(super) fn intersection(area: Bounds, scope: Bounds) -> Bounds {
    Bounds {
        min: [0, 1].map(|i| area.min[i].max(scope.min[i])),
        max: [0, 1].map(|i| area.max[i].min(scope.max[i])),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TileKey {
    content: Hash,
    layer: Layer,
    group: u32,
    scale: (i64, u32),
    phase: [(i128, i128, i64); 2],
    dpr: (i64, u32),
    cross_width: u32,
    mask: u16,
    step: u32,
    tile: [i64; 2],
    approximate: bool,
}

pub(super) struct Grid {
    first: TileKey,
    origin: [i64; 2],
    end: [i64; 2],
}

impl Grid {
    pub(super) fn new(content: Hash, view: Viewport, s: Scope) -> Option<Self> {
        let Target::Tiles { plane_mask } = s.target else { return None };
        let g = view.grid;
        let scale = g.dbu_per_pixel;
        let step = i64::from(s.step);
        let side = i64::from(side(s.step));
        let span = side * step;
        let mut phase = [(0, 1, 0); 2];
        let mut tile = [0; 2];
        let mut origin = [0; 2];
        let end = s.covered_box.max;
        for i in 0..2 {
            // Device coordinate of the first sample relative to world zero,
            // using the same half-pixel viewport center as raster::project.
            let c = g.center[i];
            let d = 2 * i128::from(c.den) * i128::from(scale.num);
            if d <= 0 || step == 0 {
                return None;
            }
            let delta = 2 * (i128::from(s.covered_box.min[i]) - i128::from(g.offset[i]))
                - i128::from(view.device_box.min[i])
                - i128::from(view.device_box.max[i]);
            let n = delta
                .checked_mul(d / 2)?
                .checked_add(2 * i128::from(c.num) * i128::from(scale.den))?;
            let whole = i64::try_from(n.div_euclid(d)).ok()?;
            let r = n.rem_euclid(d);
            let (mut a, mut b) = (d, r);
            while b != 0 {
                (a, b) = (b, a % b);
            }
            phase[i] = (r / a, d / a, whole.rem_euclid(step));
            let sample = whole.div_euclid(step);
            tile[i] = sample.div_euclid(side);
            origin[i] = s.covered_box.min[i].checked_sub(sample.rem_euclid(side) * step)?;
            i32::try_from(origin[i]).ok()?;
            i32::try_from(end[i].checked_add(span)?).ok()?;
        }
        let first = TileKey {
            content,
            layer: s.layer,
            group: s.group,
            scale: (scale.num, scale.den),
            phase,
            dpr: (g.dpr.num, g.dpr.den),
            cross_width: g.cross_width,
            mask: plane_mask,
            step: s.step,
            tile,
            approximate: s.step > 1,
        };
        let count = (0..2).map(|i| (end[i] - origin[i] + span - 1) / span).product::<i64>();
        (count <= 4096).then_some(Self { first, origin, end })
    }
    // Canonical enumeration remains independent of presentation order.
    pub(super) fn tiles_spiral(&self, area: Bounds) -> Vec<(TileKey, Bounds)> {
        let mut tiles: Vec<_> = self.tiles().collect();
        tiles.sort_unstable_by_key(|(_, b)| {
            let [x, y] = [0, 1].map(|i| b.min[i] + b.max[i] - area.min[i] - area.max[i]);
            // Clockwise around each square ring, starting along the top.
            let r = x.abs().max(y.abs());
            let along = if y == r {
                x + r
            } else if x == r {
                3 * r - y
            } else if y == -r {
                5 * r - x
            } else {
                7 * r + y
            };
            let outside = (0..2).any(|i| b.max[i] <= area.min[i] || b.min[i] >= area.max[i]);
            (outside, r, along)
        });
        tiles
    }

    pub(super) fn tiles(&self) -> impl Iterator<Item = (TileKey, Bounds)> + '_ {
        let span = i64::from(self.first.step) * i64::from(side(self.first.step));
        let [w, h] = [0, 1].map(|i| (self.end[i] - self.origin[i] + span - 1) / span);
        (0..h).flat_map(move |y| {
            (0..w).map(move |x| {
                let mut k = self.first;
                k.tile[0] += x;
                k.tile[1] += y;
                let min = [self.origin[0] + span * x, self.origin[1] + span * y];
                (k, Bounds { min, max: min.map(|v| v + span) })
            })
        })
    }
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<Lru>);
// Bounds has no Ord. Keep both corners, including the clipped edge phase.
const FAILURE_BYTES: u64 = 384;
#[derive(Default)]
struct Lru {
    failed: BTreeSet<(TileKey, [i64; 2], [i64; 2])>,
    entries: BTreeMap<TileKey, (u64, Arc<Coverage>)>,
    age: BTreeMap<u64, TileKey>,
    clock: u64,
    bytes: u64,
    cap: u64,
}
impl Lru {
    fn trim(&mut self) {
        while self.bytes > self.cap {
            let Some((_, key)) = self.age.pop_first() else { break };
            if let Some((_, old)) = self.entries.remove(&key) {
                self.bytes -= old.bytes();
            }
        }
    }
}
impl Cache {
    pub(super) fn bytes(&self) -> u64 {
        self.0.lock().unwrap().bytes
    }
    pub(super) fn resize(&self, cap: u64) {
        let mut l = self.0.lock().unwrap();
        l.cap = cap;
        if cap == 0 || l.bytes > cap {
            l.bytes -= l.failed.len() as u64 * FAILURE_BYTES;
            l.failed.clear();
        }
        l.trim();
    }
    pub(super) fn remember_failure(&self, key: TileKey, clip: Bounds) {
        let mut l = self.0.lock().unwrap();
        if key.step > 1
            && l.failed.len() < 16_384
            && (l.failed.len() as u64 + 1) * FAILURE_BYTES <= l.cap
            && l.failed.insert((key, clip.min, clip.max))
        {
            l.bytes += FAILURE_BYTES;
            l.trim();
        }
    }
    pub(super) fn failed_in(&self, grid: &Grid, covered: Bounds) -> bool {
        let l = self.0.lock().unwrap();
        !l.failed.is_empty()
            && grid.tiles().any(|(key, area)| {
                let clip = intersection(area, covered);
                l.failed.contains(&(key, clip.min, clip.max))
            })
    }
    pub(super) fn has_any(&self, grid: &Grid) -> bool {
        let l = self.0.lock().unwrap();
        grid.tiles().any(|(k, _)| l.entries.contains_key(&k))
    }
    pub(super) fn get(&self, k: TileKey) -> Option<Arc<Coverage>> {
        let mut l = self.0.lock().unwrap();
        l.clock += 1;
        let now = l.clock;
        let (age, value) = l.entries.get_mut(&k)?;
        let old = std::mem::replace(age, now);
        let value = value.clone();
        l.age.remove(&old);
        l.age.insert(now, k);
        Some(value)
    }
    pub(super) fn put(&self, k: TileKey, v: Arc<Coverage>) {
        let mut l = self.0.lock().unwrap();
        let bytes = v.bytes();
        if bytes > l.cap || l.entries.contains_key(&k) {
            return;
        }
        l.clock += 1;
        let now = l.clock;
        l.bytes += bytes;
        l.age.insert(now, k);
        l.entries.insert(k, (now, v));
        l.trim();
    }
}

struct Channel {
    stride: usize,
    plane: Plane,
    encoding: Encoding,
    data: Box<[u8]>,
}
#[derive(Default)]
pub(super) struct Coverage {
    planes: Vec<Channel>,
    pub(super) approximate: bool,
}
impl Coverage {
    fn bytes(&self) -> u64 {
        // Include conservative B-tree, Arc and descriptor overhead even for empty tiles.
        1024 + (self.planes.capacity() * size_of::<Channel>()) as u64
            + self.planes.iter().map(|p| p.data.len() as u64).sum::<u64>()
    }
    pub(super) fn capture(
        batch: &laylark_view::session::Batch<'_>,
        approximate: bool,
    ) -> Result<Self> {
        let mut planes = Vec::new();
        for f in batch.frames() {
            let block = DisplayBlock::decode(f.bytes(), u64::MAX)?;
            let Payload::Tile { plane, encoding, data, width, height, step, .. } = block.payload
            else {
                return Err(Error::Stale);
            };
            if width != side(step) || height != width {
                return Err(Error::Stale);
            }
            planes.push(Channel { stride: usize::from(width), plane, encoding, data: data.into() });
        }
        Ok(Self { planes, approximate })
    }
    pub(super) fn blocks(
        &self,
        s: Scope,
        stamp: Stamp,
        area: Bounds,
        mut emit: impl FnMut(DisplayBlock<'_>) -> Result<()>,
    ) -> Result<()> {
        let step = i64::from(s.step);
        let Bounds { min: lo, max: hi } = intersection(area, s.covered_box);
        let [width, height] = [0, 1]
            .map(|i| u16::try_from((hi[i] - lo[i]) / step).expect("validated tile dimensions"));
        let x = usize::try_from((lo[0] - area.min[0]) / step).map_err(|_| Error::Reduce)?;
        let y = usize::try_from((area.max[1] - hi[1]) / step).map_err(|_| Error::Reduce)?;
        for p in &self.planes {
            let cropped;
            let (encoding, data) = if (width, height) == (side(s.step), side(s.step))
                || p.encoding == Encoding::Full
            {
                (p.encoding, p.data.as_ref())
            } else {
                let Some((encoding, bytes)) = p.encode_crop(x, y, width, height)? else {
                    continue;
                };
                cropped = bytes;
                (encoding, cropped.as_slice())
            };
            let block = DisplayBlock {
                revision: stamp.revision,
                view: stamp.view,
                layer: s.layer,
                group: s.group,
                payload: Payload::Tile {
                    origin: lo.map(|v| i32::try_from(v).expect("validated grid")),
                    width,
                    height,
                    step: s.step,
                    plane: p.plane,
                    encoding,
                    data,
                },
            };
            emit(block)?;
        }
        Ok(())
    }
}

impl Channel {
    fn encode_crop(
        &self,
        x: usize,
        y: usize,
        width: u16,
        height: u16,
    ) -> Result<Option<(Encoding, Vec<u8>)>> {
        let raw = self.crop(x, y, usize::from(width), usize::from(height));
        let samples = u64::from(width) * u64::from(height);
        let count: u64 = raw.iter().map(|b| u64::from(b.count_ones())).sum();
        if count == 0 {
            return Ok(None);
        }
        if count == samples {
            return Ok(Some((Encoding::Full, Vec::new())));
        }
        // Bound temporary storage by the raw size even for a checkerboard.
        let mut runs = Vec::new();
        laylark_raster::encode_runs(&raw, samples, |b| {
            if runs.len() < raw.len() {
                runs.push(b);
            }
        })?;
        Ok(Some(if runs.len() < raw.len() { (Encoding::Runs, runs) } else { (Encoding::Raw, raw) }))
    }

    // Payload was validated at capture. LLDB rows are top-first without padding.
    fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; (w * h).div_ceil(8)];
        let mut mark = |i: usize| out[i / 8] |= 1 << (i % 8);
        if self.encoding == Encoding::Runs {
            let mut bytes = self.data.iter();
            let mut number = || {
                let mut n = 0;
                for (j, &b) in bytes.by_ref().enumerate() {
                    n |= usize::from(b & 127) << (7 * j);
                    if b < 128 {
                        return Some(n);
                    }
                }
                None
            };
            let mut end = 0;
            while let Some(gap) = number() {
                let start = end + gap;
                end = start + number().unwrap();
                for row in (start / self.stride).max(y)..end.div_ceil(self.stride).min(y + h) {
                    let base = row * self.stride + x;
                    for i in start.max(base)..end.min(base + w) {
                        mark((row - y) * w + i - base)
                    }
                }
            }
        } else {
            for row in 0..h {
                let base = (y + row) * self.stride + x;
                for col in 0..w {
                    let i = base + col;
                    if self.data[i / 8] & (1 << (i % 8)) != 0 {
                        mark(row * w + col)
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::session::{ALL_PLANES, Grid as ViewGrid, Ratio};
    #[test]
    fn full_and_checkerboard_crops_select_smallest_payload() {
        let mut channel = Channel {
            stride: 256,
            plane: Plane::Interior,
            encoding: Encoding::Raw,
            data: vec![0; 256 * 32].into(),
        };
        assert_eq!(channel.encode_crop(0, 0, 128, 128).unwrap(), None);
        for row in 0..128 {
            channel.data[row * 32..row * 32 + 16].fill(0xff);
            channel.data[row * 32 + 16..row * 32 + 32].fill([0x55, 0xaa][row % 2]);
        }
        assert_eq!(channel.encode_crop(0, 0, 128, 128).unwrap(), Some((Encoding::Full, vec![])));
        let (encoding, data) = channel.encode_crop(128, 0, 128, 128).unwrap().unwrap();
        assert_eq!(encoding, Encoding::Raw);
        assert_eq!(data.len(), 2048);
    }

    #[test]
    fn coarse_crop_uses_full_stride_for_raw_and_runs() {
        let mut raw = vec![0; 512 * 64];
        raw[400 * 64 + 50] = 0b110;
        let mut runs = vec![];
        laylark_raster::encode_runs(&raw, 512 * 512, |b| runs.push(b)).unwrap();
        for (encoding, data) in [(Encoding::Raw, raw), (Encoding::Runs, runs)] {
            let channel =
                Channel { stride: 512, plane: Plane::Interior, encoding, data: data.into() };
            assert_eq!(channel.crop(400, 399, 4, 2), [0x60]);
        }
    }

    #[test]
    fn fractional_dpr_pan_reuses_every_overlapping_tile() {
        for (num, den) in [(5, 4), (3, 2)] {
            for step in [1, 4] {
                let grid = |offset, max| {
                    let area = Bounds { min: [0; 2], max };
                    let view = Viewport {
                        device_box: area,
                        credit: 1 << 24,
                        grid: ViewGrid {
                            center: [Ratio { num: -7, den: 3 }; 2],
                            dbu_per_pixel: Ratio { num: den.into(), den: num },
                            offset,
                            dpr: Ratio { num: num.into(), den },
                            cross_width: 1,
                            halo: false,
                        },
                    };
                    let scope = Scope {
                        layer: Layer(1, 0),
                        group: 0,
                        target: Target::Tiles { plane_mask: ALL_PLANES },
                        step,
                        covered_box: area,
                    };
                    Grid::new(Hash::of(b"pan"), view, scope).unwrap()
                };
                let first = grid([0, 0], [3072, 2048]);
                let span = if step == 1 { 256 } else { 2048 };
                assert!(first.tiles().all(|(_, b)| b.max == b.min.map(|v| v + span)));
                let cache = Cache::default();
                cache.resize(1 << 20);
                let mut resident = BTreeSet::new();
                for (k, _) in first.tiles() {
                    resident.insert(k.tile);
                    cache.put(k, Arc::new(Coverage::default()));
                }
                for max in [[3072, 2048], [3064, 2064]] {
                    let pan = grid([-352, 124], max);
                    assert_eq!(pan.first.phase, first.first.phase);
                    let mut hits = 0;
                    for (k, _) in pan.tiles() {
                        let hit = cache.get(k).is_some();
                        assert_eq!(hit, resident.contains(&k.tile));
                        hits += usize::from(hit);
                    }
                    assert!(hits > 0);
                }
            }
        }
    }

    #[test]
    fn shared_surround_preserves_phase_across_regions() {
        for (num, den) in [(1, 1), (5, 4), (3, 2), (2, 1)] {
            for step in [1u32, 4] {
                let dim = |n: u32| i64::from(((n * num + den / 2) / den).next_multiple_of(step));
                let side = [dim(1365), dim(767)];
                let center = side.map(|n| n + 32);
                let mut view = Viewport {
                    device_box: Bounds { min: [0; 2], max: center },
                    credit: 1 << 24,
                    grid: ViewGrid {
                        center: [Ratio { num: -7, den: 3 }; 2],
                        dbu_per_pixel: Ratio { num: den.into(), den: num },
                        offset: [-16, 8],
                        dpr: Ratio { num: num.into(), den },
                        cross_width: 1,
                        halo: false,
                    },
                };
                let phase = |v, covered_box| {
                    Grid::new(
                        Hash::of(b"regions"),
                        v,
                        Scope {
                            layer: Layer(1, 0),
                            group: 0,
                            target: Target::Tiles { plane_mask: ALL_PLANES },
                            step,
                            covered_box,
                        },
                    )
                    .unwrap()
                    .first
                    .phase
                };
                let original = phase(view, view.device_box);
                let edges =
                    [0, 1].map(|i| [0, side[i], side[i] + center[i], 2 * side[i] + center[i]]);
                view.device_box.max = edges.map(|e| e[3]);
                for x in 0..3 {
                    for y in 0..3 {
                        let area = Bounds {
                            min: [edges[0][x], edges[1][y]],
                            max: [edges[0][x + 1], edges[1][y + 1]],
                        };
                        assert_eq!(phase(view, area), original);
                    }
                }
            }
        }
    }

    #[test]
    fn exact_phase_isolation_and_eviction() {
        let one = Ratio { num: 1, den: 1 };
        let area = Bounds { min: [-41, -17], max: [1495, 1007] };
        let view = Viewport {
            device_box: area,
            credit: 1 << 24,
            grid: ViewGrid {
                center: [Ratio { num: -7, den: 3 }; 2],
                dbu_per_pixel: Ratio { num: 5, den: 3 },
                offset: [-11, 23],
                dpr: one,
                cross_width: 2,
                halo: false,
            },
        };
        let scope = Scope {
            layer: Layer(3, 1),
            group: 0,
            target: Target::Tiles { plane_mask: ALL_PLANES },
            step: 1,
            covered_box: area,
        };
        let keys = |v, s| {
            Grid::new(Hash::of(b"test"), v, s).unwrap().tiles().map(|(k, _)| k).collect::<Vec<_>>()
        };
        let grid = Grid::new(Hash::of(b"test"), view, scope).unwrap();
        let cache = Cache::default();
        cache.resize(4096);
        let coarse = Grid::new(Hash::of(b"test"), view, Scope { step: 4, ..scope }).unwrap();
        let (k, b) = coarse.tiles().next().unwrap();
        cache.remember_failure(k, intersection(b, area));
        assert!(cache.failed_in(&coarse, area));
        assert!(!cache.failed_in(&grid, area));
        let mut clipped = area;
        clipped.min[0] += 4;
        assert!(!cache.failed_in(&coarse, clipped));
        cache.resize(0);
        assert!(!cache.failed_in(&coarse, area));
        let spiral = grid.tiles_spiral(area);
        let radius = |b: Bounds| {
            (0..2).map(|i| (b.min[i] + b.max[i] - area.min[i] - area.max[i]).abs()).max().unwrap()
        };
        assert!(spiral.windows(2).all(|p| radius(p[0].1) <= radius(p[1].1)));
        let focus = Bounds { min: [10, 400], max: [1450, 600] };
        let focused = grid.tiles_spiral(focus);
        let inside = |b: Bounds| (0..2).all(|i| b.max[i] > focus.min[i] && b.min[i] < focus.max[i]);
        let n = focused.iter().filter(|(_, b)| inside(*b)).count();
        assert!(n > 0 && n < focused.len());
        assert!(focused[..n].iter().all(|(_, b)| inside(*b)));
        let planes = |tiles: Vec<(TileKey, Bounds)>| {
            tiles
                .into_iter()
                .flat_map(|(k, b)| {
                    assert_eq!(k.mask, ALL_PLANES);
                    (0..9).map(move |plane| (k, b.min, b.max, plane))
                })
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(planes(spiral), planes(grid.tiles().collect()));
        let a = keys(view, scope);
        let mut pan = view;
        pan.grid.center[0].num += 5 * 350;
        let b = keys(pan, scope);
        assert!(b.iter().filter(|k| a.contains(k)).count() > b.len() / 2);
        pan.grid.center[0].num += 1;
        assert!(!keys(pan, scope).iter().any(|k| a.contains(k)));
        for i in 0..5 {
            let (mut v, mut s) = (view, scope);
            match i {
                0 => v.grid.dbu_per_pixel.num += 1,
                1 => v.grid.dpr.num += 1,
                2 => s.target = Target::Tiles { plane_mask: 63 },
                3 => s.step = 4,
                _ => v.grid.cross_width += 1,
            }
            assert!(!keys(v, s).iter().any(|k| a.contains(k)));
        }
        let c = Cache::default();
        let empty = Arc::new(Coverage::default());
        let cap = empty.bytes() * 2;
        c.resize(cap);
        c.put(a[0], empty.clone());
        c.put(a[1], empty.clone());
        assert!(c.get(a[0]).is_some());
        c.put(a[2], empty);
        assert!(c.bytes() <= cap);
        assert!(c.get(a[1]).is_none());
        assert!(c.get(a[0]).is_some());
        assert!(c.get(TileKey { approximate: true, ..a[0] }).is_none());
        c.resize(0);
        assert_eq!(c.bytes(), 0);
    }
}
