use super::*;
mod evaluation;
mod fixture;
mod lifecycle;
mod rgba;
use fixture::*;

#[derive(Default, Debug, PartialEq, Eq)]
struct Trace {
    wire: Vec<u8>,
    frames: Vec<u8>,
}
impl Trace {
    fn append(&mut self, json: &[u8], frame: &[u8]) {
        for bytes in [json, frame] {
            self.wire.try_reserve(4 + bytes.len()).unwrap();
            self.wire.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
            self.wire.extend_from_slice(bytes);
        }
        self.frames.try_reserve(frame.len()).unwrap();
        self.frames.extend_from_slice(frame);
    }
}

fn send(id: u32, bytes: &[u8], ticket: Option<u32>) -> u32 {
    let n = bytes.len().try_into().unwrap();
    let p = ll_alloc(n);
    assert_ne!(p, 0);
    assert_eq!(p % 8, 0);
    buffers::write(p, bytes);
    let code = match ticket {
        None => ll_request(id, p, n, 0, 0),
        Some(t) => ll_feed(id, t, p, n),
    };
    assert_eq!(code, ll_error_code());
    assert_eq!(ll_dealloc(p, n), 0);
    code
}
fn message() -> Json {
    let mut text = String::new();
    text.try_reserve(2048).unwrap();
    port::inspect(|t, _| text.push_str(std::str::from_utf8(t).unwrap()));
    Json::parse(&text).unwrap()
}
fn check_idle(id: u32) {
    assert_eq!(send(id, br#"{"op":"stats"}"#, None), 0);
    let stats = message();
    for name in ["pinned", "decoded", "scratch", "transfer", "display"] {
        assert_eq!(request::field(&stats, name).unwrap(), &Json::String("0".into()));
    }
}
fn drive(s: &Scene, limit: u32, credit: u64, origins: Option<&[u8]>) -> Trace {
    let id = ll_session_new(limit);
    assert_ne!(id, 0);
    let open = OPEN.replace("100000", &credit.to_string());
    assert_eq!(send(id, open.as_bytes(), None), 0);
    let render = match origins {
        None => s.render.clone(),
        Some(bytes) => s.render.replace(
            r#""offset":"#,
            &format!(r#""origins":"{}","offset":"#, laylark_record::Hash::of(bytes)),
        ),
    };
    assert_eq!(send(id, render.as_bytes(), None), 0);
    let mut trace = Trace::default();
    let mut fed = 0;
    for _ in 0..200 {
        let j = message();
        let op = request::op(&j).unwrap();
        if op == "need" {
            let Json::Number(t) = request::field(&j, "ticket").unwrap() else { panic!() };
            let ticket = t.parse().unwrap();
            let Json::String(k) = request::field(&j, "kind").unwrap() else { panic!() };
            let bytes = match k.as_str() {
                "segment" => &s.header[..],
                "page" => &s.page,
                "origins" => origins.unwrap(),
                _ => panic!(),
            };
            assert_eq!(send(id, bytes, Some(0)), Failure::Stale as u32);
            assert_eq!(send(id, b"wrong", Some(ticket)), Failure::Record as u32);
            assert_eq!(send(id, bytes, Some(ticket)), 0);
            let accepted = message();
            assert_eq!(send(id, bytes, Some(ticket)), Failure::Stale as u32);
            assert_eq!(ll_poll(id), 0);
            if request::op(&accepted).unwrap() == "need" {
                assert_eq!(message(), accepted);
            }
            fed += 1;
            continue;
        }
        if op != "pending"
            && !(op == "report" && request::field(&j, "complete") == Ok(&Json::Bool(false)))
        {
            port::inspect(|t, b| trace.append(t, b));
        }
        if op == "tx_commit" {
            assert!(fed >= if origins.is_some() { 3 } else { 2 });
            check_idle(id);
            assert_eq!(ll_session_drop(id), 0);
            return trace;
        }
        assert_eq!(ll_poll(id), 0);
    }
    panic!("render did not finish")
}

#[test]
fn manifest_orientations() -> std::io::Result<()> {
    let mut local = rectangle([2, 4], [12, 9]);
    local.render = local.render.replace(r#""bitmap":false"#, r#""bitmap":true"#);
    let original = drive(&local, HIGH, 100000, None);
    let omitted = local.render.clone();
    let with =
        |value: &str| omitted.replace(r#""offset":"#, &format!(r#""transform":{value},"offset":"#));
    local.render = with("[1,0,0,1]");
    assert_eq!(original, drive(&local, HIGH, 100000, None));
    for (field, code) in [
        ("null", Failure::Invalid),
        ("[1,0,0]", Failure::Invalid),
        (r#"[1,"0",0,1]"#, Failure::Invalid),
        ("[1,0,0,1,0]", Failure::Invalid),
        ("[1,1,0,1]", Failure::Invalid),
        ("[2,0,0,1]", Failure::Invalid),
        ("[2,0,0,2]", Failure::Invalid),
        ("[0,0,0,0]", Failure::Invalid),
        ("[1,0,0,0]", Failure::Invalid),
    ] {
        let id = ll_session_new(HIGH);
        assert_eq!(send(id, OPEN.as_bytes(), None), 0);
        assert_eq!(send(id, with(field).as_bytes(), None), code as u32);
        check_idle(id);
        assert_eq!(ll_session_drop(id), 0);
    }
    let mut trace = Vec::new();
    for (matrix, offset, min, max) in [
        ("[0,-1,1,0]", r#"["26","1"]"#, [17, 3], [22, 13]),
        ("[0,1,1,0]", r#"["2","3"]"#, [6, 5], [11, 15]),
    ] {
        local.render = with(matrix).replace(r#"["0","0"]"#, offset);
        let mut flat = rectangle(min, max);
        flat.render = flat.render.replace(r#""bitmap":false"#, r#""bitmap":true"#);
        let got = drive(&local, HIGH, 100000, None);
        assert_eq!(got, drive(&flat, HIGH, 100000, None));
        assert_ne!(got, original);
        trace.extend_from_slice(&got.frames);
    }
    laylark_testkit::record_equal!("abi/orientations.bin", &trace)
}

#[test]
fn native_and_abi_coverage() -> std::io::Result<()> {
    let s = fixture();
    laylark_testkit::record_equal!("abi/open.json", OPEN.as_bytes())?;
    laylark_testkit::record_equal!("abi/render.json", s.render.as_bytes())?;
    laylark_testkit::record_equal!("abi/header.bin", &s.header)?;
    laylark_testkit::record_equal!("abi/page.bin", &s.page)?;
    for (name, b, c) in [("vectors", HIGH, 100_000), ("tiles", LOW, 100_000), ("coarse", LOW, 300)]
    {
        let expected = native(&s, b, c);
        let got = drive(&s, b, c, None);
        assert_eq!(got, expected);
        laylark_testkit::record_equal!(&format!("abi/{name}.bin"), &expected.frames)?;
        laylark_testkit::record_equal!(&format!("abi/{name}.wire"), &expected.wire)?;
    }
    Ok(())
}

#[test]
fn default_origins_are_fed_only_for_active_work() {
    use laylark_record::prov::{DefaultBuilder, Origin, OriginKind, PlaceEvent};
    let s = fixture();
    let mut builder = DefaultBuilder::default();
    builder
        .push(PlaceEvent {
            origin: Origin { stack: 0, position: None, place_seq: None },
            kind: OriginKind::Unknown,
            elements: 64,
        })
        .unwrap();
    let origins = builder.finish(Vec::new()).unwrap().encode().unwrap();
    assert_eq!(drive(&s, HIGH, 100_000, Some(&origins)), native(&s, HIGH, 100_000));
}

#[test]
fn addresses_and_generations() {
    assert_eq!(ll_abi_version(), 1);
    assert_eq!(ll_session_new(u32::MAX), 0);
    let id = ll_session_new(0);
    assert_ne!(id, 0);
    assert_eq!(ll_session_new(0), 0);
    assert_eq!(ll_alloc(0), 0);
    assert_eq!(ll_dealloc(0, 0), 0);
    assert_eq!(ll_request(id, 0, 0, 0, 0), Failure::Invalid as u32);
    assert_eq!(ll_alloc(u32::MAX), 0);
    let p = ll_alloc(16);
    for (a, n) in [(0, 1), (p, 0), (p, 15), (p, 17), (p + 1, 16), (p + 8, 8), (usize::MAX - 7, 16)]
    {
        assert_eq!(ll_request(id, a, n, 0, 0), Failure::Buffer as u32);
        assert_eq!(ll_dealloc(a, n), Failure::Buffer as u32);
        assert_ne!(ll_error_ptr(), 0);
        assert_ne!(ll_error_len(), 0);
    }
    assert_eq!(ll_dealloc(p, 16), 0);
    assert_eq!(ll_dealloc(p, 16), Failure::Buffer as u32);
    assert_eq!(send(id, &[255], None), Failure::Invalid as u32);
    assert_eq!(send(id, br#"{"op":"x","op":"y"}"#, None), Failure::Invalid as u32);
    assert_eq!(ll_session_drop(id), 0);
    let new = ll_session_new(1);
    assert_ne!(new, id);
    assert_eq!(ll_poll(id), Failure::Session as u32);
    assert_eq!(ll_session_drop(new), 0);
}
