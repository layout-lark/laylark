use super::{Options, Result, crypto, files};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const MAX_CONNECTIONS: usize = 32;
const MAX_RESULT: u64 = 64 << 20;
const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

fn bad_port(p: u16) -> bool {
    matches!(p,0|1|7|9|11|13|15|17|19..=23|25|37|42|43|53|69|77|79|87|95|101..=104|109..=111|113|115|117|119|123|135|137|139|143|161|179|389|427|465|512..=515|526|530..=532|540|548|554|556|563|587|601|636|989|990|993|995|1719|1720|1723|2049|3659|4045|5060|5061|6000|6566|6665..=6669|6679|6697|10080)
}
pub(crate) fn bind(port: u16) -> Result<TcpListener> {
    let mut rejected = Vec::new();
    for _ in 0..16 {
        let l = TcpListener::bind(("127.0.0.1", port))?;
        if !bad_port(l.local_addr()?.port()) {
            return Ok(l);
        }
        if port != 0 {
            break;
        }
        rejected.push(l);
    }
    Err("browser blocked port".into())
}

fn mime(path: &str) -> Option<&'static str> {
    Some(match path.rsplit('.').next()? {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

enum Site {
    Embedded(BTreeMap<String, Vec<u8>>),
    Directory(PathBuf),
}
impl Site {
    fn load(o: &Options) -> Result<Self> {
        if let Some(dir) = &o.site {
            return Ok(Self::Directory(dir.clone()));
        }
        let context = crate::context();
        let files = context
            .assets()
            .iter()
            .filter(|(k, _)| k != "/assets/shells/desktop.js")
            .filter_map(|(k, _)| {
                let bytes = context.assets().get(&k.as_ref().into())?;
                Some((k.to_string(), bytes.into_owned()))
            })
            .collect();
        Ok(Self::Embedded(files))
    }
    fn asset(&self, path: &str) -> Option<Vec<u8>> {
        match self {
            Self::Embedded(map) => map.get(path).cloned(),
            Self::Directory(dir) => {
                let file = dir.join(path.strip_prefix('/')?).canonicalize().ok()?;
                if !file.starts_with(dir) {
                    return None;
                }
                fs::read(file).ok()
            }
        }
    }
}

pub(super) struct PanelAssets {
    site: Site,
    manifest: Vec<u8>,
    core: Vec<String>,
    wasm: Option<Vec<u8>>,
}

impl PanelAssets {
    pub(super) fn load(o: &Options) -> Result<Self> {
        let site = Site::load(o)?;
        let mut wasm = None;
        let mut doc: Value = serde_json::from_slice(
            &site
                .asset("/assets/panel-manifest.json")
                .ok_or("missing panel manifest")?,
        )?;
        let adjacent = std::env::current_exe()?.with_file_name("laylark_wasm.wasm");
        if let Some(file) = o
            .wasm
            .as_ref()
            .or_else(|| adjacent.is_file().then_some(&adjacent))
        {
            let data = fs::read(file)?;
            let id = format!(
                "{}-{}",
                doc["buildId"].as_str().unwrap_or_default(),
                &laylark_serve::sha256_hex(&data)[..16]
            );
            doc["buildId"] = json!(id);
            wasm = Some(data);
        } else if site.asset("/assets/laylark_wasm.wasm").is_none() {
            return Err("build wasm profile or supply --wasm FILE".into());
        }
        let core = serde_json::from_value(doc["core"].clone())?;
        Ok(Self {
            site,
            manifest: serde_json::to_vec(&doc)?,
            core,
            wasm,
        })
    }
}

struct Session {
    o: Options,
    site: Option<PanelAssets>,
    job: Value,
    claimed: Mutex<bool>,
    done: Mutex<Option<mpsc::Sender<Value>>>,
}

pub(crate) fn valid_host(host: &str) -> bool {
    let (name, suffix) = if let Some(tail) = host.strip_prefix("[::1]") {
        ("[::1]", tail)
    } else {
        host.split_at(host.find(':').unwrap_or(host.len()))
    };
    (matches!(name, "127.0.0.1" | "[::1]") || name.eq_ignore_ascii_case("localhost"))
        && (suffix.is_empty()
            || suffix.strip_prefix(':').is_some_and(|p| {
                p.len() <= 5 && p.bytes().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok()
            }))
}

type Headers = BTreeMap<String, String>;
fn proof(h: &Headers, host: &str, key: &str) -> Option<String> {
    let nonce = h.get("x-laylark-panel-nonce")?;
    if h.get("origin")
        .is_some_and(|v| !v.eq_ignore_ascii_case(&format!("http://{host}")))
        || h.get("sec-fetch-site").is_some_and(|v| v != "same-origin")
        || h.get("x-laylark")? != "1"
        || !crypto::token(nonce)
        || !crypto::equal(
            h.get("x-laylark-panel-key")?,
            &crypto::hmac(key.as_bytes(), format!("request:{nonce}").as_bytes()),
        )
    {
        return None;
    }
    Some(crypto::hmac(key.as_bytes(), nonce.as_bytes()))
}

fn send(
    s: &mut TcpStream,
    status: u16,
    path: &str,
    body: &[u8],
    proof: Option<&str>,
) -> io::Result<()> {
    let kind = mime(path).unwrap_or("application/json; charset=utf-8");
    write!(
        s,
        "HTTP/1.1 {status} Response\r\nConnection: close\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n",
        body.len()
    )?;
    if path.ends_with(".js") || path.ends_with(".html") {
        write!(s, "Content-Security-Policy: {CSP}\r\n")?;
    }
    if path == "/panel-sw.js" {
        write!(s, "Service-Worker-Allowed: /\r\n")?;
    }
    if let Some(mac) = proof {
        write!(s, "X-Laylark-Panel: 1\r\nX-Laylark-Panel-Proof: {mac}\r\n")?;
    }
    let cache = if proof.is_some() {
        "no-store"
    } else {
        "no-cache"
    };
    write!(s, "Cache-Control: {cache}\r\n\r\n")?;
    s.write_all(body)
}

impl Session {
    fn static_file(&self, path: &str) -> Option<Vec<u8>> {
        let assets = self.site.as_ref()?;
        mime(path)?;
        if path == "/assets/laylark_wasm.wasm" && assets.wasm.is_some() {
            return assets.wasm.clone();
        }
        if path == "/assets/panel-manifest.json" {
            return Some(assets.manifest.clone());
        }
        if path != "/panel-sw.js" && !assets.core.iter().any(|v| v == path) {
            return None;
        }
        if path.eq_ignore_ascii_case("/assets/shells/desktop.js")
            || path.contains("..")
            || path.contains(['\\', ':', '%'])
            || !(matches!(path, "/index.html" | "/panel-sw.js")
                || path.starts_with("/assets/")
                || path.starts_with("/packages/runtime/"))
        {
            return None;
        }
        assets.site.asset(path)
    }
    fn handle(&self, mut s: TcpStream) -> Result<()> {
        s.set_nonblocking(false)?;
        let timeout = Some(Duration::from_secs(5));
        s.set_read_timeout(timeout)?;
        s.set_write_timeout(timeout)?;
        let mut reader = BufReader::new(s.try_clone()?);
        let mut head = Vec::new();
        let mut bounded = (&mut reader).take(16384);
        loop {
            if bounded.read_until(b'\n', &mut head)? == 0 {
                return Ok(());
            }
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let mut lines = std::str::from_utf8(&head)?.lines();
        let mut first = lines.next().unwrap_or_default().split_whitespace();
        let method = first.next().unwrap_or_default();
        let path = first
            .next()
            .unwrap_or_default()
            .split('?')
            .next()
            .unwrap_or_default();
        let mut h = Headers::new();
        let denied = |s: &mut TcpStream| send(s, 403, "", b"", None);
        for line in lines.filter(|l| !l.is_empty()) {
            let (k, v) = line.split_once(':').ok_or("invalid header")?;
            if h.insert(k.trim().to_ascii_lowercase(), v.trim().into())
                .is_some()
            {
                return Ok(denied(&mut s)?);
            }
        }
        let host = h.get("host").map_or("", String::as_str);
        if method == "OPTIONS" || !valid_host(host) || h.contains_key("transfer-encoding") {
            return Ok(denied(&mut s)?);
        }
        if !matches!(
            (method, path),
            ("GET", "/panel/job") | ("POST", "/panel/result")
        ) {
            let path = if path == "/" { "/index.html" } else { path };
            if method == "GET"
                && let Some(data) = self.static_file(path)
            {
                return Ok(send(&mut s, 200, path, &data, None)?);
            }
            return Ok(send(&mut s, 404, "", b"", None)?);
        }
        let Some(mac) = proof(&h, host, &self.o.key) else {
            return Ok(denied(&mut s)?);
        };
        let mut reply = |code, body: &[u8]| send(&mut s, code, "", body, Some(&mac));
        if method == "GET" {
            let mut claimed = self.claimed.lock().unwrap();
            if *claimed {
                return Ok(reply(204, b"")?);
            }
            reply(200, &serde_json::to_vec(&self.job)?)?;
            *claimed = true;
            return Ok(());
        }
        let Ok(mut guard) = self.done.try_lock() else {
            return Ok(reply(409, b"")?);
        };
        if guard.is_none() || !*self.claimed.lock().unwrap() {
            return Ok(reply(409, b"")?);
        }
        let count = h
            .get("content-length")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(u64::MAX);
        if count > MAX_RESULT {
            return Ok(reply(413, b"")?);
        }
        let mut body = vec![0; count as usize];
        reader.read_exact(&mut body)?;
        let Ok(value) = serde_json::from_slice::<Value>(&body) else {
            return Ok(reply(400, b"")?);
        };
        if value["id"] != self.job["id"] {
            return Ok(reply(409, b"")?);
        }
        let mut ack = json!({"ok":true,"keep":self.o.keep});
        let output = if value["ok"] == true {
            files::finish(&self.o, &self.job, &value["result"], &mut ack).unwrap_or_else(|e| {
                let msg = e.to_string();
                ack = json!({"ok":false,"error":msg,"conflict":msg=="conflict"});
                ack.clone()
            })
        } else {
            json!({"ok":false,"reason":value["reason"],"error":value["error"]})
        };
        let status = if ack["conflict"] == true {
            409
        } else if ack["ok"] == true {
            200
        } else {
            400
        };
        let sent = reply(status, &serde_json::to_vec(&ack)?);
        guard.take().unwrap().send(output)?;
        Ok(sent?)
    }
}

pub(super) fn serve(
    listener: TcpListener,
    o: Options,
    site: Option<PanelAssets>,
    job: Value,
) -> Result<Value> {
    let (tx, rx) = mpsc::channel();
    let session = Arc::new(Session {
        o,
        site,
        job,
        claimed: Mutex::new(false),
        done: Mutex::new(Some(tx)),
    });
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    while start.elapsed() < session.o.timeout {
        if let Ok(value) = rx.try_recv() {
            return Ok(value);
        }
        match listener.accept() {
            Ok((s, _)) if Arc::strong_count(&session) <= MAX_CONNECTIONS => {
                let session = session.clone();
                thread::spawn(move || {
                    let _ = session.handle(s);
                });
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err("panel job timed out".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_only() {
        for host in ["localhost", "LOCALHOST:80", "127.0.0.1:9", "[::1]:65535"] {
            assert!(valid_host(host));
        }
        for host in [
            "localhost.",
            "localhost:",
            "localhost:65536",
            "localhost:1.evil",
            "::1",
            "127.0.0.2",
        ] {
            assert!(!valid_host(host));
        }
        assert!(bad_port(6667) && bad_port(10080));
        assert!(!bad_port(bind(0).unwrap().local_addr().unwrap().port()));
    }
    #[test]
    fn authenticated_get_can_omit_origin() {
        let mut headers = Headers::from([
            ("x-laylark".into(), "1".into()),
            ("x-laylark-panel-nonce".into(), "abcdefgh".into()),
            (
                "x-laylark-panel-key".into(),
                crypto::hmac(b"test_key", b"request:abcdefgh"),
            ),
        ]);
        let check = |h: &Headers| proof(h, "localhost:42", "test_key");
        assert!(check(&headers).is_some());
        headers.insert("origin".into(), "http://LOCALHOST:42".into());
        assert!(check(&headers).is_some());
        headers.insert("origin".into(), "http://localhost:43".into());
        assert!(check(&headers).is_none());
        headers.remove("origin");
        headers.insert("sec-fetch-site".into(), "cross-site".into());
        assert!(check(&headers).is_none());
        headers.remove("sec-fetch-site");
        headers.insert("x-laylark-panel-key".into(), "test_key".into());
        assert!(check(&headers).is_none());
    }
}
