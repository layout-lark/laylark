use std::ops::Range;

use crate::graph::NodeId;
use crate::{
    Hash, RecordError, Result,
    wire::{Reader, copy_bytes, put_var, size, vector},
};

/// Both fingerprints must agree before a rerun can answer a complete-tier query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RerunIdentity {
    pub segment: Hash,
    pub default_provenance: Hash,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoopIteration {
    pub iteration: u64,
    /// Canonical frozen evaluator values, including variable names.
    pub bindings: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompleteEntry {
    pub place_seq: u64,
    pub loops: Vec<LoopIteration>,
    pub arguments: Vec<u8>,
    pub expression_trace: Option<Vec<u8>>,
}

/// An evictable answer supplied by the evaluator after rerunning the requested interval.
pub struct CompleteProvenance {
    node: NodeId,
    elements: Range<u64>,
    identity: RerunIdentity,
    entries: Vec<CompleteEntry>,
}

impl CompleteProvenance {
    /// Reopen a cached answer only for the requested node, interval and input addresses.
    pub fn decode(
        bytes: &[u8],
        node: NodeId,
        elements: Range<u64>,
        expected: RerunIdentity,
    ) -> Result<Self> {
        let mut input = Reader::new(bytes);
        if input.id()? != node || input.var()? != elements.start || input.var()? != elements.end {
            return Err(RecordError::RerunMismatch);
        }
        let count = input.count(4)?;
        let observed = RerunIdentity {
            segment: Hash(input.array()?),
            default_provenance: Hash(input.array()?),
        };
        if observed != expected {
            return Err(RecordError::RerunMismatch);
        }
        let mut entries = vector::<CompleteEntry>(count)?;
        for _ in 0..count {
            let place_seq = input.var()?;
            if entries.last().is_some_and(|entry| entry.place_seq >= place_seq) {
                return Err(RecordError::Format("unordered complete provenance"));
            }
            let loop_count = input.count(2)?;
            let mut loops = vector(loop_count)?;
            for _ in 0..loop_count {
                loops.push(LoopIteration {
                    iteration: input.var()?,
                    bindings: copy_bytes(input.bytes()?)?,
                });
            }
            let arguments = copy_bytes(input.bytes()?)?;
            let expression_trace = input.flag()?.then(|| copy_bytes(input.bytes()?)).transpose()?;
            entries.push(CompleteEntry { place_seq, loops, arguments, expression_trace });
        }
        input.finish()?;
        Self::from_rerun(node, elements, expected, observed, entries)
    }

    pub fn from_rerun(
        node: NodeId,
        elements: Range<u64>,
        expected: RerunIdentity,
        observed: RerunIdentity,
        mut entries: Vec<CompleteEntry>,
    ) -> Result<Self> {
        if expected != observed {
            return Err(RecordError::RerunMismatch);
        }
        entries.sort_unstable_by_key(|entry| entry.place_seq);
        if elements.is_empty()
            || entries.windows(2).any(|pair| pair[0].place_seq == pair[1].place_seq)
        {
            return Err(RecordError::Format(
                "invalid complete provenance interval or duplicate placement",
            ));
        }
        Ok(Self { node, elements, identity: expected, entries })
    }

    pub fn entry(&self, place_seq: u64) -> Option<&CompleteEntry> {
        self.entries
            .binary_search_by_key(&place_seq, |entry| entry.place_seq)
            .ok()
            .map(|i| &self.entries[i])
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for value in [
            u64::from(self.node),
            self.elements.start,
            self.elements.end,
            size(self.entries.len())?,
        ] {
            put_var(value, &mut out);
        }
        out.extend(self.identity.segment.0);
        out.extend(self.identity.default_provenance.0);
        for entry in &self.entries {
            put_var(entry.place_seq, &mut out);
            put_var(size(entry.loops.len())?, &mut out);
            for iteration in &entry.loops {
                put_var(iteration.iteration, &mut out);
                bytes(&iteration.bindings, &mut out)?;
            }
            bytes(&entry.arguments, &mut out)?;
            out.push(u8::from(entry.expression_trace.is_some()));
            if let Some(trace) = &entry.expression_trace {
                bytes(trace, &mut out)?;
            }
        }
        Ok(out)
    }
}

fn bytes(bytes: &[u8], out: &mut Vec<u8>) -> Result<()> {
    put_var(size(bytes.len())?, out);
    out.extend_from_slice(bytes);
    Ok(())
}
