//! Fallible, bounded output and JSON string escaping.
use std::fmt::{self, Write};

use crate::{Error, Result, json::Json};

pub(crate) const BATCH_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Buffer(pub String);

impl Write for Buffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if (self.0.len() as u64).checked_add(s.len() as u64).ok_or(fmt::Error)? > BATCH_LIMIT {
            return Err(fmt::Error);
        }
        self.0.try_reserve(s.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(s);
        Ok(())
    }
}

pub(crate) struct Quoted<'a>(pub &'a str);

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.0.chars() {
            match c {
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                '\n' => f.write_str("\\n")?,
                '\r' => f.write_str("\\r")?,
                '\t' => f.write_str("\\t")?,
                '\0'..='\x1f' => write!(f, "\\u{:04x}", u32::from(c))?,
                _ => f.write_char(c)?,
            }
        }
        f.write_char('"')
    }
}

impl Buffer {
    pub(crate) fn frame(&mut self, body: &str) -> Result<()> {
        write!(self, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
        Ok(())
    }

    pub(crate) fn response(
        &mut self,
        id: Option<&Json>,
        result: std::result::Result<&str, Error>,
    ) -> Result<()> {
        let mut body = Self::default();
        body.write_str(r#"{"jsonrpc":"2.0","id":"#)?;
        match id {
            Some(Json::String(s)) => write!(body, "{}", Quoted(s))?,
            Some(Json::Number(Some(n))) => write!(body, "{n}")?,
            _ => body.write_str("null")?,
        }
        match result {
            Ok(json) => write!(body, ",\"result\":{json}}}")?,
            Err(e) => write!(
                body,
                ",\"error\":{{\"code\":{},\"message\":{}}}}}",
                e.code,
                Quoted(e.message)
            )?,
        }
        self.frame(&body.0)
    }
}
