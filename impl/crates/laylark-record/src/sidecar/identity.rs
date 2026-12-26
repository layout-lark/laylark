//! Optional, evaluation-scoped join between logical exports and stored nodes.
//! The producer supplies DFS order and trial classification after resolving all references.
use std::collections::{BTreeMap, BTreeSet};

use super::{BlockKind, StoredGraph};
use crate::{
    Hash, RecordError, Result,
    graph::{ENTRY, Graph, NodeId},
    wire::{Reader, put_var, size},
};

const INVALID: RecordError = RecordError::Format("inconsistent record identity map");

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ExportId {
    Generation(u64),
    Trial(u64),
    Aborted(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogicalValue {
    pub node: NodeId,
    /// None for a direct import. Each import has its own logical node.
    pub cold: Option<u64>,
    /// Only when a matching historical scene is available.
    pub legacy_seal: Option<u64>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct IdentityMap {
    pub skeleton: Hash,
    pub rows: BTreeMap<ExportId, LogicalValue>,
}

impl IdentityMap {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = 1u32.to_le_bytes().to_vec();
        out.extend(self.skeleton.0);
        put_var(size(self.rows.len())?, &mut out);
        for (&id, row) in &self.rows {
            let (tag, number) = match id {
                ExportId::Generation(n) => (0, n),
                ExportId::Trial(n) => (1, n),
                ExportId::Aborted(n) => (2, n),
            };
            out.push(tag);
            put_var(number, &mut out);
            put_var(u64::from(row.node), &mut out);
            for field in [row.cold, row.legacy_seal] {
                if field == Some(0) {
                    return Err(INVALID);
                }
                put_var(field.unwrap_or(0), &mut out);
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader::new(bytes);
        if input.u32()? != 1 {
            return Err(INVALID);
        }
        let skeleton = Hash(input.array()?);
        let mut rows = BTreeMap::new();
        for _ in 0..input.count(5)? {
            let id = match input.byte()? {
                0 => ExportId::Generation(input.var()?),
                1 => ExportId::Trial(input.var()?),
                2 => ExportId::Aborted(input.var()?),
                _ => return Err(INVALID),
            };
            if rows.last_key_value().is_some_and(|(last, _)| *last >= id) {
                return Err(INVALID);
            }
            let node = input.id()?;
            let cold = input.var()?;
            let seal = input.var()?;
            rows.insert(
                id,
                LogicalValue {
                    node,
                    cold: (cold != 0).then_some(cold),
                    legacy_seal: (seal != 0).then_some(seal),
                },
            );
        }
        input.finish()?;
        Ok(Self { skeleton, rows })
    }

    /// Structural checks only. The evidence consumer must also verify the reference closure.
    pub fn validate(&self, graph: &Graph) -> Result<()> {
        let mut next_gen = 0u64;
        let mut seen = BTreeSet::new();
        let mut seals = BTreeSet::new();
        let mut reachable = BTreeSet::new();
        let mut calls = 0u64;
        for (&id, &row) in &self.rows {
            let node = graph.node(row.node).ok_or(INVALID)?;
            if row.node == ENTRY || !seen.insert((row.node, row.cold)) {
                return Err(INVALID);
            }
            if let Some(cold) = row.cold {
                if graph.cold_owner(cold) != Some(row.node) {
                    return Err(INVALID);
                }
                calls += 1;
            } else if node.external.is_none() || !matches!(id, ExportId::Generation(_)) {
                return Err(INVALID);
            }
            let effective_seal = match id {
                ExportId::Trial(n) => Some(n),
                _ => row.legacy_seal,
            };
            if let Some(seal) = effective_seal
                && (seal == 0 || row.cold.is_none() || !seals.insert(seal))
            {
                return Err(INVALID);
            }
            match id {
                ExportId::Generation(n) if n == next_gen => {
                    next_gen += 1;
                    reachable.insert((row.node, row.cold));
                }
                ExportId::Trial(n) if n != 0 && row.legacy_seal.is_none_or(|seal| seal == n) => {}
                ExportId::Aborted(_) if row.legacy_seal.is_none() => {}
                _ => return Err(INVALID),
            }
        }
        if calls != graph.node(ENTRY).ok_or(INVALID)?.logical_generations - 1 {
            return Err(INVALID);
        }
        for (i, &root) in graph.roots().iter().enumerate() {
            if !reachable.contains(&(root, graph.root_generation(i))) {
                return Err(INVALID);
            }
        }
        Ok(())
    }
}

impl StoredGraph<'_, '_> {
    pub fn identities(&self, limit: u64) -> Result<Option<IdentityMap>> {
        let Some(i) = self.source.blocks().iter().position(|b| b.is(BlockKind::IdentityMap)) else {
            return Ok(None);
        };
        let map = IdentityMap::decode(&self.source.block_bytes(i, limit)?)?;
        if map.skeleton != self.skeleton {
            return Err(INVALID);
        }
        map.validate(self.graph())?;
        Ok(Some(map))
    }
}
