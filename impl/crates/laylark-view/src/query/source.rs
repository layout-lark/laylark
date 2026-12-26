//! Resolve occurrence-sensitive provenance only against the bound v3 skeleton.
mod reverse;
mod route;
pub use reverse::*;
pub use route::*;

use super::*;
use laylark_record::{
    graph::{ENTRY, PlacementElements, PlacementOrigin},
    prov::{
        CompleteEntry, CompleteProvenance, ElementOrigins, FileId, NegativeCut, OriginKind,
        PositionId, RerunIdentity, ResidentProvenance, SourcePosition, SourceTables,
    },
    sidecar::{EventKey, ExportId, IdentityMap, RouteTable},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub node: NodeId,
    pub cold: Option<u64>,
}

/// Verified W25 tables and optional W15 annotation indexes. File IDs are
/// record-local. Statement numbers need a producer-supplied position index.
pub struct Sources<'a> {
    pub skeleton: Hash,
    pub tables: &'a SourceTables,
    pub files: &'a [&'a str],
    pub resident: &'a ResidentProvenance,
    pub statements: &'a [Statement],
    pub identities: Option<&'a IdentityMap>,
    pub routes: Option<&'a RouteTable>,
}

impl<'a> Sources<'a> {
    /// Join a trace position to this revision's logical source table.
    pub fn source_at(&self, loc: SourcePosition) -> Option<crate::session::SourceFile<'a>> {
        crate::session::SourceFile::from_record_path(
            self.files.get(usize::try_from(loc.file).ok()?)?,
        )
    }
}

pub struct Trace<'a> {
    pub owner: Occurrence,
    pub export: ExportId,
    pub ordinal: u64,
    pub origin: ElementOrigins<'a>,
    pub loc: Option<SourcePosition>,
    pub render_loc: Option<SourcePosition>,
    pub external_path: Option<&'a str>,
    pub pin_name: Option<&'a str>,
    pub stack: &'a [PositionId],
    pub flatten_copy: Option<u64>,
    pub slot: Option<u32>,
    defaults: &'a DefaultProvenance,
}
impl Trace<'_> {
    pub fn cuts(&self) -> impl Iterator<Item = &NegativeCut> {
        self.defaults.negative_for(self.ordinal)
    }
}

impl<'a> Query<'a> {
    /// Physical default lookup is also available without a logical identity map.
    pub fn default_origin(
        &self,
        node: NodeId,
        ordinal: u64,
    ) -> Result<(ElementOrigins<'a>, impl Iterator<Item = &'a NegativeCut> + use<'a>)> {
        let view = self.node(node)?;
        if view.semantics.is_none() {
            return Err(Error::Unavailable("pre-v3 source metadata"));
        }
        let (defaults, _) =
            self.record.store.origins(node).ok_or(Error::Need(Need::Default(node)))?;
        let origin = defaults.origins(ordinal).ok_or(Error::Unavailable("no physical source"))?;
        if matches!(origin.kind, OriginKind::Unknown) {
            return Err(Error::Unavailable("unknown physical source"));
        }
        Ok((origin, defaults.negative_for(ordinal)))
    }
    fn check_sources(&self, s: &Sources<'_>) -> Result<()> {
        if self.record.skeleton != s.skeleton
            || s.identities.is_some_and(|m| m.skeleton != s.skeleton)
            || s.routes.is_some_and(|r| r.skeleton != s.skeleton)
        {
            return Err(Error::Stale);
        }
        if self.node(ENTRY)?.semantics.is_none() {
            return Err(Error::Unavailable("pre-v3 occurrence metadata"));
        }
        Ok(())
    }

    pub fn identity(&self, s: &Sources<'_>, owner: Occurrence) -> Result<ExportId> {
        self.check_sources(s)?;
        let map = s.identities.ok_or(Error::Need(Need::Identities))?;
        if owner.node == ENTRY
            || match owner.cold {
                Some(cold) => self.record.graph.cold_owner(cold) != Some(owner.node),
                None => self.node(owner.node)?.external.is_none(),
            }
        {
            return Err(Error::Protocol("wrong occurrence owner"));
        }
        let mut matches =
            map.rows.iter().filter(|(_, v)| v.node == owner.node && v.cold == owner.cold);
        let (&id, _) = matches.next().ok_or(Error::Unavailable("no export identity"))?;
        if matches.next().is_some() {
            return Err(Error::Protocol("ambiguous identity"));
        }
        Ok(id)
    }

    pub fn trace(
        &self,
        s: &Sources<'a>,
        mut owner: Occurrence,
        mut ordinal: u64,
        mut emit: impl FnMut(Trace<'a>) -> Result<()>,
    ) -> Result<()> {
        for _ in 0..self.record.graph.node_count() {
            let export = self.identity(s, owner)?;
            let (defaults, _) = self
                .record
                .store
                .origins(owner.node)
                .ok_or(Error::Need(Need::Default(owner.node)))?;
            let origin = defaults.origins(ordinal).ok_or(Error::Unavailable("missing origin"))?;
            let pos =
                |id| s.tables.position(id).ok_or(Error::Unavailable("missing source position"));
            let mut loc = origin.origin.position.map(pos).transpose()?;
            let mut render_loc = None;
            let mut external_path = None;
            let mut pin_name = None;
            let mut next = None;
            let mut flatten_copy = None;
            let mut slot = None;
            let stack =
                s.tables.stack(origin.origin.stack).ok_or(Error::Unavailable("missing stack"))?;
            match origin.kind {
                OriginKind::Unknown => return Err(Error::Unavailable("unknown origin")),
                OriginKind::Place => {}
                OriginKind::RenderPin { placement } => {
                    render_loc = loc;
                    loc = placement.map(pos).transpose()?;
                    pin_name = self.record.store.pin_name(owner, ordinal);
                }
                OriginKind::External { file, .. } => {
                    external_path = s.files.get(index(*file)?).copied()
                }
                OriginKind::Flatten { child, .. } => {
                    let resolved = self.copy_route(s, owner, ordinal, origin.origin.place_seq)?;
                    let (node, cold) =
                        resolved.producer.ok_or(Error::Unavailable("missing donor"))?;
                    if node != *child {
                        return Err(Error::Protocol("wrong flatten donor"));
                    }
                    flatten_copy = resolved.flatten_copy;
                    slot = resolved.slot;
                    next = Some((
                        Occurrence { node, cold },
                        resolved.donor_element.ok_or(Error::Unavailable("missing donor ordinal"))?,
                    ));
                }
            }
            emit(Trace {
                owner,
                export,
                ordinal,
                origin,
                loc,
                render_loc,
                pin_name,
                external_path,
                stack,
                flatten_copy,
                slot,
                defaults,
            })?;
            let Some(pair) = next else { return Ok(()) };
            (owner, ordinal) = pair;
        }
        Err(Error::Protocol("cycle in provenance"))
    }

    /// The store keys reruns by occurrence as well as interval. W25 checks both addresses.
    pub fn complete<T>(
        &self,
        s: &Sources<'_>,
        owner: Occurrence,
        ordinal: u64,
        read: impl FnOnce(&CompleteEntry) -> Result<T>,
    ) -> Result<T> {
        self.identity(s, owner)?;
        let (defaults, default_provenance) =
            self.record.store.origins(owner.node).ok_or(Error::Need(Need::Default(owner.node)))?;
        let seq = defaults
            .origins(ordinal)
            .and_then(|o| o.origin.place_seq)
            .ok_or(Error::Unavailable("no placement"))?;
        let segment =
            self.node(owner.node)?.segment.ok_or(Error::Unavailable("no rerun address"))?;
        let bytes = self
            .record
            .store
            .complete(owner, ordinal)
            .ok_or(Error::Need(Need::Complete(owner, ordinal)))?
            .read(self.budget)?;
        let _lease = self
            .budget
            .reserve(Class::Decoded, size(bytes.len())?.checked_mul(96).ok_or(Error::Reduce)?)?;
        let answer = CompleteProvenance::decode(
            bytes,
            owner.node,
            ordinal..ordinal.checked_add(1).ok_or(Error::Capacity)?,
            RerunIdentity { segment, default_provenance },
        )?;
        read(answer.entry(seq).ok_or(Error::Unavailable("missing rerun entry"))?)
    }
}
