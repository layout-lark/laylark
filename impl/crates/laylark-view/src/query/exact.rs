use super::*;
use crate::vector::{Raw, raw};
use laylark_gds::real8::Real8;
use laylark_record::{
    CompactElement, ElementData, ElementView, Layer, Transform,
    graph::{
        ArrayReference, ElementLocation, Extent, NodeSemantics, PlacementElements,
        PlacementTransform, d4_apply_i32,
    },
};

pub struct FrameBounds<'a> {
    pub actual: Extent,
    pub language: &'a NodeSemantics,
}

/// Exact local columns. Raw GDS retains its properties and original transform records.
pub struct ExactElement<'a> {
    pub layer: Option<Layer>,
    pub ordinal: u64,
    pub data: ElementData<'a>,
    pub raw: Option<Raw<'a>>,
    budget: &'a Budget<'a>,
    work: std::cell::Cell<u64>,
}

impl<'a> Query<'a> {
    pub fn arguments(&self, node: NodeId) -> Result<&'a [u8]> {
        use laylark_record::graph::Arguments;
        match self.node(node)?.arguments {
            Arguments::Inline(data) => Ok(data),
            Arguments::External { hash, bytes } => {
                let data = self.blob(*hash)?;
                if size(data.len())? != *bytes {
                    return Err(Error::Stale);
                }
                Ok(data)
            }
        }
    }
    pub fn bounds(&self, node: NodeId) -> Result<FrameBounds<'a>> {
        let view = self.node(node)?;
        Ok(FrameBounds {
            actual: view.extent,
            language: view.semantics.ok_or(Error::Unavailable("pre-v3 language metadata"))?,
        })
    }

    /// Opaque, producer-versioned exact annotations. The host must check the schema.
    pub fn annotations(&self, node: NodeId) -> Result<&'a [u8]> {
        let hash = self.node(node)?.annotations.ok_or(Error::Unavailable("no annotations"))?;
        self.blob(hash)
    }

    fn blob(&self, hash: Hash) -> Result<&'a [u8]> {
        let bytes = self
            .record
            .store
            .bytes(hash)
            .ok_or(Error::Need(Need::Blob(hash)))?
            .read(self.budget)?;
        if Hash::of(bytes) != hash {
            return Err(Error::Stale);
        }
        Ok(bytes)
    }

    pub(super) fn local<'b>(
        &'b self,
        element: ElementView<'b>,
        work: &mut u64,
    ) -> Result<ExactElement<'b>> {
        let ElementView { layer, ordinal, data } = element;
        let data = if let ElementData::External { hash, length } = data {
            let bytes = self.blob(hash)?;
            if size(bytes.len())? != length {
                return Err(Error::Stale);
            }
            ElementData::Raw(bytes)
        } else {
            data
        };
        let raw = if let ElementData::Raw(bytes) = data {
            Some(raw::parse(bytes, || consume(work, 1))?)
        } else {
            None
        };
        Ok(ExactElement {
            layer,
            ordinal,
            data,
            raw,
            budget: self.budget,
            work: std::cell::Cell::new(*work),
        })
    }

    pub fn exact<T>(
        &self,
        node: NodeId,
        ordinal: u64,
        read: impl FnOnce(ExactElement<'_>) -> Result<T>,
    ) -> Result<T> {
        self.exact_with_work(node, ordinal, 1_000_000_000, read)
    }

    pub fn exact_with_work<T>(
        &self,
        node: NodeId,
        ordinal: u64,
        mut work: u64,
        read: impl FnOnce(ExactElement<'_>) -> Result<T>,
    ) -> Result<T> {
        consume(&mut work, 1)?;
        let location = self
            .record
            .graph
            .locate_element(node, ordinal)
            .ok_or(Error::Protocol("ordinal outside segment"))?;
        match location {
            ElementLocation::Own { node: target, own_ordinal } => {
                let segment = self.segment(target)?;
                let page = segment
                    .page_for_element(own_ordinal)
                    .ok_or(Error::Protocol("ordinal outside segment"))?;
                let opened = self.page(target, segment, id(page)?, &mut work)?;
                for element in opened.page.elements() {
                    let element = element?;
                    if element.ordinal == own_ordinal {
                        let mut exact = self.local(element, &mut work)?;
                        exact.ordinal = ordinal;
                        return read(exact);
                    }
                }
                Err(Error::Protocol("missing sealed ordinal"))
            }
            ElementLocation::Virtual {
                donor,
                donor_own_ordinal,
                orient,
                offset_dbu,
                is_uncut_box,
            } => {
                let segment = self.segment(donor)?;
                let page = segment
                    .page_for_element(donor_own_ordinal)
                    .ok_or(Error::Protocol("ordinal outside segment"))?;
                let opened = self.page(donor, segment, id(page)?, &mut work)?;
                for element in opened.page.elements() {
                    let element = element?;
                    if element.ordinal != donor_own_ordinal {
                        continue;
                    }
                    let base = self.local(element, &mut work)?;
                    let mut pts = Vec::new();
                    let mut raw_buf = Vec::new();
                    let map_pt = |p: [i32; 2]| {
                        d4_apply_i32(orient, offset_dbu, p)
                            .ok_or(Error::Protocol("virtual flatten coordinate overflow"))
                    };
                    let host_ref = || self.host_reference_transform(node, ordinal);
                    let data = match base.data {
                        ElementData::Rectangle { min, max, orientation } => {
                            let (nmin, nmax, norient) = transform_rect_orientation(
                                min,
                                max,
                                orientation,
                                orient,
                                offset_dbu,
                                is_uncut_box,
                            )?;
                            ElementData::Rectangle { min: nmin, max: nmax, orientation: norient }
                        }
                        ElementData::Polygon(points) => {
                            pts.try_reserve_exact(points.len()).map_err(|_| Error::Capacity)?;
                            for &p in points {
                                pts.push(map_pt(p)?);
                            }
                            ElementData::Polygon(&pts)
                        }
                        ElementData::Compact(CompactElement::Boundary { layer, points }) => {
                            pts.try_reserve_exact(points.len()).map_err(|_| Error::Capacity)?;
                            for &p in points {
                                pts.push(map_pt(p)?);
                            }
                            ElementData::Compact(CompactElement::Boundary { layer, points: &pts })
                        }
                        ElementData::Compact(CompactElement::Path { layer, points, width, ends }) => {
                            pts.try_reserve_exact(points.len()).map_err(|_| Error::Capacity)?;
                            for &p in points {
                                pts.push(map_pt(p)?);
                            }
                            ElementData::Compact(CompactElement::Path {
                                layer,
                                points: &pts,
                                width,
                                ends,
                            })
                        }
                        ElementData::Compact(CompactElement::Text { layer, origin, text }) => {
                            ElementData::Compact(CompactElement::Text {
                                layer,
                                origin: map_pt(origin)?,
                                text,
                            })
                        }
                        ElementData::Compact(CompactElement::SRef { name, origin, transform }) => {
                            let (origin, transform) = if let Some((ho, ht, _)) = host_ref() {
                                (ho, ht)
                            } else {
                                (map_pt(origin)?, compose_gds_transform(transform, orient)?)
                            };
                            if is_non_canonical_ref_transform(transform) {
                                encode_raw_sref(&mut raw_buf, name, origin, transform)?;
                                ElementData::Raw(&raw_buf)
                            } else {
                                ElementData::Compact(CompactElement::SRef {
                                    name,
                                    origin,
                                    transform,
                                })
                            }
                        }
                        ElementData::Compact(CompactElement::ARef {
                            name,
                            points,
                            columns,
                            rows,
                            transform,
                        }) => {
                            let (points, columns, rows, transform) =
                                if let Some((_, ht, Some(arr))) = host_ref() {
                                    (arr.points, arr.columns, arr.rows, ht)
                                } else {
                                    (
                                        [
                                            map_pt(points[0])?,
                                            map_pt(points[1])?,
                                            map_pt(points[2])?,
                                        ],
                                        columns,
                                        rows,
                                        compose_gds_transform(transform, orient)?,
                                    )
                                };
                            if is_non_canonical_ref_transform(transform) {
                                encode_raw_aref(
                                    &mut raw_buf,
                                    name,
                                    points,
                                    columns,
                                    rows,
                                    transform,
                                )?;
                                ElementData::Raw(&raw_buf)
                            } else {
                                ElementData::Compact(CompactElement::ARef {
                                    name,
                                    points,
                                    columns,
                                    rows,
                                    transform,
                                })
                            }
                        }
                        ElementData::Raw(bytes) => {
                            let href = if bytes.get(2).is_some_and(|&c| c == 0x0a || c == 0x0b) {
                                host_ref()
                            } else {
                                None
                            };
                            transform_raw_element(bytes, &mut raw_buf, orient, offset_dbu, href)?;
                            ElementData::Raw(&raw_buf)
                        }
                        ElementData::External { .. } => {
                            return Err(Error::Stale);
                        }
                    };
                    let mut work_now = base.work.get();
                    let raw = if let ElementData::Raw(bytes) = data {
                        Some(raw::parse(bytes, || consume(&mut work_now, 1))?)
                    } else {
                        None
                    };
                    return read(ExactElement {
                        layer: base.layer,
                        ordinal,
                        data,
                        raw,
                        budget: base.budget,
                        work: std::cell::Cell::new(work_now),
                    });
                }
                Err(Error::Protocol("missing sealed ordinal"))
            }
        }
    }
}
/// Exact scalar shared by measurements and host-supplied evaluation parameters.
pub use laylark_num::Num;

#[derive(Debug, Eq, PartialEq)]
pub struct Measurements {
    pub min: [Num; 2],
    pub max: [Num; 2],
    pub width: Num,
    pub height: Num,
    pub area: Num,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Dimensions {
    pub min: [Num; 2],
    pub max: [Num; 2],
    pub width: Num,
    pub height: Num,
}

impl ExactElement<'_> {
    /// The original envelope exists even when the winding rule forbids area readback.
    pub fn dimensions(&self) -> Result<Dimensions> {
        use laylark_gds::record::RecordKind;
        use laylark_record::CompactElement;
        match &self.data {
            ElementData::Rectangle { min, max, .. } => self.measure([*min, *max].into_iter()),
            ElementData::Polygon(points)
            | ElementData::Compact(CompactElement::Boundary { points, .. }) => {
                self.measure(points.iter().copied())
            }
            ElementData::Raw(_)
                if self
                    .raw
                    .as_ref()
                    .is_some_and(|r| matches!(r.kind, RecordKind::Box | RecordKind::Boundary)) =>
            {
                self.measure(self.raw.as_ref().ok_or(Error::Stale)?.points())
            }
            _ => Err(Error::Unavailable("not a physical boundary")),
        }
    }

    /// Validate the global winding rule before reporting a physical area.
    pub fn boundary(&self) -> Result<Measurements> {
        let Dimensions { min, max, width, height } = self.dimensions()?;
        let area = match &self.data {
            ElementData::Rectangle { .. } => &width * &height,
            ElementData::Polygon(points) => self.checked_area(points.iter().copied(), true)?,
            ElementData::Compact(laylark_record::CompactElement::Boundary { points, .. }) => {
                self.checked_area(points.iter().copied(), false)?
            }
            ElementData::Raw(_) => {
                self.checked_area(self.raw.as_ref().ok_or(Error::Stale)?.points(), false)?
            }
            _ => return Err(Error::Unavailable("not a physical boundary")),
        };
        Ok(Measurements { min, max, width, height, area })
    }

    fn checked_area(
        &self,
        points: impl ExactSizeIterator<Item = [i32; 2]>,
        open: bool,
    ) -> Result<Num> {
        use laylark_geom::{GeomContext, GeomLimits, Point, Polygon, Region};
        let count = points.len().checked_add(usize::from(open)).ok_or(Error::Capacity)?;
        // Bound overlay growth even for adversarial inputs with many crossings.
        let n = size(count)?;
        let scratch = n.checked_mul(4096).ok_or(Error::Reduce)?;
        let _lease = self
            .budget
            .reserve(Class::Scratch, scratch.checked_add(n * 128).ok_or(Error::Reduce)?)?;
        let mut ctx = GeomContext::new(GeomLimits {
            work: self.work.get(),
            scratch_bytes: scratch,
            ..Default::default()
        });
        let mut xy = crate::buffer(count)?;
        for [x, y] in points {
            xy.push(Point::new(x, y));
        }
        if open {
            xy.push(xy.first().ok_or(Error::Protocol("empty boundary"))?.clone());
        }
        let result = Polygon::new(&mut ctx, &xy)
            .and_then(|polygon| Region::from_polygon(&mut ctx, &polygon))
            .and_then(|region| region.area(&mut ctx));
        self.work.set(self.work.get() - ctx.usage().work);
        match result {
            Ok(area) => Ok(area),
            Err(err) if err.diagnostic().is_some_and(|d| d.code.as_str() == "E6-1") => {
                Err(Error::Unavailable("undefined area of self-intersecting boundary"))
            }
            Err(err) => Err(err.into()),
        }
    }
    fn measure(&self, mut points: impl ExactSizeIterator<Item = [i32; 2]>) -> Result<Dimensions> {
        self.work.set(self.work.get().checked_sub(size(points.len())?).ok_or(Error::Reduce)?);
        let first = points.next().ok_or(Error::Protocol("empty boundary"))?;
        let (mut lo, mut hi) = (first, first);
        for p in points {
            for i in 0..2 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        let (min, max) = (lo.map(Num::from), hi.map(Num::from));
        Ok(Dimensions { width: &max[0] - &min[0], height: &max[1] - &min[1], min, max })
    }
}

impl Query<'_> {
    fn host_reference_transform(
        &self,
        node: NodeId,
        ordinal: u64,
    ) -> Option<([i32; 2], Transform, Option<ArrayReference>)> {
        let extract = |list: &[Placement]| {
            list.iter().find_map(|p| {
                if matches!(p.elements, PlacementElements::Reference { element, .. } if element == ordinal)
                    && let PlacementTransform::Gds { origin, transform, array } = &p.transform
                {
                    Some((*origin, *transform, *array))
                } else {
                    None
                }
            })
        };
        if let Some(list) = self.record.graph.placements(node) {
            return extract(list);
        }
        if let Some(pages) = self.record.graph.reference_pages(node) {
            for rp in pages {
                if let Some(list) = self.record.store.companion(node, rp.page)
                    && let Some(found) = extract(list)
                {
                    return Some(found);
                }
            }
        }
        None
    }
}

fn rect_points(min: [i32; 2], max: [i32; 2], orientation: u8) -> [[i32; 2]; 4] {
    let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
    let start = usize::from(orientation & 3);
    let step = if orientation & 4 == 0 { 1 } else { 3 };
    std::array::from_fn(|i| corners[(start + step * i) % 4])
}

fn transform_rect_orientation(
    min: [i32; 2],
    max: [i32; 2],
    orientation: u8,
    orient: u8,
    offset_dbu: [i64; 2],
    is_uncut_box: bool,
) -> Result<([i32; 2], [i32; 2], u8)> {
    let map_pt = |p: [i32; 2]| {
        d4_apply_i32(orient, offset_dbu, p)
            .ok_or(Error::Protocol("virtual flatten coordinate overflow"))
    };
    if is_uncut_box {
        let a = map_pt(min)?;
        let b = map_pt(max)?;
        return Ok(([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])], 0));
    }
    let pts = rect_points(min, max, orientation);
    let p0 = map_pt(pts[0])?;
    let p1 = map_pt(pts[1])?;
    let p2 = map_pt(pts[2])?;
    let nmin = [p0[0].min(p2[0]), p0[1].min(p2[1])];
    let nmax = [p0[0].max(p2[0]), p0[1].max(p2[1])];
    let corners = [nmin, [nmax[0], nmin[1]], nmax, [nmin[0], nmax[1]]];
    let start = corners.iter().position(|&c| c == p0).unwrap_or(0);
    let cw = if corners[(start + 1) % 4] == p1 { 0u8 } else { 4u8 };
    Ok((nmin, nmax, (start as u8) | cw))
}

fn compose_gds_transform(base: Transform, orient: u8) -> Result<Transform> {
    if orient == 0 {
        return Ok(base);
    }
    let mirrored = orient >= 4;
    let deg = i64::from(orient & 3) * 90;
    let flags = base.flags ^ if mirrored { 0x8000 } else { 0 };
    let angle = if base.flags & 0x0002 != 0 {
        base.angle
    } else {
        let old = match base.angle {
            Some(b) => Real8::from_bytes_with_policy(b, laylark_gds::ReadPolicy::TapeoutCompat)
                .map_err(|_| Error::Protocol("invalid REAL8 angle"))?
                .to_num()
                .map_err(|_| Error::Protocol("invalid REAL8 angle"))?,
            None => Num::ZERO,
        };
        let base_deg = Num::from(deg);
        let sum = if mirrored { &base_deg - &old } else { &base_deg + &old };
        let rem = sum
            .rem(&Num::from(360))
            .map_err(|_| Error::Protocol("invalid angle modulus"))?;
        Some(
            Real8::encode_exact(&rem)
                .map_err(|_| Error::Protocol("transformed angle not REAL8"))?
                .bytes(),
        )
    };
    Ok(Transform { flags, mag: base.mag, angle })
}

const REAL8_ONE: [u8; 8] = [0x41, 0x10, 0, 0, 0, 0, 0, 0];
const REAL8_ZERO: [u8; 8] = [0; 8];

fn is_non_canonical_ref_transform(tf: Transform) -> bool {
    tf.angle == Some(REAL8_ZERO) || tf.mag == Some(REAL8_ONE)
}

fn push_gds_ascii(out: &mut Vec<u8>, code: u8, bytes: &[u8]) -> Result<()> {
    let pad = bytes.len() & 1;
    let len = bytes.len().checked_add(4 + pad).ok_or(Error::Capacity)?;
    let len_u16 = u16::try_from(len).map_err(|_| Error::Protocol("GDS record too long"))?;
    out.try_reserve(len).map_err(|_| Error::Capacity)?;
    out.extend_from_slice(&len_u16.to_be_bytes());
    out.push(code);
    out.push(0x06);
    out.extend_from_slice(bytes);
    if pad == 1 {
        out.push(0);
    }
    Ok(())
}

fn encode_raw_sref(
    out: &mut Vec<u8>,
    name: &[u8],
    origin: [i32; 2],
    transform: Transform,
) -> Result<()> {
    push_gds_record(out, 0x0a, 0x00, &[])?;
    push_gds_ascii(out, 0x12, name)?;
    push_gds_transform(out, transform)?;
    let mut xy = [0u8; 8];
    xy[0..4].copy_from_slice(&origin[0].to_be_bytes());
    xy[4..8].copy_from_slice(&origin[1].to_be_bytes());
    push_gds_record(out, 0x10, 0x03, &xy)?;
    push_gds_record(out, 0x11, 0x00, &[])
}

fn encode_raw_aref(
    out: &mut Vec<u8>,
    name: &[u8],
    points: [[i32; 2]; 3],
    columns: u16,
    rows: u16,
    transform: Transform,
) -> Result<()> {
    push_gds_record(out, 0x0b, 0x00, &[])?;
    push_gds_ascii(out, 0x12, name)?;
    push_gds_transform(out, transform)?;
    let mut colrow = [0u8; 4];
    colrow[0..2].copy_from_slice(&columns.to_be_bytes());
    colrow[2..4].copy_from_slice(&rows.to_be_bytes());
    push_gds_record(out, 0x13, 0x02, &colrow)?;
    let mut xy = [0u8; 24];
    for (i, p) in points.iter().enumerate() {
        xy[i * 8..i * 8 + 4].copy_from_slice(&p[0].to_be_bytes());
        xy[i * 8 + 4..i * 8 + 8].copy_from_slice(&p[1].to_be_bytes());
    }
    push_gds_record(out, 0x10, 0x03, &xy)?;
    push_gds_record(out, 0x11, 0x00, &[])
}

fn push_gds_record(out: &mut Vec<u8>, code: u8, dtype: u8, payload: &[u8]) -> Result<()> {
    let len = payload.len().checked_add(4).ok_or(Error::Capacity)?;
    let len_u16 = u16::try_from(len).map_err(|_| Error::Protocol("GDS record too long"))?;
    out.try_reserve(len).map_err(|_| Error::Capacity)?;
    out.extend_from_slice(&len_u16.to_be_bytes());
    out.push(code);
    out.push(dtype);
    out.extend_from_slice(payload);
    Ok(())
}

fn push_gds_transform(out: &mut Vec<u8>, transform: Transform) -> Result<()> {
    if transform.flags != 0 || transform.mag.is_some() || transform.angle.is_some() {
        push_gds_record(out, 0x1a, 0x01, &transform.flags.to_be_bytes())?;
    }
    if let Some(mag) = transform.mag {
        push_gds_record(out, 0x1b, 0x05, &mag)?;
    }
    if let Some(angle) = transform.angle {
        push_gds_record(out, 0x1c, 0x05, &angle)?;
    }
    Ok(())
}

fn transform_raw_element(
    bytes: &[u8],
    out: &mut Vec<u8>,
    orient: u8,
    offset_dbu: [i64; 2],
    host_ref: Option<([i32; 2], Transform, Option<ArrayReference>)>,
) -> Result<()> {
    let opener = *bytes.get(2).ok_or(Error::Protocol("invalid raw GDS record"))?;
    let is_ref = opener == 0x0a || opener == 0x0b;
    let is_text = opener == 0x0c;

    let mut donor_tf = Transform::default();
    if is_ref || is_text {
        let mut at = 0usize;
        while at + 4 <= bytes.len() {
            let len = usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]));
            if len < 4 || at + len > bytes.len() {
                return Err(Error::Protocol("invalid raw GDS record"));
            }
            match (bytes[at + 2], len) {
                (0x1a, 6) => {
                    donor_tf.flags = u16::from_be_bytes([bytes[at + 4], bytes[at + 5]]);
                }
                (0x1b, 12) => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&bytes[at + 4..at + 12]);
                    donor_tf.mag = Some(b);
                }
                (0x1c, 12) => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&bytes[at + 4..at + 12]);
                    donor_tf.angle = Some(b);
                }
                _ => {}
            }
            at += len;
        }
    }

    let composed_tf = if is_ref {
        if let Some((_, ht, _)) = host_ref {
            Some(ht)
        } else {
            Some(compose_gds_transform(donor_tf, orient)?)
        }
    } else if is_text {
        Some(compose_gds_transform(donor_tf, orient)?)
    } else {
        None
    };

    out.try_reserve(bytes.len() + 32).map_err(|_| Error::Capacity)?;
    let mut at = 0usize;
    let mut wrote_tf = false;
    while at + 4 <= bytes.len() {
        let len = usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]));
        if len < 4 || at + len > bytes.len() {
            return Err(Error::Protocol("invalid raw GDS record"));
        }
        let code = bytes[at + 2];
        let dtype = bytes[at + 3];
        // Strip PROPATTR / PROPVALUE on flattened elements.
        if code == 0x2b || code == 0x2c {
            at += len;
            continue;
        }
        // For ref/text, replace STRANS/MAG/ANGLE with composed transform right before XY.
        if (is_ref || is_text) && matches!(code, 0x1a | 0x1b | 0x1c) {
            at += len;
            continue;
        }
        if opener == 0x0b && code == 0x13 && dtype == 0x02 {
            if let Some(tf) = composed_tf
                && !wrote_tf
            {
                push_gds_transform(out, tf)?;
                wrote_tf = true;
            }
            out.try_reserve(len).map_err(|_| Error::Capacity)?;
            out.extend_from_slice(&bytes[at..at + len]);
            at += len;
            continue;
        }
        if code == 0x10 && dtype == 0x03 {
            if let Some(tf) = composed_tf
                && !wrote_tf
            {
                push_gds_transform(out, tf)?;
                wrote_tf = true;
            }
            if is_ref && let Some((origin, _, array)) = host_ref {
                let mut payload = Vec::new();
                if opener == 0x0b && let Some(arr) = array {
                    for p in arr.points {
                        payload.extend_from_slice(&p[0].to_be_bytes());
                        payload.extend_from_slice(&p[1].to_be_bytes());
                    }
                } else {
                    payload.extend_from_slice(&origin[0].to_be_bytes());
                    payload.extend_from_slice(&origin[1].to_be_bytes());
                }
                push_gds_record(out, 0x10, 0x03, &payload)?;
            } else {
                let start = out.len();
                out.try_reserve(len).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(&bytes[at..at + len]);
                let mut p = start + 4;
                while p + 8 <= start + len {
                    let x = i32::from_be_bytes([out[p], out[p + 1], out[p + 2], out[p + 3]]);
                    let y = i32::from_be_bytes([out[p + 4], out[p + 5], out[p + 6], out[p + 7]]);
                    let [nx, ny] = d4_apply_i32(orient, offset_dbu, [x, y])
                        .ok_or(Error::Protocol("virtual flatten coordinate overflow"))?;
                    out[p..p + 4].copy_from_slice(&nx.to_be_bytes());
                    out[p + 4..p + 8].copy_from_slice(&ny.to_be_bytes());
                    p += 8;
                }
            }
            at += len;
            continue;
        }
        out.try_reserve(len).map_err(|_| Error::Capacity)?;
        out.extend_from_slice(&bytes[at..at + len]);
        at += len;
    }
    Ok(())
}
