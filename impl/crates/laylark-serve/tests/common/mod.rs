use laylark_serve::Server;
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

pub(crate) fn call(server: &Server, request: &str, expected: u16) -> Vec<u8> {
    let mut socket = TcpStream::connect(server.addr()).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    socket.write_all(request.as_bytes()).unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|s| s == b"\r\n\r\n").expect("response");
    let head = std::str::from_utf8(&response[..end]).unwrap();
    assert!(head.starts_with(&format!("HTTP/1.1 {expected} ")), "{head}");
    assert!(
        head.contains("frame-ancestors 'none'")
            && head.contains("nosniff")
            && head.contains("no-store")
    );
    assert!(!head.to_lowercase().contains("access-control-allow"));
    if expected == 200 && request.starts_with("GET /workspace/") {
        assert!(head.contains("Content-Type: application/octet-stream"));
    }
    let body = &response[end + 4..];
    if let Some(len) = head.lines().find_map(|s| s.strip_prefix("Content-Length: ")) {
        assert_eq!(body.len(), len.parse::<usize>().unwrap());
    }
    body.to_vec()
}

pub(crate) fn post(server: &Server, path: &str, key: u8, body: &str, status: u16) -> Vec<u8> {
    let host = server.addr();
    call(
        server,
        &format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
            format!("{key:02x}").repeat(32),
            body.len()
        ),
        status,
    )
}
pub(crate) fn exchange(server: &Server) {
    let bytes = post(server, "exchange", 1, "", 200);
    assert_eq!(bytes, format!(r#"{{"key":"{}"}}"#, "02".repeat(32)).as_bytes());
}
