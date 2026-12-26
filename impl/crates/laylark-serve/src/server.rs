use crate::config::EntrySource;
use crate::{
    Scene,
    auth::Auth,
    files,
    http::{HEAD, Wire},
    session::Session,
};
use laylark_raster::{Budget, Error};
use laylark_view::budget::Usage;
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct Config {
    pub bind: SocketAddr,
    pub assets: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
    pub memory: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            bind: (Ipv4Addr::LOCALHOST, 0).into(),
            assets: None,
            workspace: None,
            memory: 4u64 << 30,
        }
    }
}

/// One isolated session. Dropping this handle stops acceptance and joins both threads.
pub struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    session: Option<JoinHandle<()>>,
}

fn retry_accept(kind: io::ErrorKind) -> bool {
    use io::ErrorKind::{ConnectionAborted, ConnectionReset, Interrupted};
    matches!(kind, Interrupted | ConnectionAborted | ConnectionReset)
}

impl Server {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Supply two independent 256-bit secrets from an OS CSPRNG. The second
    /// is generated only at the first successful exchange. No fallback.
    pub fn start<G, F>(
        config: Config,
        launch: [u8; 32],
        generate: G,
        factory: F,
    ) -> io::Result<Self>
    where
        G: FnOnce() -> io::Result<[u8; 32]> + Send + 'static,
        F: for<'a> FnOnce(&'a Budget<'a>) -> Box<dyn Scene + 'a> + Send + 'static,
    {
        Self::try_start(config, launch, generate, false, move |b| Ok(factory(b)))
    }

    /// Build the recording on the owner before publishing the listener.
    pub fn design(config: Config, entry: PathBuf, launch: [u8; 32]) -> io::Result<Self> {
        Self::design_with(config, entry, crate::DesignOptions::default(), launch)
    }

    /// Open the original library read-only on the session owner.
    pub fn gds(config: Config, path: PathBuf, launch: [u8; 32]) -> io::Result<Self> {
        Self::gds_with_options(config, path, launch, Default::default())
    }
    pub fn gds_with_options(
        config: Config,
        path: PathBuf,
        launch: [u8; 32],
        options: crate::GdsOptions,
    ) -> io::Result<Self> {
        if config.workspace.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let assets = config.assets.as_deref().map(files::root).transpose()?;
        Self::try_start(config, launch, crate::secret, true, move |budget| {
            Ok(Box::new(crate::GdsDesign::with_assets(budget, path, assets, options)?))
        })
    }

    pub fn design_envelope(
        config: Config,
        file: PathBuf,
        options: crate::DesignOptions,
        envelope_opts: crate::envelope::EnvelopeOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        let bytes = crate::envelope::read(&file)?;
        Self::design_envelope_bytes(config, file, bytes, options, envelope_opts, launch)
    }
    pub fn design_envelope_bytes(
        config: Config,
        file: PathBuf,
        bytes: Vec<u8>,
        options: crate::DesignOptions,
        envelope_opts: crate::envelope::EnvelopeOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        if config.workspace.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let assets = config.assets.as_deref().map(files::root).transpose()?;
        if let Some(dir) = &assets
            && file.canonicalize()?.starts_with(dir)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::try_start(config, launch, crate::secret, true, move |budget| {
            let prepared =
                crate::PreparedDesign::envelope_bytes(&bytes, options, envelope_opts, assets)?;
            Ok(Box::new(crate::Design::from_prepared(budget, prepared)))
        })
    }
    pub fn design_with(
        config: Config,
        entry: PathBuf,
        options: crate::DesignOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        Self::with_source(config, EntrySource::File(entry), options, launch)
    }
    /// Launch an E.5 entry or Route 1 single cell from a trusted file.
    pub fn design_config(
        config: Config,
        file: PathBuf,
        options: crate::DesignOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        Self::with_source(config, EntrySource::Config(file), options, launch)
    }
    /// Use a caller-assembled E.5 document, e.g. a CLI single-cell selection.
    /// Use design_config instead when the configuration file should be watched.
    pub fn design_document(
        config: Config,
        base: PathBuf,
        bytes: Vec<u8>,
        options: crate::DesignOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        Self::with_source(
            config,
            EntrySource::Document { base, bytes: bytes.into() },
            options,
            launch,
        )
    }
    fn with_source(
        config: Config,
        entry: EntrySource,
        options: crate::DesignOptions,
        launch: [u8; 32],
    ) -> io::Result<Self> {
        // A design's grants are never mounted as an HTTP directory.
        if config.workspace.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let assets = config.assets.as_deref().map(files::root).transpose()?;
        Self::try_start(config, launch, crate::secret, true, move |b| {
            Ok(Box::new(crate::Design::from_source(b, entry, options, assets)?))
        })
    }
    pub fn wait(mut self) -> io::Result<()> {
        if let Some(handle) = self.session.take() {
            handle.join().map_err(|_| io::Error::other("viewer stopped unexpectedly"))?;
        }
        if !self.stop.load(Ordering::Acquire) {
            return Err(io::Error::other("viewer session failed"));
        }
        Ok(())
    }
    fn try_start<G, F>(
        mut config: Config,
        launch: [u8; 32],
        generate: G,
        exit_on_key_failure: bool,
        factory: F,
    ) -> io::Result<Self>
    where
        G: FnOnce() -> io::Result<[u8; 32]> + Send + 'static,
        F: for<'a> FnOnce(&'a Budget<'a>) -> io::Result<Box<dyn Scene + 'a>> + Send + 'static,
    {
        if config.bind.ip() != Ipv4Addr::LOCALHOST
            || crate::auth::zero(&launch)
            || config.memory == 0
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        config.assets = config.assets.as_deref().map(files::root).transpose()?;
        config.workspace = config.workspace.as_deref().map(files::root).transpose()?;
        if let (Some(a), Some(w)) = (&config.assets, &config.workspace)
            && (a.starts_with(w) || w.starts_with(a))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let listener = TcpListener::bind(config.bind)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        // Both sockets may arrive before the owner is scheduled. Only the
        // acceptor clones this permit, and each admitted wire holds one clone.
        const IN_FLIGHT: usize = 2;
        let permits = Arc::new(());
        let (tx, rx) = mpsc::sync_channel::<(Wire, Arc<()>)>(IN_FLIGHT);
        let done = stop.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let session = thread::Builder::new().name("laylark-view".into()).spawn(move || {
            let Ok(budget) = Budget::new(Usage { limit: config.memory, ..Usage::default() }, None)
            else {
                return;
            };
            let mut state = Session {
                budget: &budget,
                engine: None,
                latest: None,
                accepted: (0, 0),
                scene: match factory(&budget) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                },
            };
            if ready.send(Ok(())).is_err() {
                return;
            }
            let mut auth = Auth { launch: Some((launch, generate)), session: None };
            let host = addr.to_string();
            let mut last = Instant::now();
            let interval = Duration::from_millis(500);
            while !done.load(Ordering::Acquire) {
                if last.elapsed() >= interval {
                    // Reload failures keep the current revision and can be
                    // retried on the next poll. Status exposes the last event.
                    let _ = state.refresh(false);
                    last = Instant::now();
                }
                let (mut wire, _permit) =
                    match rx.recv_timeout(interval.saturating_sub(last.elapsed())) {
                        Ok(pair) => pair,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    };
                if let Err(status) = route(&mut wire, &host, &config, &mut auth, &mut state, &done)
                    && wire.started.is_none()
                {
                    let _ = wire.json(status, r#"{"error":"request rejected"}"#);
                }
                if exit_on_key_failure && auth.launch.is_none() && auth.session.is_none() {
                    break;
                }
            }
        })?;
        started.recv().map_err(|_| io::Error::other("viewer initialization failed"))??;
        let done = stop.clone();
        let accept = thread::Builder::new().name("laylark-loopback".into()).spawn(move || {
            while !done.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((socket, peer)) if peer.ip() == Ipv4Addr::LOCALHOST => {
                        if Arc::strong_count(&permits) > IN_FLIGHT {
                            continue;
                        }
                        // Winsock can inherit the listener's nonblocking mode.
                        // The owner expects blocking I/O with a per-call timeout.
                        if socket.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let wire = Wire { socket, accepted: Instant::now(), started: None };
                        match tx.try_send((wire, permits.clone())) {
                            Ok(()) => {}
                            Err(mpsc::TrySendError::Full(_)) => continue,
                            Err(mpsc::TrySendError::Disconnected(_)) => break,
                        }
                    }
                    Ok(_) => {}
                    // A speculative connection can disappear while queued.
                    Err(e) if retry_accept(e.kind()) => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::park_timeout(Duration::from_millis(5))
                    }
                    Err(_) => break,
                }
            }
        })?;
        Ok(Self { addr, stop, accept: Some(accept), session: Some(session) })
    }
}
#[test]
fn transient_accept_errors_retry_immediately() {
    use io::ErrorKind;
    assert!(retry_accept(ErrorKind::Interrupted));
    assert!(retry_accept(ErrorKind::ConnectionAborted));
    assert!(retry_accept(ErrorKind::ConnectionReset));
    // WouldBlock still parks the acceptor. Other errors stop it.
    assert!(!retry_accept(ErrorKind::WouldBlock));
    assert!(!retry_accept(ErrorKind::PermissionDenied));
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.accept.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
        if let Some(handle) = self.session.take() {
            let _ = handle.join();
        }
    }
}

fn route<G: FnOnce() -> io::Result<[u8; 32]>>(
    wire: &mut Wire,
    host: &str,
    config: &Config,
    auth: &mut Auth<G>,
    session: &mut Session<'_>,
    done: &AtomicBool,
) -> Result<(), u16> {
    let mut head = [0; HEAD];
    let (req, prefix) = wire.head(&mut head, host)?;
    if prefix.len() > req.length {
        return Err(400);
    }
    if !req.post && (req.path == "/" || req.path.starts_with("/assets/")) {
        if req.path == "/" && config.assets.is_none() {
            return wire.landing().map_err(|_| 500);
        }
        let root = config.assets.as_deref().ok_or(404u16)?;
        let name = req.path.strip_prefix("/assets/").unwrap_or("index.html");
        return files::send(wire, root, name, true);
    }
    let bearer = req.bearer.ok_or(403u16)?;
    if req.post && req.path == "/exchange" {
        if req.length != 0 {
            return Err(400);
        }
        let json = auth.exchange(bearer)?;
        return wire.json(200, &json).map_err(|_| 500);
    }
    if !auth.authorized(bearer) {
        return Err(403);
    }
    let read_gds = session.scene.readonly_gds()
        && matches!(req.path, "/load" | "/manifest" | "/evidence" | "/report" | "/record" | "/gds");
    if !req.post && !matches!(req.path, "/status" | "/inventory") && !read_gds {
        let name = req.path.strip_prefix("/workspace/").ok_or(404u16)?;
        return files::send(wire, config.workspace.as_deref().ok_or(404u16)?, name, false);
    }
    if req.path == "/shutdown" {
        if req.length != 0 {
            return Err(400);
        }
        wire.json(200, r#"{"stopped":true}"#).map_err(|_| 500u16)?;
        done.store(true, Ordering::Release);
        return Ok(());
    }
    let mut body = Vec::new();
    body.try_reserve_exact(req.length).map_err(|_| 503u16)?;
    body.extend_from_slice(prefix);
    body.resize(req.length, 0);
    wire.read_exact(&mut body[prefix.len()..]).map_err(|_| 400u16)?;
    if req.path != "/control" {
        if req.path == "/entry" {
            match session.select_entry(&body) {
                Ok(()) => {}
                Err(crate::EntryError::Rejected(status)) => return Err(status),
                Err(crate::EntryError::Evaluation(diagnostic)) => {
                    let reply = format!(
                        r#"{{"error":"entry evaluation failed","diagnostics":[{}]}}"#,
                        diagnostic.as_deref().unwrap_or("")
                    );
                    return wire.json(422, &reply).map_err(|_| 500);
                }
            }
        }
        let response = if req.path == "/entry" || (req.path == "/status" && body.is_empty()) {
            session.scene.status(session.latest.as_deref())?
        } else {
            session.scene.request(req.path, &body)?
        };
        return match response {
            crate::Response::Json(s) => wire.json(200, &s),
            crate::Response::Data(bytes) => wire.binary(&bytes),
        }
        .map_err(|_| 500);
    }
    match session.handle(wire, &body) {
        Ok(()) => Ok(()),
        Err(Error::Stale) => Err(409),
        Err(Error::Backpressure | Error::Reduce | Error::Capacity | Error::Unavailable(_)) => {
            Err(503)
        }
        Err(_) => Err(400),
    }
}
