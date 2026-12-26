use super::*;
use std::{
    io::Read,
    net::{IpAddr, ToSocketAddrs},
    process::{Command, Stdio},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub trait RemoteFetcher {
    fn fetch(&self, url: &str, max_bytes: u64) -> io::Result<Vec<u8>>;
    fn fetch_cancellable(
        &self,
        url: &str,
        max_bytes: u64,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Vec<u8>> {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
        }
        self.fetch(url, max_bytes)
    }
}
pub struct OfflineFetcher;
impl RemoteFetcher for OfflineFetcher {
    fn fetch(&self, _: &str, _: u64) -> io::Result<Vec<u8>> {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "offline: remote fetch disabled"))
    }
}
pub struct ApprovedHttpsFetcher {
    pub allowed_origins: BTreeSet<String>,
}
pub(super) fn origin(url: &str) -> io::Result<&str> {
    let invalid = || bad("expected a public HTTPS URL without credentials, query or fragment");
    let rest = url.strip_prefix("https://").ok_or_else(invalid)?;
    let host = rest.split('/').next().ok_or_else(invalid)?;
    let tld = host.rsplit('.').next().ok_or_else(invalid)?;
    if !host.contains('.')
        || host.len() > 253
        || tld.len() < 2
        || !tld.bytes().all(|b| b.is_ascii_lowercase())
        || matches!(
            tld,
            "local"
                | "localhost"
                | "internal"
                | "lan"
                | "home"
                | "arpa"
                | "invalid"
                | "test"
                | "onion"
        )
        || host.split('.').any(|s| {
            s.is_empty()
                || s.len() > 63
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        || url.contains(['?', '#', '\\'])
        || url.bytes().any(|b| !b.is_ascii_graphic())
    {
        return Err(invalid());
    }
    Ok(&url[..8 + host.len()])
}
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    v.octets(),
                    [0 | 224..=255, ..] | [100, 64..=127, ..] | [198, 18 | 19, ..] | [192, 0, 0, _]
                )
        }
        IpAddr::V6(v) => {
            matches!(v.segments()[0], 0x2000..=0x3fff)
                && !matches!(v.segments(), [0x2001, 0xdb8, ..] | [0x2002, ..])
        }
    }
}
impl RemoteFetcher for ApprovedHttpsFetcher {
    fn fetch(&self, url: &str, max_bytes: u64) -> io::Result<Vec<u8>> {
        self.fetch_cancellable(url, max_bytes, None)
    }

    fn fetch_cancellable(
        &self,
        url: &str,
        max_bytes: u64,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<Vec<u8>> {
        let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        if is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
        }
        let origin = origin(url)?;
        if !self.allowed_origins.contains(origin) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let host = &origin[8..];
        // Pin the checked address, preserving the hostname for TLS and SNI.
        let addr = (host, 443)
            .to_socket_addrs()?
            .map(|s| s.ip())
            .find(|a| public(*a))
            .ok_or_else(|| bad("no public address for approved origin"))?;
        if is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
        }
        let ip = match addr {
            IpAddr::V4(v) => v.to_string(),
            IpAddr::V6(v) => format!("[{v}]"),
        };
        #[cfg(windows)]
        let curl = PathBuf::from(
            std::env::var_os("SystemRoot").ok_or_else(|| bad("no system directory"))?,
        )
        .join("System32/curl.exe");
        #[cfg(not(windows))]
        let curl = "curl";
        // -q must be first to disable curlrc. Following with zero redirects
        // turns a Location response into an error without a second request.
        let mut child = Command::new(curl)
            .args([
                "-q",
                "--globoff",
                "--proto",
                "=https",
                "--proto-redir",
                "-all",
                "--location",
                "--max-redirs",
                "0",
                "--fail",
                "--silent",
                "--show-error",
                "--max-filesize",
                &max_bytes.to_string(),
                "--connect-timeout",
                "15",
                "--max-time",
                "60",
                "--no-netrc",
                "--noproxy",
                "*",
                "--resolve",
                &format!("{host}:443:{ip}"),
                "--",
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| bad("missing curl output"))?;
        let child_mu = Mutex::new(child);
        let done = (Mutex::new(false), Condvar::new());
        let mut bytes = Vec::new();
        let read_res = std::thread::scope(|s| {
            if let Some(flag) = cancel {
                s.spawn(|| {
                    let (mu, cv) = &done;
                    let mut finished = mu.lock().unwrap_or_else(|e| e.into_inner());
                    while !*finished {
                        if flag.load(Ordering::Relaxed) {
                            if let Ok(mut guard) = child_mu.lock() {
                                let _ = guard.kill();
                            }
                            break;
                        }
                        let (next, _) = cv
                            .wait_timeout(finished, Duration::from_millis(25))
                            .unwrap_or_else(|e| e.into_inner());
                        finished = next;
                    }
                });
            }
            let mut reader = stdout.take(max_bytes.saturating_add(1));
            let mut buf = [0u8; 8192];
            let mut res = Ok(());
            loop {
                if is_cancelled() {
                    res =
                        Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
                    break;
                }
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        bytes.extend_from_slice(&buf[..n]);
                        if bytes.len() as u64 > max_bytes {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        res = Err(e);
                        break;
                    }
                }
            }
            if (res.is_err() || bytes.len() as u64 > max_bytes)
                && let Ok(mut guard) = child_mu.lock()
            {
                let _ = guard.kill();
            }
            {
                let (mu, cv) = &done;
                if let Ok(mut finished) = mu.lock() {
                    *finished = true;
                }
                cv.notify_one();
            }
            res
        });
        let mut child = child_mu.into_inner().unwrap_or_else(|e| e.into_inner());
        let status = child.wait()?;
        if is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "envelope open cancelled"));
        }
        read_res?;
        if !status.success() || bytes.len() as u64 > max_bytes {
            return Err(bad("HTTPS fetch failed or exceeded declared size"));
        }
        Ok(bytes)
    }
}
impl ApprovedHttpsFetcher {
    pub fn new(allowed_origins: BTreeSet<String>) -> Self {
        Self { allowed_origins }
    }
    pub(crate) fn approved(env: &WorkspaceEnvelope, options: &EnvelopeOptions) -> Self {
        Self::new(if options.allowed_origins.is_empty() {
            env.inspect().remote_origins.into_iter().collect()
        } else {
            options.allowed_origins.iter().cloned().collect()
        })
    }
}
