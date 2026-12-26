//! Fallible reservations for variable-size geometry buffers.
use crate::{GeomContext, GeomResult};

pub(crate) fn with_capacity<T>(len: usize) -> GeomResult<Vec<T>> {
    #[cfg(test)]
    let len = tests::requested_capacity(len);
    let mut values = Vec::new();
    values.try_reserve_exact(len).map_err(|_| GeomContext::capacity_error())?;
    Ok(values)
}

pub(crate) fn filled<T: Clone>(len: usize, value: T) -> GeomResult<Vec<T>> {
    let mut values = with_capacity(len)?;
    values.resize(len, value);
    Ok(values)
}

pub(crate) fn push<T>(values: &mut Vec<T>, value: T) -> GeomResult<()> {
    values.try_reserve(1).map_err(|_| GeomContext::capacity_error())?;
    values.push(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Box2, GeomError, Point, Region};
    use laylark_diag::Kind;
    use std::cell::Cell;

    // Fail one specified reservation through Vec's real capacity-overflow path. No
    // process-wide allocator change, and no dependence on available host/WASI memory.
    thread_local! {
        static REFUSE: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    }

    pub(super) fn requested_capacity(len: usize) -> usize {
        if let Some((target, skip)) = REFUSE.get()
            && target == len
        {
            if skip == 0 {
                REFUSE.set(None);
                return usize::MAX;
            }
            REFUSE.set(Some((target, skip - 1)));
        }
        len
    }

    #[test]
    fn layer_build_and_query_reservations_are_fallible() -> GeomResult<()> {
        use crate::{ContentEnvelope, LayerIndex, LayerItem};
        let ctx = &mut GeomContext::default();
        let mut source = Vec::new();
        for id in 0..18u64 {
            let b = Box2::new(ctx, Point::new(id, 0), Point::new(id, 1))?;
            source.push(LayerItem {
                ordinal: id,
                content_envelope: if id == 17 {
                    ContentEnvelope::Unknown
                } else {
                    ContentEnvelope::Known(b)
                },
            });
        }
        let mut slot = LayerIndex::new(&source);
        let capacity = |e: GeomError| {
            assert_eq!(e.diagnostic().unwrap().code.as_str(), "limit:geometry-capacity");
        };
        for size in [17, 1, 3] {
            REFUSE.set(Some((size, 0)));
            capacity(slot.query(ctx, None).unwrap_err());
            assert_eq!(slot.resident_bytes(), 0);
        }
        REFUSE.set(Some((18, 0)));
        capacity(slot.query(ctx, None).unwrap_err());
        assert!(slot.resident_bytes() > 0);
        assert_eq!(slot.query(ctx, None)?.len(), 18);
        Ok(())
    }

    #[test]
    fn batch_and_both_sweep_axes_propagate_a_failed_reservation() -> GeomResult<()> {
        let ctx = &mut GeomContext::default();
        let boxes = (0..5)
            .map(|i| Box2::new(ctx, Point::new(i, 0), Point::new(i + 1, 1)))
            .collect::<GeomResult<Vec<_>>>()?;
        let check = |err: GeomError| {
            let d = err.into_diagnostic().unwrap();
            assert_eq!((d.kind, d.code.as_str()), (Kind::ResourceAbort, "limit:geometry-capacity"));
        };
        REFUSE.set(Some((boxes.len(), 0)));
        check(Region::union_all(ctx, &boxes).unwrap_err());
        let region = Region::union_all(ctx, &boxes)?;
        for axis in 0..2 {
            REFUSE.set(Some((2 * boxes.len(), axis)));
            check(region.contours(ctx).unwrap_err());
        }
        let canonical = region.contours(ctx)?;
        let c = canonical.components().next().unwrap();
        assert_eq!(c.outer, [(0, 0), (5, 0), (5, 1), (0, 1)].map(|(x, y)| Point::new(x, y)));
        Ok(())
    }
}
