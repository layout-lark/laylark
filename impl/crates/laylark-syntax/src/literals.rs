pub(crate) fn quoted(raw: &str, bytes: bool) -> Option<Vec<u8>> {
    let quote = raw.find(['\'', '"'])?;
    let prefix = &raw[..quote];
    let body = raw.as_bytes();
    let width = if body[quote..].starts_with(&[body[quote]; 3]) { 3 } else { 1 };
    decode(body.get(quote + width..body.len() - width)?, bytes, prefix.contains(['r', 'R']), false)
}

pub(crate) fn formatted(raw: &str) -> Option<String> {
    String::from_utf8(decode(raw.as_bytes(), false, false, true)?).ok()
}

fn decode(input: &[u8], bytes: bool, raw: bool, formatted: bool) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while let Some(&b) = input.get(i) {
        i += 1;
        match b {
            b'\r' => {
                i += usize::from(input.get(i) == Some(&b'\n'));
                out.push(b'\n');
            }
            b'\\' if !raw => decode_escape(input, &mut i, &mut out, bytes)?,
            b'{' | b'}' if formatted && input.get(i) == Some(&b) => {
                i += 1;
                out.push(b);
            }
            _ => out.push(b),
        }
    }
    Some(out)
}

fn decode_escape(input: &[u8], i: &mut usize, out: &mut Vec<u8>, bytes: bool) -> Option<()> {
    let b = *input.get(*i)?;
    *i += 1;
    let value = match b {
        b'\n' => return Some(()),
        b'\r' => {
            *i += usize::from(input.get(*i) == Some(&b'\n'));
            return Some(());
        }
        b'a' => 7,
        b'b' => 8,
        b'f' => 12,
        b'n' => 10,
        b'r' => 13,
        b't' => 9,
        b'v' => 11,
        b'0'..=b'7' => {
            let mut value = u16::from(b - b'0');
            for _ in 0..2 {
                let Some(&next @ b'0'..=b'7') = input.get(*i) else { break };
                value = value * 8 + u16::from(next - b'0');
                *i += 1;
            }
            if !bytes && value > 127 {
                return None;
            }
            value.to_le_bytes()[0]
        }
        b'x' | b'u' | b'U' => {
            let digits = match b {
                b'x' => 2,
                b'u' => 4,
                _ => 8,
            };
            let hex = std::str::from_utf8(input.get(*i..*i + digits)?).ok()?;
            *i += digits;
            let value = u32::from_str_radix(hex, 16).ok()?;
            if b == b'x' && !bytes && value > 127 {
                return None;
            }
            if b != b'x' || !bytes {
                let c = char::from_u32(value)?;
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                return Some(());
            }
            value.to_le_bytes()[0]
        }
        b'\\' | b'\'' | b'"' => b,
        _ => return None,
    };
    out.push(value);
    Some(())
}
