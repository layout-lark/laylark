//! Cooperative W16/W26 producer. Only completed batches cross the transport boundary.
use super::*;
use laylark_record::{
    Bounds, Hash,
    cache::{Admission, Pressure},
    display::VerifiedInputs,
    sidecar::Json,
};
use laylark_view::{
    query::{Need, Store},
    session::*,
};

mod cache;
mod input;
mod output;
mod run;
mod vectors;

pub use input::{LocalPage, Page, Part, SizeFilter, paint_filtered, paint_part, paint_sizes};
pub use laylark_view::traverse::Orientation;
pub use output::{Message, Publication};
pub use run::Run;

#[derive(Clone, Copy)]
pub struct Plan<'s> {
    /// Complete, filtered W16 occurrence list in stable traversal order.
    pub parts: &'s [Part<'s>],
    /// Trusted snapshot digest including display policy, filters and placement context.
    pub content: Hash,
    pub tile_samples: [u16; 2],
    /// Candidate absolute sampling steps, in increasing order.
    pub steps: &'s [u32],
    pub admission: Admission,
    pub work: u64,
    /// Per W16 decode. Debited in full before entering the decoder.
    pub limits: laylark_view::vector::Limits,
    /// Optional verified mapping of a previously cached view into this view.
    pub preview: Option<Zoom>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub evictions: u64,
    pub hits: u64,
    pub retries: u64,
    pub tiles: u64,
}

#[expect(
    clippy::large_enum_variant,
    reason = "keep publication allocation-free even at the budget limit"
)]
pub enum Progress<'a> {
    Pending,
    Missing(Need),
    Retry(Report),
    Ready(Publication<'a>),
}

#[expect(
    clippy::large_enum_variant,
    reason = "keep publication allocation-free even at the budget limit"
)]
pub enum Event<'a> {
    View(Stamp),
    Budget(Pressure),
    Cancelled(Cancelled),
    Received(Batch<'a>),
    Accepted,
}

pub struct Engine<'a> {
    session: Session<'a>,
    budget: &'a Budget<'a>,
    cache: cache::Cache<'a>,
}

impl<'a> Engine<'a> {
    pub fn open(
        budget: &'a Budget<'a>,
        view: Viewport,
        local: Offer,
        peer: Offer,
        verified: VerifiedInputs,
    ) -> Result<Self> {
        Ok(Self {
            session: Session::open(budget, view, local, peer, verified)?,
            budget,
            cache: cache::Cache::default(),
        })
    }

    pub fn open_json(
        budget: &'a Budget<'a>,
        view: &Json,
        local: Offer,
        peer: &Json,
        verified: VerifiedInputs,
    ) -> Result<Self> {
        let control::Command::Open(peer) = control::decode(peer)? else { return Err(BAD) };
        Self::open(budget, control::viewport(view)?, local, peer, verified)
    }

    pub fn session(&self) -> &Session<'a> {
        &self.session
    }

    /// Run one synchronous query under the same request counter as display
    /// transfers. Retire the ticket even when the producer discards its output.
    pub fn with_query<T>(
        &mut self,
        ticket: laylark_view::query::Ticket,
        run: impl FnOnce(&Session<'a>) -> Result<T>,
    ) -> Result<T> {
        self.session.with_query(ticket, run)
    }

    /// Release only completed, regenerable tile storage. Published batches
    /// own separate leases and a producer run holds an exclusive engine borrow.
    pub fn release_tiles(&mut self) {
        self.cache = cache::Cache::default();
    }

    pub fn invalidate<'s>(
        &mut self,
        changes: &'s [Change],
        verified: VerifiedInputs,
    ) -> Result<Invalidation<'s>> {
        let event = self.session.invalidate(changes, verified)?;
        self.cache = cache::Cache::default();
        Ok(event)
    }

    /// Receiver and session controls. Usage is supplied only by a trusted host.
    pub fn control(
        &mut self,
        json: &Json,
        binary: Option<laylark_view::budget::InputBytes<'_>>,
    ) -> Result<Event<'a>> {
        use control::Command;
        let cmd = control::decode(json)?;
        if !matches!(cmd, Command::Frame(..)) && binary.is_some() {
            return Err(BAD);
        }
        Ok(match cmd {
            Command::View(v) => Event::View(self.session.view(v)?),
            Command::Budget(usage, credit) => {
                Event::Budget(self.session.update_budget(usage, credit)?)
            }
            Command::Cancel(key) => Event::Cancelled(self.session.cancel(key)?),
            Command::Begin(..) => {
                self.session.begin_json(json)?;
                Event::Accepted
            }
            Command::Frame(key, sequence) => {
                self.session.transaction(key)?;
                let result = (|| {
                    let bytes = binary.ok_or(BAD)?.read(self.budget)?;
                    let block =
                        laylark_record::display::DisplayBlock::decode(bytes, size(bytes.len())?)?;
                    self.session.stage(key, sequence, block)
                })();
                if let Err(error) = result {
                    if !matches!(error, Error::Backpressure) {
                        self.session.cancel(key)?;
                    }
                    return Err(error);
                }
                Event::Accepted
            }
            Command::Commit(key, end) => Event::Received(self.session.finish(key, end)?),
            _ => return Err(BAD),
        })
    }

    pub fn start_json<'e, 's>(
        &'e mut self,
        request: &Json,
        plan: Plan<'s>,
    ) -> Result<Run<'e, 's, 'a>> {
        let control::Command::Begin(begin, []) = control::decode(request)? else { return Err(BAD) };
        self.start(begin, plan)
    }

    /// The supplied begin is a private intent. Only the final chosen begin goes on the wire.
    pub fn start<'e, 's>(&'e mut self, begin: Begin, plan: Plan<'s>) -> Result<Run<'e, 's, 'a>> {
        Run::start(self, begin, plan)
    }
}

const BAD: Error = Error::Protocol("invalid raster operation");
