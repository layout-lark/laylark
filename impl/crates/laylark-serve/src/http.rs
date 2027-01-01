//! One request per TCP connection. No pipelining or transfer codings.
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

pub(crate) const HEAD: usize = 8192;
const LINE: usize = 2048;
const FIELDS: usize = 48;
pub(crate) const BODY: usize = 16384;

pub(crate) struct Wire {
    pub socket: TcpStream,
    pub accepted: Instant,
    pub started: Option<Instant>,
}

impl Wire {
    pub(crate) fn expired(&self) -> bool {
        self.remaining().is_err()
    }
    fn remaining(&self) -> io::Result<Duration> {
        Duration::from_secs(5)
            .checked_sub(self.started.unwrap_or(self.accepted).elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }

    pub(crate) fn head<'a>(
        &mut self,
        buf: &'a mut [u8; HEAD],
        host: &str,
    ) -> Result<(Request<'a>, &'a [u8]), u16> {
        let mut n: usize = 0;
        loop {
            if n == HEAD {
                return Err(431);
            }
            let from = n.saturating_sub(3);
            let got = self.read(&mut buf[n..]).map_err(|_| 408u16)?;
            if got == 0 {
                return Err(400);
            }
            n += got;
            if let Some(pos) = buf[from..n].windows(4).position(|s| s == b"\r\n\r\n") {
                let end = from + pos;
                let req = parse(std::str::from_utf8(&buf[..end]).map_err(|_| 400u16)?, host)?;
                return Ok((req, &buf[end + 4..n]));
            }
            if n >= LINE + 2 && !buf[..LINE + 2].windows(2).any(|p| p == b"\r\n") {
                return Err(414);
            }
        }
    }

    pub(crate) fn binary(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.headers(200, "application/octet-stream", Some(bytes.len() as u64))?;
        self.write_all(bytes)
    }
    pub(crate) fn landing(&mut self) -> io::Result<()> {
        let page=b"<!doctype html><title>Laylark</title><h1>Laylark local viewer service</h1><p>The design is loaded. Connect a compatible viewer client to this loopback session. Keep the launch URL private. This build does not bundle the graphical viewer.</p>";
        self.response(200, "text/html; charset=utf-8", Some(page.len() as u64), "'none'")?;
        self.write_all(page)
    }
    pub(crate) fn headers(&mut self, status: u16, mime: &str, len: Option<u64>) -> io::Result<()> {
        self.response(status, mime, len, "'self' 'wasm-unsafe-eval'")
    }
    fn response(
        &mut self,
        status: u16,
        mime: &str,
        len: Option<u64>,
        script: &str,
    ) -> io::Result<()> {
        // Evaluation may outlast the request deadline. Give headers and
        // body one shared write window, never renewed by individual writes.
        self.started.get_or_insert_with(Instant::now);
        write!(
            self,
            "HTTP/1.1 {status} {}\r\nConnection: close\r\nContent-Type: {mime}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src {script}; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\n",
            if status == 200 { "OK" } else { "Error" }
        )?;
        if let Some(n) = len {
            write!(self, "Content-Length: {n}\r\n")?;
        }
        self.write_all(b"\r\n")
    }
    pub(crate) fn json(&mut self, status: u16, data: &str) -> io::Result<()> {
        self.headers(status, "application/json", Some(data.len() as u64))?;
        self.write_all(data.as_bytes())
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(buf)
    }
}
impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

pub(crate) struct Request<'a> {
    pub post: bool,
    pub path: &'a str,
    pub bearer: Option<&'a str>,
    pub length: usize,
}

fn parse<'a>(head: &'a str, host: &str) -> Result<Request<'a>, u16> {
    let mut lines = head.split("\r\n");
    let line = lines.next().ok_or(400u16)?;
    if line.len() > LINE {
        return Err(414);
    }
    let mut words = line.split(' ');
    let post = match words.next() {
        Some("POST") => true,
        Some("GET") => false,
        _ => return Err(405),
    };
    let path = words.next().ok_or(400u16)?;
    if words.next() != Some("HTTP/1.1")
        || words.next().is_some()
        || !path.starts_with('/')
        || !path.bytes().all(|b| b.is_ascii_graphic())
        || path.contains(['?', '#', '%', '\\', ':'])
    {
        return Err(400);
    }
    let (mut authority, mut origin, mut site, mut auth, mut length) =
        (None, None, None, None, None);
    for (i, line) in lines.enumerate() {
        if i >= FIELDS {
            return Err(431);
        }
        let (key, value) = line.split_once(':').ok_or(400u16)?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !value.bytes().all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t'))
        {
            return Err(400);
        }
        let eq = |s: &str| key.eq_ignore_ascii_case(s);
        let slot = if eq("host") {
            &mut authority
        } else if eq("origin") {
            &mut origin
        } else if eq("sec-fetch-site") {
            &mut site
        } else if eq("authorization") {
            &mut auth
        } else if eq("content-length") {
            &mut length
        } else if eq("transfer-encoding") || eq("expect") || eq("upgrade") {
            return Err(400);
        } else {
            continue;
        };
        if slot.replace(value.trim()).is_some() {
            return Err(400);
        }
    }
    if authority != Some(host)
        || (post && origin.is_none())
        || origin.is_some_and(|s| s.strip_prefix("http://") != Some(host))
        || site.is_some_and(|s| s != "same-origin" && (post || s != "none"))
    {
        return Err(403);
    }
    let length = match length {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<usize>().map_err(|_| 413u16)?
        }
        None if !post => 0,
        _ => return Err(400),
    };
    if length > BODY {
        return Err(413);
    }
    if !post && length != 0 {
        return Err(400);
    }
    Ok(Request { post, path, bearer: auth.and_then(|v| v.strip_prefix("Bearer ")), length })
}
