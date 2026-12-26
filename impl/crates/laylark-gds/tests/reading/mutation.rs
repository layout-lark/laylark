use super::*;

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn seeded_stream_mutations() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let base = library([structure(b"S\0", reference(b"T\0")), structure(b"T\0", Vec::new())]);
    let mut state = 0x4c41_594c_4152_4b04u64;
    let mut accepted = 0;
    let mut rejected = 0;
    let mut limited = 0;
    let mut recorded = Vec::new();
    for case in 0..20_000 {
        let mut sample = base.clone();
        let random = next(&mut state);
        let at = usize::from(u16::try_from(random & 0xffff)?) % sample.len();
        let byte = random.to_le_bytes()[2];
        let mut limits = LIMITS;
        match case % 8 {
            0 => sample[at] = byte,
            1 => sample.truncate(at),
            2 => sample.insert(at, byte),
            3 => {
                sample.remove(at);
            }
            4 => sample.extend([0; 8]),
            5 => sample.extend([0, 0, byte, 0]),
            6 => limits.max_bytes = u64::try_from(at)?,
            _ => limits.max_records = u64::from(byte % 32),
        }
        match collect(Input::Slice(&sample), Scope::Library, limits) {
            Ok(data) => {
                assert_eq!(data, sample, "mutation {case}");
                accepted += 1;
                recorded.push(b'a');
            }
            Err(GdsError::Invalid { code, offset: Some(at), .. }) => {
                assert!(at <= u64::try_from(sample.len())?, "mutation {case}");
                rejected += 1;
                recorded.extend_from_slice(code.id().as_bytes());
                recorded.extend(at.to_le_bytes());
            }
            Err(GdsError::Limit { offset: Some(at), .. }) => {
                limited += 1;
                recorded.push(b'l');
                recorded.extend(at.to_le_bytes());
            }
            Err(err) => return Err(format!("mutation {case}: {err}").into()),
        }
        recorded.push(b'\n');
    }
    assert_eq!(accepted + rejected + limited, 20_000);
    assert!(accepted > 0 && rejected > 0 && limited > 0);
    record_equal!("reader/mutations.bin", &recorded)?;
    Ok(())
}
