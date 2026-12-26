#![cfg(not(target_arch = "wasm32"))]
mod common;
use common::*;
use laylark_raster::{Error, Result, engine::Plan};
use laylark_serve::{Config, Feed, Scene, Server};
use laylark_view::session::{Begin, Viewport};
use std::{fs, path::PathBuf};

struct Empty;
impl Scene for Empty {
    fn prepare(&mut self, _: Begin, _: Viewport) -> Result<(Plan<'_>, &mut dyn Feed)> {
        Err(Error::Reduce)
    }
}
fn start(config: Config) -> std::io::Result<Server> {
    Server::start(config, [1; 32], || Ok([2; 32]), |_| Box::new(Empty))
}

#[test]
fn local_only() {
    for bind in ["0.0.0.0:0", "127.0.0.2:0", "[::1]:0"] {
        assert!(start(Config { bind: bind.parse().unwrap(), ..Config::default() }).is_err());
    }
    #[cfg(windows)]
    for path in [r"\\example.invalid\share\out", r"\\?\UNC\example.invalid\share\out"] {
        assert!(start(Config { assets: Some(path.into()), ..Config::default() }).is_err());
    }
}

#[test]
fn session_key_and_framing() {
    let s = start(Config::default()).unwrap();
    let h = s.addr();
    for (extra, status) in [
        ("Host: localhost", 400),
        ("Transfer-Encoding: chunked", 400),
        ("Content-Length: 0", 400),
        ("Origin: null", 400),
        ("Sec-Fetch-Site: cross-site", 403),
        ("Sec-Fetch-Site: same-site", 403),
        ("Content-Length : 0", 400),
        (" Authorization: x", 400),
        ("Authorization: Bearer bad", 400),
    ] {
        call(
            &s,
            &format!(
                "POST /exchange HTTP/1.1\r\nHost: {h}\r\nOrigin: http://{h}\r\nContent-Length: 0\r\nAuthorization: Bearer {}\r\n{extra}\r\n\r\n",
                "01".repeat(32)
            ),
            status,
        );
    }
    for (fields, status) in [
        ("Content-Length: 0".to_owned(), 403),
        (format!("Host: localhost:{}\r\nContent-Length: 0", h.port()), 403),
        (format!("Host: {h}\r\nOrigin: http://example.invalid\r\nContent-Length: 0"), 403),
        (format!("Host: {h}\r\nOrigin: http://{h}\r\nContent-Length: 16385"), 413),
        (format!("Host: {h}\r\nOrigin: http://{h}\r\nContent-Length: 0,0"), 400),
    ] {
        call(&s, &format!("POST /exchange HTTP/1.1\r\n{fields}\r\n\r\n"), status);
    }
    call(&s, &format!("GET / HTTP/1.1\r\nHost: {h}\r\n{}\r\n", "X: a\r\n".repeat(48)), 431);
    call(&s, &format!("GET /{} HTTP/1.1\r\nHost: {h}\r\n\r\n", "a".repeat(2050)), 414);
    post(&s, "control", 2, "{}", 403);
    post(&s, "exchange", 3, "", 403);
    exchange(&s);
    post(&s, "exchange", 1, "", 403);
    post(&s, "control", 1, "{}", 403);
    post(&s, "control", 2, r#"{"op":"view","op":"open"}"#, 400);
    post(&s, "control", 2, r#"{"op":"budget"}"#, 400);
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        #[cfg(windows)]
        let _ = fs::remove_dir(self.0.join("assets/link"));
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn assets_and_private_workspace() {
    let path = std::env::temp_dir().join(format!("laylark-serve-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let dir = Temp(path);
    let assets = dir.0.join("assets");
    let workspace = dir.0.join("work");
    fs::create_dir(&assets).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(assets.join("index.html"), "index").unwrap();
    fs::write(assets.join("a.js"), "asset").unwrap();
    fs::write(workspace.join("a.js"), "private").unwrap();
    fs::write(workspace.join("style.json"), "{}").unwrap();
    fs::write(workspace.join("icon.svg"), "<svg/>").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&workspace, assets.join("link")).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("powershell.exe").current_dir(&dir.0)
        .args(["-NoProfile","-NonInteractive","-Command","New-Item -ItemType Junction -Path assets/link -Target (Resolve-Path work).Path -ErrorAction Stop"])
        .output().unwrap().status.success());
    let s = start(Config { assets: Some(assets), workspace: Some(workspace), ..Config::default() })
        .unwrap();
    let get = |path: &str, status: u16| {
        call(
            &s,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
                s.addr(),
                "02".repeat(32)
            ),
            status,
        )
    };
    assert_eq!(get("/", 200), b"index");
    assert_eq!(get("/assets/a.js", 200), b"asset");
    get("/workspace/a.js", 403);
    exchange(&s);
    assert_eq!(get("/workspace/a.js", 200), b"private");
    assert_eq!(get("/workspace/style.json", 200), b"{}");
    assert_eq!(get("/workspace/icon.svg", 200), b"<svg/>");
    get("/assets/../work/a.js", 403);
    get("/assets/link/a.js", 404);
    get("/assets/.GIT/config.js", 403);
    for path in ["/assets/%2e%2e/a.js", "/assets/a%5cb.js", "/assets/a.js?v=1"] {
        get(path, 400);
    }
    get("/workspace/%2e%2e/a.js", 400);
    get("/workspace/", 403);
}

#[test]
fn failed_key_generation_consumes_the_launch_token() {
    let server = Server::start(
        Config::default(),
        [1; 32],
        || Err(std::io::Error::other("no entropy")),
        |_| Box::new(Empty),
    )
    .unwrap();
    post(&server, "exchange", 1, "", 503);
    post(&server, "exchange", 1, "", 403);
    post(&server, "control", 1, "{}", 403);
    for bad in [[1; 32], [0; 32]] {
        let server =
            Server::start(Config::default(), [1; 32], move || Ok(bad), |_| Box::new(Empty))
                .unwrap();
        post(&server, "exchange", 1, "", 503);
    }
}

#[test]
fn exact_header_limit_and_origin_required_for_posts() {
    let server = start(Config::default()).unwrap();
    let h = server.addr();
    let mut request = format!("GET / HTTP/1.1\r\nHost: {h}\r\nX: ");
    request.push_str(&"x".repeat(8192 - request.len()));
    call(&server, &request, 431);
    call(
        &server,
        &format!(
            "POST /exchange HTTP/1.1\r\nHost: {h}\r\nContent-Length: 0\r\nAuthorization: Bearer {}\r\n\r\n",
            "01".repeat(32)
        ),
        403,
    );
    exchange(&server);
}

#[test]
fn simultaneous_exchange_has_one_winner() {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::Barrier,
        thread,
        time::Duration,
    };
    let server = start(Config::default()).unwrap();
    let h = server.addr();
    let barrier = Barrier::new(2);
    let attempt = || {
        let mut socket = TcpStream::connect(h).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        barrier.wait();
        write!(socket,"POST /exchange HTTP/1.1\r\nHost: {h}\r\nOrigin: http://{h}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\n\r\n","01".repeat(32)).unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        reply.split_whitespace().nth(1).unwrap().parse::<u16>().unwrap()
    };
    thread::scope(|s| {
        let a = s.spawn(attempt);
        let b = s.spawn(attempt);
        let mut codes = [a.join().unwrap(), b.join().unwrap()];
        codes.sort();
        assert_eq!(codes, [200, 403]);
    });
}

#[test]
fn short_connections_leave_the_session_available() {
    use std::{
        io,
        net::{Shutdown, TcpStream},
        time::Duration,
    };
    let s = start(Config::default()).unwrap();
    for _ in 0..8 {
        let mut socket = TcpStream::connect(s.addr()).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        socket.shutdown(Shutdown::Write).unwrap();
        // Wait for the owner to close this connection before opening another.
        io::copy(&mut socket, &mut io::sink()).unwrap();
    }
    exchange(&s);
    post(&s, "shutdown", 2, "", 200);
    s.wait().unwrap();
}

#[test]
fn third_connection_is_dropped_before_the_owner_is_free() {
    use std::{
        io::{ErrorKind, Read},
        net::TcpStream,
        time::Duration,
    };
    let s = start(Config::default()).unwrap();
    let _first = TcpStream::connect(s.addr()).unwrap();
    let _second = TcpStream::connect(s.addr()).unwrap();
    let mut third = TcpStream::connect(s.addr()).unwrap();
    third.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    match third.read(&mut [0]) {
        Ok(0) => {}
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => {
        }
        other => panic!("third connection was not promptly closed: {other:?}"),
    }
}
