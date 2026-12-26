//! Decode runs directly. A single run can describe billions of elements.
use super::*;
use crate::wire::{Reader, copy_bytes, vector};

const INVALID: RecordError = RecordError::Format("invalid provenance run");

impl DefaultProvenance {
    pub fn decode(bytes: &[u8], expected_elements: u64) -> Result<Self> {
        let mut input = Reader::new(bytes);
        let run_count = input.count(6)?;
        let mut runs = vector(run_count)?;
        let mut first = 0u64;
        for _ in 0..run_count {
            let run = read_run(&mut input, first)?;
            first = run.end();
            runs.push(run);
        }
        if first != expected_elements {
            return Err(INVALID);
        }
        let mut negatives = Vec::new();
        if input.len() != 0 {
            let count = input.count(5)?;
            if count == 0 {
                return Err(INVALID);
            }
            negatives = vector(count)?;
            for _ in 0..count {
                let start = input.var()?;
                let end = start.checked_add(input.var()?).ok_or(INVALID)?;
                let source = Origin {
                    position: input.optional_id()?,
                    stack: input.id()?,
                    place_seq: input.flag()?.then(|| input.var()).transpose()?,
                };
                if negatives.last().is_some_and(|last: &NegativeCut| {
                    (last.elements.start, last.elements.end, last.source) >= (start, end, source)
                }) {
                    return Err(INVALID);
                }
                negatives.push(NegativeCut { elements: start..end, source });
            }
        }
        input.finish()?;
        DefaultBuilder { runs, elements: first, assigned: first, ..DefaultBuilder::default() }
            .finish(negatives)
    }
}

fn read_run(input: &mut Reader<'_>, first_element: u64) -> Result<OriginRun> {
    let tag = input.byte()?;
    let first = (tag & 8 != 0).then(|| input.var()).transpose()?;
    let gaps = tag & 16 != 0;
    let rounds = input.var()?;
    if tag >= 32 || (gaps && first.is_none()) || rounds == 0 {
        return Err(INVALID);
    }
    let stride = if rounds > 1 && first.is_some() { input.var()? } else { 0 };
    let count = input.count(3)?;
    if count == 0 || (rounds > 1 && count > MAX_ROUND_ITEMS) {
        return Err(INVALID);
    }
    let mut run = OriginRun {
        first_element,
        rounds,
        place_seq_stride: stride,
        round_elements: 0,
        items: vector(count)?,
    };
    let mut has_gap = false;
    for i in 0..count {
        let position = input.optional_id()?;
        let stack = input.id()?;
        let elements = input.var()?;
        if elements == 0 || run.round_elements.checked_add(elements).is_none() {
            return Err(INVALID);
        }
        let delta = if gaps { input.var()? } else { size(i)? };
        if i == 0 && delta != 0 {
            return Err(INVALID);
        }
        has_gap |= delta != size(i)?;
        let place_seq = shifted(first, 1, delta).ok_or(INVALID)?;
        shifted(place_seq, rounds - 1, stride).ok_or(INVALID)?;
        let kind = match tag & 7 {
            0 => OriginKind::Place,
            1 => OriginKind::RenderPin { placement: input.optional_id()? },
            2 => {
                let child = input.id()?;
                let first = input.var()?;
                first.checked_add(elements).ok_or(INVALID)?;
                OriginKind::Flatten { child, first }
            }
            3 => OriginKind::External { file: input.id()?, structure: copy_bytes(input.bytes()?)? },
            4 => OriginKind::Unknown,
            _ => return Err(INVALID),
        };
        run.add(PlaceEvent { origin: Origin { position, stack, place_seq }, kind, elements });
    }
    if gaps != has_gap {
        return Err(INVALID);
    }
    first_element
        .checked_add(rounds.checked_mul(run.round_elements).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    Ok(run)
}
