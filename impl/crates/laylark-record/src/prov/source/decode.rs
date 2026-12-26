use super::*;
use crate::wire::{Reader, vector};

const INVALID: RecordError = RecordError::Format("invalid source table");

impl SourceTables {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader::new(bytes);
        let count = input.count(3)?;
        let mut positions = vector(count)?;
        for _ in 0..count {
            let p = SourcePosition {
                file: input.id()?,
                line: input.id()?,
                column: input.id()?,
                byte: None,
            };
            if p.line == 0 || p.column == 0 {
                return Err(INVALID);
            }
            positions.push(p);
        }
        let count = input.count(2)?;
        let mut offsets = vector(count)?;
        for _ in 0..count {
            let id = input.id()?;
            let byte = input.var()?;
            let p = positions.get_mut(index(u64::from(id))?).ok_or(INVALID)?;
            if p.byte.replace(byte).is_some() {
                return Err(INVALID);
            }
            offsets.push((p.file, byte, id));
        }
        if !positions.is_sorted_by(|a, b| a < b) || !offsets.is_sorted() {
            return Err(INVALID);
        }
        let count = input.count(1)?;
        let mut stacks = vector(count)?;
        for _ in 0..count {
            let len = input.count(1)?;
            let mut stack = vector(len)?;
            for _ in 0..len {
                let id = input.id()?;
                if index(u64::from(id))? >= positions.len() {
                    return Err(INVALID);
                }
                stack.push(id);
            }
            stacks.push(stack);
        }
        input.finish()?;
        if stacks.first().is_none_or(|s| !s.is_empty()) || !stacks.is_sorted_by(|a, b| a < b) {
            return Err(INVALID);
        }
        Ok(Self { positions, stacks, bytes: offsets })
    }
}

impl ResidentProvenance {
    /// Preserve the compact intervals, including the full 0..=u32::MAX range.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader::new(bytes);
        let sets = input.count(1)?;
        let mut result = Self { sets: vector(sets)?, ..Self::default() };
        for _ in 0..sets {
            let mut spans = Vec::<StatementRange>::new();
            for _ in 0..input.count(4)? {
                let file = input.id()?;
                let count = input.count(2)?;
                if count == 0 || spans.last().is_some_and(|s| s.file >= file) {
                    return Err(INVALID);
                }
                let mut prev = 0u32;
                spans.try_reserve(count).map_err(|_| RecordError::Capacity)?;
                for i in 0..count {
                    let delta = input.id()?;
                    if i > 0 && delta <= 1 {
                        return Err(INVALID);
                    }
                    let first = prev.checked_add(delta).ok_or(INVALID)?;
                    let width = input.var()?.checked_sub(1).ok_or(INVALID)?;
                    let last = first
                        .checked_add(u32::try_from(width).map_err(|_| INVALID)?)
                        .ok_or(INVALID)?;
                    spans.push(StatementRange { file, first, last });
                    prev = last;
                }
            }
            let id = u32_size(result.sets.len())?;
            let mut key = vector(spans.len())?;
            key.extend_from_slice(&spans);
            if result.indices.insert(key, id).is_some() {
                return Err(INVALID);
            }
            result.sets.push(spans);
        }
        input.finish()?;
        Ok(result)
    }
}
