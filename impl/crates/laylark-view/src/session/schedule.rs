//! Bounded, synchronous scheduling. Hosts choose the candidate sampling steps.
use super::{BASE_PLANES, Batch, Begin, End, Key, Scope, Session, Target, Transaction};
use crate::{Error, Result};
use laylark_record::cache::Admission;

/// Implemented outside W16. A successful return promises complete coverage, including omissions.
pub trait CoverageProvider {
    fn cover(&mut self, output: &mut Transaction<'_>) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Vector,
    CacheBypass,
    Memory,
    Credit,
    Precision,
    Missing,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Report {
    pub key: Key,
    pub scope: Scope,
    pub reason: Reason,
    /// False means defer and keep the previous region. No new frames are published.
    pub complete: bool,
}

pub struct Delivery<'a> {
    pub report: Report,
    pub batch: Option<Batch<'a>>,
}

fn fallback(error: Error) -> Result<Reason> {
    match error {
        Error::Reduce | Error::Capacity => Ok(Reason::Memory),
        Error::Backpressure => Ok(Reason::Credit),
        Error::Unsupported { .. } => Ok(Reason::Precision),
        Error::MissingBlob(_) => Ok(Reason::Missing),
        other => Err(other),
    }
}

impl<'a> Session<'a> {
    /// Attempts stay private until one is complete. No partial vector batch escapes on retry.
    pub fn render(
        &mut self,
        key: Key,
        scope: Scope,
        admission: Admission,
        steps: &[u32],
        mut vectors: impl FnMut(&mut Transaction<'_>) -> Result<()>,
        coverage: Option<&mut dyn CoverageProvider>,
    ) -> Result<Delivery<'a>> {
        if key.stamp != self.stamp || key.request <= self.last_request || key.tx_id <= self.last_tx
        {
            return Err(Error::Stale);
        }
        if self.active.is_some() {
            return Err(Error::Backpressure);
        }
        if scope.target != Target::Vectors
            || (scope.group != 0 && !self.negotiated.filter_groups)
            || scope.step != 1
            || !super::positive(scope.covered_box)
            || steps.first() == Some(&0)
            || steps.windows(2).any(|s| s[0] >= s[1])
        {
            return Err(Error::Protocol("invalid regional plan"));
        }
        if self.budget.pressure()? == laylark_record::cache::Pressure::SerialLimit {
            return Err(Error::SerialLimit);
        }
        self.last_request = key.request;
        self.last_tx = key.tx_id;
        let attempt = |scope, generate: &mut dyn FnMut(&mut Transaction<'_>) -> Result<()>| {
            let mut tx = Transaction::new(
                self.budget,
                self.negotiated,
                self.viewport,
                Begin { key, scope, expected: None },
            )?;
            generate(&mut tx)?;
            let count = tx.count();
            tx.finish(End { count, complete: true })
        };
        let mut reason = if admission == Admission::Bitmap {
            Reason::CacheBypass
        } else if self.negotiated.vectors != super::VECTOR_KINDS {
            Reason::Unsupported
        } else {
            match attempt(scope, &mut vectors) {
                Ok(batch) => {
                    return Ok(Delivery {
                        report: Report { key, scope, reason: Reason::Vector, complete: true },
                        batch: Some(batch),
                    });
                }
                Err(error) => fallback(error)?,
            }
        };
        let mut last = scope;
        if let Some(provider) = coverage
            && self.negotiated.planes & BASE_PLANES == BASE_PLANES
        {
            for &step in steps {
                last = Scope { target: Target::Tiles { plane_mask: BASE_PLANES }, step, ..scope };
                match attempt(last, &mut |out| provider.cover(out)) {
                    Ok(batch) => {
                        return Ok(Delivery {
                            report: Report { key, scope: last, reason, complete: true },
                            batch: Some(batch),
                        });
                    }
                    Err(error) => reason = fallback(error)?,
                }
            }
        }
        Ok(Delivery { report: Report { key, scope: last, reason, complete: false }, batch: None })
    }
}
