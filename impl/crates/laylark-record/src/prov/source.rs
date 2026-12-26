mod decode;

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use crate::{
    RecordError, Result,
    wire::{index, put_var, size, u32_size},
};

use super::{FileId, PositionId, StackId, StatementSetId};

/// A logical file with one-based line and code-point column, and an optional byte offset.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SourcePosition {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub byte: Option<u64>,
}

/// Sorted positions and content-interned generation-local stacks.
pub struct SourceTables {
    positions: Vec<SourcePosition>,
    stacks: Vec<Vec<PositionId>>,
    bytes: Vec<(FileId, u64, PositionId)>,
}

impl SourceTables {
    pub fn new(
        positions: impl IntoIterator<Item = SourcePosition>,
        stacks: impl IntoIterator<Item = Vec<SourcePosition>>,
    ) -> Result<Self> {
        let stacks: BTreeSet<_> = stacks.into_iter().chain([Vec::new()]).collect();
        let positions: BTreeSet<_> =
            positions.into_iter().chain(stacks.iter().flatten().copied()).collect();
        let positions: Vec<_> = positions.into_iter().collect();
        let mut bytes = Vec::new();
        for (i, position) in positions.iter().enumerate() {
            let id = u32_size(i)?;
            if position.line == 0 || position.column == 0 {
                return Err(RecordError::Format("source lines and columns must be one-based"));
            }
            if let Some(byte) = position.byte {
                bytes.push((position.file, byte, id));
            }
        }
        bytes.sort_unstable();
        let mut result = Self { positions, stacks: Vec::new(), bytes };
        for stack in stacks {
            u32_size(result.stacks.len())?;
            let ids = stack
                .iter()
                .map(|position| {
                    result
                        .position_id(*position)
                        .ok_or(RecordError::Format("unknown stack position"))
                })
                .collect::<Result<_>>()?;
            result.stacks.push(ids);
        }
        Ok(result)
    }

    pub fn position_id(&self, position: SourcePosition) -> Option<PositionId> {
        self.positions.binary_search(&position).ok().and_then(|index| u32_size(index).ok())
    }

    pub fn position(&self, id: PositionId) -> Option<SourcePosition> {
        self.positions.get(index(u64::from(id)).ok()?).copied()
    }

    pub fn stack_id(&self, positions: &[PositionId]) -> Option<StackId> {
        self.stacks
            .binary_search_by(|stack| stack.as_slice().cmp(positions))
            .ok()
            .and_then(|index| u32_size(index).ok())
    }

    pub fn stack(&self, id: StackId) -> Option<&[PositionId]> {
        self.stacks.get(index(u64::from(id)).ok()?).map(Vec::as_slice)
    }

    pub fn in_lines(&self, file: FileId, lines: Range<u32>) -> impl Iterator<Item = PositionId> {
        let first = self.positions.partition_point(|p| (p.file, p.line) < (file, lines.start));
        let end = self.positions.partition_point(|p| (p.file, p.line) < (file, lines.end));
        (first..end).filter_map(|i| u32_size(i).ok())
    }

    pub fn in_bytes(
        &self,
        file: FileId,
        bytes: Range<u64>,
    ) -> impl Iterator<Item = PositionId> + '_ {
        let first = self.bytes.partition_point(|p| (p.0, p.1) < (file, bytes.start));
        let end = self.bytes.partition_point(|p| (p.0, p.1) < (file, bytes.end));
        self.bytes[first..end.max(first)].iter().map(|p| p.2)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        put_var(size(self.positions.len())?, &mut out);
        for p in &self.positions {
            for value in [p.file, p.line, p.column] {
                put_var(u64::from(value), &mut out);
            }
        }
        put_var(size(self.bytes.len())?, &mut out);
        for &(_, byte, id) in &self.bytes {
            put_var(u64::from(id), &mut out);
            put_var(byte, &mut out);
        }
        put_var(size(self.stacks.len())?, &mut out);
        for stack in &self.stacks {
            put_var(size(stack.len())?, &mut out);
            for &id in stack {
                put_var(u64::from(id), &mut out);
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct StatementRange {
    pub file: FileId,
    pub first: u32,
    pub last: u32,
}

/// Resident statement sets, canonicalized and deduplicated by content.
#[derive(Default)]
pub struct ResidentProvenance {
    sets: Vec<Vec<StatementRange>>,
    indices: BTreeMap<Vec<StatementRange>, StatementSetId>,
}

impl ResidentProvenance {
    pub fn intern(
        &mut self,
        statements: impl IntoIterator<Item = (FileId, u32)>,
    ) -> Result<StatementSetId> {
        let statements: BTreeSet<_> = statements.into_iter().collect();
        let mut spans: Vec<StatementRange> = Vec::new();
        for (file, number) in statements {
            if let Some(last) = spans.last_mut()
                && last.file == file
                && last.last.checked_add(1) == Some(number)
            {
                last.last = number;
            } else {
                spans.push(StatementRange { file, first: number, last: number });
            }
        }
        if let Some(&id) = self.indices.get(&spans) {
            return Ok(id);
        }
        let id = u32_size(self.sets.len())?;
        self.indices.insert(spans.clone(), id);
        self.sets.push(spans);
        Ok(id)
    }

    pub fn ranges(&self, id: StatementSetId) -> Option<&[StatementRange]> {
        self.sets.get(index(u64::from(id)).ok()?).map(Vec::as_slice)
    }

    pub fn executed(&self, id: StatementSetId, file: FileId, number: u32) -> bool {
        self.ranges(id).is_some_and(|spans| {
            let i = spans.partition_point(|span| (span.file, span.last) < (file, number));
            spans.get(i).is_some_and(|span| span.file == file && number >= span.first)
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        put_var(size(self.sets.len())?, &mut out);
        for spans in &self.sets {
            let files: Vec<_> = spans.chunk_by(|a, b| a.file == b.file).collect();
            put_var(size(files.len())?, &mut out);
            for file in files {
                put_var(u64::from(file[0].file), &mut out);
                put_var(size(file.len())?, &mut out);
                let mut prev = 0;
                for span in file {
                    put_var(u64::from(span.first - prev), &mut out);
                    put_var(u64::from(span.last - span.first) + 1, &mut out);
                    prev = span.last;
                }
            }
        }
        Ok(out)
    }
}
