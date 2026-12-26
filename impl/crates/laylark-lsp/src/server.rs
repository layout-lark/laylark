//! Queued requests and incremental framing, without transport dependencies.
use crate::frame::Decoder;
use crate::json::{self, Json};
use crate::protocol::Session;
use crate::wire::Buffer;
use crate::{INVALID, LIMIT, PARSE, Result};

struct Work {
    message: Result<Json>,
    cancelled: bool,
}

/// One isolated LSP session. Use `feed` for synchronous operation, or
/// `push` and `drain` separately to cancel work before dispatch.
#[derive(Default)]
pub struct Server {
    decoder: Decoder,
    session: Session,
    queue: Vec<Work>,
    queued: u64,
    broken: bool,
}

impl Server {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable I-10 for documents inside an explicit caller-granted root.
    pub fn with_workspace(workspace: crate::Workspace) -> Self {
        let mut server = Self::new();
        server.session.workspace = Some(workspace);
        server
    }

    pub fn exit_code(&self) -> Option<u8> {
        self.session.exit
    }

    /// Accept complete frames or fragments. Drain between bounded batches.
    pub fn push(&mut self, mut bytes: &[u8]) -> Result<()> {
        if self.broken || self.session.exit.is_some() {
            return Ok(());
        }
        while !bytes.is_empty() {
            if self.queue.len() >= 1024 {
                return Err(LIMIT);
            }
            let body = match self.decoder.next(&mut bytes, &mut self.queued) {
                Ok(Some(body)) => body,
                Ok(None) => break,
                Err(PARSE) => {
                    self.broken = true;
                    break;
                }
                Err(e) => return Err(e),
            };
            let message = json::parse(&body, &mut self.queued);
            if matches!(message, Err(json::BATCH_FULL)) {
                return Err(LIMIT);
            }
            if let Ok(value) = &message
                && let Ok(("$/cancelRequest", None, params)) = envelope(value)
                && let Some(id) = params.get("id").filter(|v| v.id())
            {
                // Never cancel future requests that happen to reuse this ID.
                if let Some(work) = self
                    .queue
                    .iter_mut()
                    .rev()
                    .find(|w| w.message.as_ref().is_ok_and(|v| v.get("id") == Some(id)))
                {
                    work.cancelled = true;
                }
                continue;
            }
            self.queue.try_reserve(1)?;
            self.queue.push(Work { message, cancelled: false });
        }
        Ok(())
    }

    /// Execute pending work in arrival order and return only framed replies.
    pub fn drain(&mut self) -> Result<Vec<u8>> {
        let mut output = Buffer::default();
        // A fragmented body was already charged when its header arrived.
        self.queued = self.decoder.reserved();
        for work in self.queue.drain(..) {
            if self.session.exit.is_some() {
                break;
            }
            match work.message {
                Err(e) => output.response(None, Err(e))?,
                Ok(value) => self.session.dispatch(&value, work.cancelled, &mut output)?,
            }
        }
        if self.broken && self.session.exit.is_none() {
            output.response(None, Err(PARSE))?;
            self.session.exit = Some(1);
        }
        Ok(output.0.into_bytes())
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>> {
        self.push(bytes)?;
        self.drain()
    }

    /// Transport EOF. A partial header or payload is a framing error.
    pub fn finish(&mut self) -> Result<Vec<u8>> {
        self.broken |= self.decoder.incomplete();
        let bytes = self.drain()?;
        self.session.exit.get_or_insert(1);
        Ok(bytes)
    }
}

pub(crate) fn envelope(value: &Json) -> Result<(&str, Option<&Json>, &Json)> {
    let method = value.get("method").and_then(Json::text).ok_or(INVALID)?;
    let id = value.get("id");
    if value.get("jsonrpc").and_then(Json::text) != Some("2.0")
        || id.is_some_and(|v| !v.id())
        || value.get("result").is_some()
        || value.get("error").is_some()
    {
        return Err(INVALID);
    }
    Ok((method, id, value.get("params").unwrap_or(&Json::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::BATCH_LIMIT;

    #[test]
    fn reject_before_buffering() {
        let mut s = Server::new();
        s.push(&b"Content-Length: 2\n\n{}".repeat(1024)).unwrap();
        assert_eq!(s.push(b"C"), Err(LIMIT));
        assert!(!s.decoder.incomplete());

        let mut s = Server { queued: BATCH_LIMIT - 3, ..Server::new() };
        assert_eq!(s.push(b"Content-Length: 4\n\n"), Err(LIMIT));
    }

    #[test]
    fn charge_fragments_once_and_stop_before_decoding_the_next_value() {
        let mut s = Server::new();
        s.push(b"Content-Length: 4\n\nnu").unwrap();
        assert_eq!(s.queued, 4);
        s.drain().unwrap();
        assert_eq!(s.queued, 4);
        s.push(b"ll").unwrap();
        assert_eq!(s.queued, 4 + 64);

        // Only the array fits. Exhaustion takes precedence over invalid child syntax.
        let mut s = Server { queued: BATCH_LIMIT - 3 - 64, ..Server::new() };
        assert_eq!(s.push(b"Content-Length: 3\n\n[?]"), Err(LIMIT));
        assert_eq!(s.queued, BATCH_LIMIT);
        assert!(s.queue.is_empty());
    }
}
