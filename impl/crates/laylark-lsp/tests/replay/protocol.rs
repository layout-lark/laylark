use super::common::*;
use laylark_lsp::{MAX_HEADER_BYTES, MAX_MESSAGE_BYTES, Position, Server, byte_offset, position};

#[test]
fn utf16_positions_are_zero_based_and_never_split_scalars() {
    let text = "a🦀字\r\n𐐀\nβ\rc";
    for (byte, line, character) in [
        (0, 0, 0),
        (1, 0, 1),
        (5, 0, 3),
        (8, 0, 4),
        (10, 1, 0),
        (14, 1, 2),
        (15, 2, 0),
        (17, 2, 1),
        (18, 3, 0),
        (19, 3, 1),
    ] {
        let p = Position { line, character };
        assert_eq!(position(text, byte), Some(p));
        assert_eq!(byte_offset(text, p), Some(byte));
    }
    assert_eq!(position(text, 9), position(text, 8));
    assert_eq!(position(text, 2), None);
    assert_eq!(byte_offset(text, Position { line: 1, character: 1 }), None);
    assert_eq!(byte_offset(text, Position { line: 0, character: 100 }), Some(8));
    assert_eq!(byte_offset(text, Position { line: 4, character: 0 }), None);
}

#[test]
fn framing_is_bounded_and_byte_counted() {
    let json = r#"{"jsonrpc":"2.0","id":"😄","method":"initialize","params":{"other":-3.5e+4}}"#;
    let bytes = format!(
        "cOnTeNt-LeNgTh:\t{}\nContent-Type: application/vscode-jsonrpc; charset=utf-8\n\n{json}",
        json.len()
    );
    let mut s = Server::new();
    for b in bytes.as_bytes().split_last().unwrap().1 {
        assert!(s.feed(&[*b]).unwrap().is_empty());
    }
    let output = s.feed(b"}").unwrap();
    assert!(bodies(&output)[0].contains(r#""id":"😄""#));
    for header in [
        "Content-Length: -1".to_string(),
        "Content-Length: +1".into(),
        "Length: 1".into(),
        "Content-Length: 1\r\ncontent-length: 1".into(),
        "Content-Length: 1.0".into(),
        "Content-Length: 1\r\nbad".into(),
        "Content-Length : 1".into(),
        "Content-Length: 18446744073709551616".into(),
        format!("Content-Length: {}", MAX_MESSAGE_BYTES + 1),
        "Content-Type: x\ncontent-type: x\nContent-Length: 1".into(),
        "Content-Type: application/vscode-jsonrpc; Charset=utf-16\nContent-Length: 1".into(),
        format!("{}Content-Length: 1", (0..64).map(|i| format!("X-{i}: a\n")).collect::<String>()),
        "x".repeat(usize::try_from(MAX_HEADER_BYTES).unwrap() + 1),
    ] {
        let mut server = Server::new();
        let response = server.feed(format!("{header}\r\n\r\n").as_bytes()).unwrap();
        assert!(bodies(&response)[0].contains("-32700"));
        assert_eq!(server.exit_code(), Some(1));
    }
    let mut s = Server::new();
    let header = b"Content-Type: application/vscode-jsonrpc; CHARSET=\"UTF8\"\r\n";
    assert!(s.feed(header).unwrap().is_empty());
    assert!(send(&mut s, INIT).contains("capabilities"));
    assert!(s.feed(b"Content-Length: 7\n\n{}").unwrap().is_empty());
    assert!(bodies(&s.finish().unwrap())[0].contains("-32700"));
}

#[test]
fn errors_are_framed_and_complete_bodies_can_recover() {
    let mut s = Server::new();
    let mut record = Vec::new();
    for (json, code) in [
        ("{", -32700),
        ("null", -32600),
        ("[]", -32600),
        ("{} {}", -32700),
        (r#"{"x":"\udc00"}"#, -32700),
        (r#"{"x":"\ud83d!"}"#, -32700),
        (r#"{"x":"\u000z"}"#, -32700),
        (r#"{"x":01}"#, -32700),
        (r#"{"method":"initialize","id":1}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":null,"method":"initialize"}"#, -32600),
        (r#"{"jsonrpc":"2.0","method":"a","method":"b"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":[]}"#, -32602),
        (STOP, -32002),
    ] {
        let reply = s.feed(&frame(json)).unwrap();
        assert!(bodies(&reply)[0].contains(&format!("\"code\":{code}")), "{json}");
        record.extend(reply);
    }
    let mut input = frame(INIT);
    input.extend(frame(READY));
    input.extend(frame(
        r#"{"jsonrpc":"2.0","method":"textDocument/signatureHelp","id":"\ud83d\ude00"}"#,
    ));
    let replies = s.feed(&input).unwrap();
    let results = bodies(&replies);
    assert_eq!(results.len(), 2);
    assert_eq!(
        results[1],
        r#"{"jsonrpc":"2.0","id":"😀","error":{"code":-32601,"message":"Method not found"}}"#
    );
    assert!(
        send(&mut s, r#"{"jsonrpc":"2.0","method":"textDocument/hover","id":7,"params":{}}"#)
            .contains("-32602")
    );
    record.extend(replies);
    assert_eq!(record, golden(include_str!("errors.jsonl")));
}

#[test]
fn rejected_bodies_do_not_consume_the_next_frame() {
    let mut bytes = b"Content-Length: 1\r\n\r\n\xff".to_vec();
    bytes.extend(frame(&format!("{}0{}", "[".repeat(48), "]".repeat(48))));
    bytes.extend(frame(INIT));
    let reply = Server::new().feed(&bytes).unwrap();
    let rows = bodies(&reply);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].contains("-32700"));
    assert!(rows[1].contains("-32803"));
    assert!(rows[2].contains("capabilities"));
}

#[test]
fn shutdown_exit_and_cancellation() {
    let mut early = Server::new();
    assert!(send(&mut early, EXIT).is_empty());
    assert_eq!(early.exit_code(), Some(1));
    let mut s = ready();
    assert!(send(&mut s, INIT).contains("-32600"));
    let cancel = r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":7}}"#;
    let query = request("hover", 0, 0);
    s.push(&frame(&query)).unwrap();
    s.push(&frame(cancel)).unwrap();
    assert!(bodies(&s.drain().unwrap())[0].contains("-32800"));
    assert!(send(&mut s, cancel).is_empty());
    assert!(send(&mut s, &query).contains("-32803"));
    assert!(send(&mut s, STOP).contains(r#""result":null"#));
    assert!(send(&mut s, &query).contains("-32600"));
    assert!(send(&mut s, EXIT).is_empty());
    assert_eq!(s.exit_code(), Some(0));
    assert!(send(&mut s, INIT).is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn raw_transport_writes_only_frames() {
    let input: Vec<u8> = [INIT, READY, STOP, EXIT].into_iter().flat_map(frame).collect();
    let mut out = Vec::new();
    assert_eq!(laylark_lsp::serve(input.as_slice(), &mut out).unwrap(), 0);
    assert_eq!(bodies(&out).len(), 2);
    assert_eq!(laylark_lsp::serve(&b""[..], Vec::new()).unwrap(), 1);
}
