use std::fmt;

const DIGITS: &[u8; 16] = b"0123456789abcdef";

pub(crate) fn write(out: &mut (impl fmt::Write + ?Sized), bytes: &[u8]) -> fmt::Result {
    const CHUNK: usize = 256;
    let mut buffer = [0; 2 * CHUNK];
    for chunk in bytes.chunks(CHUNK) {
        let encoded = &mut buffer[..2 * chunk.len()];
        for (&byte, pair) in chunk.iter().zip(encoded.chunks_exact_mut(2)) {
            pair[0] = DIGITS[usize::from(byte >> 4)];
            pair[1] = DIGITS[usize::from(byte & 0x0f)];
        }
        out.write_str(std::str::from_utf8(encoded).map_err(|_| fmt::Error)?)?;
    }
    Ok(())
}

pub(crate) fn decode_byte([hi, lo]: [u8; 2]) -> Option<u8> {
    Some((digit(hi)? << 4) | digit(lo)?)
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}
