//! Recover the E.5 diagnostic only after the strict control parser rejects
//! a duplicate. No rejected JSON can become an executable request.
use super::*;
use laylark_diag::Context;

/// I-05 detects duplicates before schema checks, including escaped names
/// and array indices. No workspace capabilities are granted here.
pub(super) fn diagnostic(bytes: &[u8]) -> Option<Box<Diagnostic>> {
    let failed = eval::deliver_config(&MemHost::new(), bytes, &|_| None).ok()?;
    let Err(eval::EvalError::Diagnostic(d)) = failed.outcome else { return None };
    d.message.starts_with("duplicate object key at ").then_some(d)
}

pub(crate) fn rejected(raw: &str) -> Result<port::Call> {
    let mut d = diagnostic(raw.as_bytes()).ok_or(Failure::Invalid)?;
    let Some(Context::ConfigPreflight { json_pointer, .. }) = &mut d.context else {
        return Err(Failure::Invalid);
    };
    let member = json_pointer.split('/').nth(1).ok_or(Failure::Invalid)?;
    if matches!(member, "op" | "revision" | "files" | "cache" | "steps") {
        return Err(Failure::Invalid);
    }
    let header = header(raw)?;
    if !matches!(op(&header)?, "load" | "record") {
        return Err(Failure::Invalid);
    }
    if let Some(path) = json_pointer.strip_prefix("/eval_config/") {
        *json_pointer = format!("/{path}");
        d.message = format!("duplicate object key at {json_pointer}");
    }
    Ok(port::Call::RejectedConfig(number(&header, "revision")?, d))
}

// Read only the top-level operation and revision, wherever they occur.
// Split at unquoted member boundaries. The regular JSON parser still owns
// decoding and duplicate checks for these two control fields.
fn header(raw: &str) -> Result<Json> {
    let body =
        raw.trim().strip_prefix('{').and_then(|s| s.strip_suffix('}')).ok_or(Failure::Invalid)?;
    let mut fields = std::collections::BTreeMap::new();
    let (mut start, mut depth) = (0, 0usize);
    let (mut quoted, mut escaped) = (false, false);
    let mut name = None;
    for (i, byte) in body.bytes().chain(std::iter::once(b',')).enumerate() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.checked_sub(1).ok_or(Failure::Invalid)?,
            b':' if depth == 0 => {
                let Ok(Json::String(key)) = Json::parse(&body[start..i]) else {
                    return Err(Failure::Invalid);
                };
                name = Some(key);
                start = i + 1;
            }
            b',' if depth == 0 => {
                let key = name.take().ok_or(Failure::Invalid)?;
                if matches!(key.as_str(), "op" | "revision") {
                    let value = Json::parse(&body[start..i]).map_err(|_| Failure::Invalid)?;
                    if fields.insert(key, value).is_some() {
                        return Err(Failure::Invalid);
                    }
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if start != body.len() + 1 {
        return Err(Failure::Invalid);
    }
    Ok(Json::Object(fields))
}
