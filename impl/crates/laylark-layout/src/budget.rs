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
    Element {
        points: u64,
    },
    Seal {
        events: u64,
    },
    /// Bytes transferred permanently into the sealed `FrozenCell` metadata (released
    /// only if the builder aborts before freezing).
    Retained(u64),
    /// Reclassify `n` already-charged transient bytes (e.g. a non-compressed full event
    /// moving from pending into `FrozenCell.events`) as retained without changing live total.
    RetainTransient(u64),
    /// Release previously charged transient RAM bytes (spilled pending blocks,
    /// flushed element page buffers, dropped temporary staging buffers).
    Release(u64),
    /// Release all remaining transient RAM bytes upon successful `freeze`, keeping
    /// retained `FrozenCell` bytes charged.
    ReleaseTransient,
    /// Release all RAM bytes (both transient and retained) if the builder is aborted/dropped
    /// without producing a `FrozenCell`.
    ReleaseAll,
}

#[derive(Default)]
pub(crate) struct Budget {
    hook: Option<Box<dyn FnMut(Charge) -> bool + Send>>,
    frozen: bool,
}

impl Budget {
    pub(crate) fn new(hook: impl FnMut(Charge) -> bool + Send + 'static) -> Result<Self> {
        let mut b = Self { hook: Some(Box::new(hook)), frozen: false };
        b.accept(Charge::Cell)?;
        Ok(b)
    }
    pub(crate) fn accept(&mut self, charge: Charge) -> Result<()> {
        if self.hook.as_mut().is_some_and(|accept| !accept(charge)) {
            return Err(Diagnostic::resource_abort(
                OtherCode::new("limit:layout-budget").expect("static code"),
                format!("shared layout budget rejected {charge:?}"),
            )
            .into());
        }
        Ok(())
    }
    pub(crate) fn release(&mut self, bytes: u64) {
        if bytes > 0
            && let Some(hook) = self.hook.as_mut()
        {
            let _ = hook(Charge::Release(bytes));
        }
    }
    pub(crate) fn retain_transient(&mut self, bytes: u64) {
        if bytes > 0
            && let Some(hook) = self.hook.as_mut()
        {
            let _ = hook(Charge::RetainTransient(bytes));
        }
    }
    pub(crate) fn finish_freeze(&mut self) {
        if !self.frozen {
            self.frozen = true;
            if let Some(hook) = self.hook.as_mut() {
                let _ = hook(Charge::ReleaseTransient);
            }
        }
    }
    pub(crate) fn release_all(&mut self) {
        if let Some(hook) = self.hook.as_mut() {
            let _ = hook(Charge::ReleaseAll);
        }
    }
}

impl Drop for Budget {
    fn drop(&mut self) {
        if !self.frozen {
            self.release_all();
        }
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
