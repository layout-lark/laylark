use laylark_lsp::Server;

pub(super) const INIT: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
pub(super) const READY: &str = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
pub(super) const EXIT: &str = r#"{"jsonrpc":"2.0","method":"exit"}"#;
pub(super) const STOP: &str = r#"{"jsonrpc":"2.0","id":99,"method":"shutdown","params":null}"#;
pub(super) const DOC: &str = r#"{"uri":"untitled:测试"}"#;

pub(super) fn frame(s: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{s}", s.len()).into_bytes()
}

pub(super) fn golden(text: &str) -> Vec<u8> {
    text.lines().flat_map(frame).collect()
}

pub(super) fn bodies(mut data: &[u8]) -> Vec<&str> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let end = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let size =
            std::str::from_utf8(&data[..end]).unwrap().strip_prefix("Content-Length: ").unwrap();
        let (body, rest) = data[end + 4..].split_at(size.parse().unwrap());
        out.push(std::str::from_utf8(body).unwrap());
        data = rest;
    }
    out
}

pub(super) fn send(server: &mut Server, body: &str) -> String {
    let reply = server.feed(&frame(body)).unwrap();
    bodies(&reply).join("\n")
}

pub(super) fn ready() -> Server {
    let mut server = Server::new();
    let caps = send(&mut server, INIT);
    assert!(caps.contains(r#""positionEncoding":"utf-16""#));
    assert!(caps.contains("completionProvider"));
    assert!(send(&mut server, READY).is_empty());
    server
}

pub(super) fn request(method: &str, line: u32, character: u32) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/{method}","id":7,"params":{{"textDocument":{DOC},"position":{{"line":{line},"character":{character}}}}}}}"#
    )
}

pub(super) fn open(text: &str) -> String {
    let mut s = String::new();
    laylark_diag::render::string(&mut s, text);
    format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"untitled:测试","version":1,"languageId":"laylark","text":{s}}}}}}}"#
    )
}
