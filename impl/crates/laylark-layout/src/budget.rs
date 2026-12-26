use crate::{LayoutError, Result};
use laylark_diag::{Diagnostic, OtherCode};

/// Incremental logical work offered synchronously to the job coordinator.
/// Accepted charges survive rollback. Geometry and stored bytes have separate owners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Charge {
    Cell,
    Placement,
    Copy,
    RawBytes(u64),
    Declaration,
    Element { points: u64 },
    Seal { events: u64 },
}

#[derive(Default)]
pub(crate) struct Budget(Option<Box<dyn FnMut(Charge) -> bool + Send>>);

impl Budget {
    pub(crate) fn new(hook: impl FnMut(Charge) -> bool + Send + 'static) -> Result<Self> {
        let mut b = Self(Some(Box::new(hook)));
        b.accept(Charge::Cell)?;
        Ok(b)
    }
    pub(crate) fn accept(&mut self, charge: Charge) -> Result<()> {
        if self.0.as_mut().is_some_and(|accept| !accept(charge)) {
            return Err(Diagnostic::resource_abort(
                OtherCode::new("limit:layout-budget").expect("static code"),
                format!("shared layout budget rejected {charge:?}"),
            )
            .into());
        }
        Ok(())
    }
}

pub(crate) fn reserve<T>(values: &mut Vec<T>, additional: usize) -> Result<()> {
    values.try_reserve(additional).map_err(|_| capacity())
}
pub(crate) fn capacity() -> LayoutError {
    Diagnostic::resource_abort(
        OtherCode::new("limit:layout-capacity").expect("static code"),
        "layout allocation exceeds available capacity",
    )
    .into()
}

#[cfg(test)]
mod tests {
    // Spec 3.6.2. Force a capacity overflow without touching the allocator.
    #[test]
    fn capacity_is_a_resource_abort() {
        let e = super::reserve(&mut Vec::<u64>::new(), usize::MAX).unwrap_err();
        assert_eq!(e.diagnostic().unwrap().code.as_str(), "limit:layout-capacity");
    }
}
