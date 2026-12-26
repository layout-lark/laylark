use super::*;

fn start(s: &Scene, id: u32) {
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    assert_eq!(send(id, s.render.as_bytes(), None), 0);
    for _ in 0..6 {
        assert_eq!(ll_poll(id), 0);
        if request::op(&message()).unwrap() == "need" {
            return;
        }
    }
    panic!("expected a cold pull");
}

#[test]
fn pending_cancellation_stale_tickets_and_owner_drop() {
    let s = fixture();
    let id = ll_session_new(HIGH);
    start(&s, id);
    assert_eq!(send(id, &s.header, Some(1)), 0);
    assert_eq!(ll_poll(id), 0);
    let cancel = br#"{"op":"cancel","revision":"1","view":"1","request":"91","tx_id":"83"}"#;
    assert_eq!(send(id, cancel, None), 0);
    assert_eq!(request::op(&message()).unwrap(), "run:cancelled");
    check_idle(id);
    assert_eq!(send(id, s.render.as_bytes(), None), Failure::Stale as u32);
    assert_eq!(send(id, br#"{"op":"invalidate"}"#, None), 0);
    assert_eq!(send(id, s.render.as_bytes(), None), Failure::Stale as u32);
    assert_eq!(ll_session_drop(id), 0);
    let next = ll_session_new(HIGH);
    start(&s, next);
    assert_eq!(ll_feed(id, 1, 0, 0), Failure::Session as u32);
    assert_eq!(send(next, &s.header, Some(1)), 0);
    assert_eq!(ll_poll(next), 0);
    assert_eq!(send(next, &s.page, Some(2)), 0);
    let p = ll_alloc(32);
    assert_eq!(ll_session_drop(next), 0);
    assert_eq!(ll_dealloc(p, 32), Failure::Buffer as u32);
}

#[test]
fn pressure_and_immutable_ceiling() {
    let id = ll_session_new(1024);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    for (limit, kernel, status) in
        [(1025, 0, Failure::Invalid as u32), (512, 513, Failure::Abort as u32), (1024, 0, 0)]
    {
        let j = format!(
            r#"{{"op":"budget","limit":"{limit}","kernel":"{kernel}","evaluator":"0","serial_minimum":"0","cpu":"0","gpu":"0","credit":"1000"}}"#
        );
        assert_eq!(send(id, j.as_bytes(), None), status);
    }
    let s = fixture();
    assert_eq!(send(id, s.render.as_bytes(), None), 0);
    for _ in 0..2 {
        assert_eq!(ll_poll(id), 0);
    }
    assert_eq!(send(id, &s.header, Some(1)), Failure::Reduce as u32);
    check_idle(id);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn receive_binary_then_release_completed_batch() {
    let s = fixture();
    let t = native(&s, LOW, 300);
    let id = ll_session_new(LOW);
    assert_eq!(send(id, OPEN.as_bytes(), None), 0);
    let mut wire = t.wire.as_slice();
    let take = |w: &mut &[u8]| {
        let n = u32::from_le_bytes(w[..4].try_into().unwrap());
        *w = &w[4..];
        usize::try_from(n).unwrap()
    };
    while !wire.is_empty() {
        let n = take(&mut wire);
        let (json, more) = wire.split_at(n);
        wire = more;
        let m = take(&mut wire);
        let (frame, more) = wire.split_at(m);
        wire = more;
        if request::op(&Json::parse(std::str::from_utf8(json).unwrap()).unwrap()).unwrap()
            == "report"
        {
            continue;
        }
        let (n, m) = (n.try_into().unwrap(), m.try_into().unwrap());
        let a = ll_alloc(n);
        let b = ll_alloc(m);
        buffers::write(a, json);
        if m != 0 {
            buffers::write(b, frame);
        }
        assert_eq!(ll_request(id, a, n, b, m), 0);
        assert_eq!(ll_dealloc(a, n), 0);
        assert_eq!(ll_dealloc(b, m), 0);
    }
    assert_eq!(request::field(&message(), "count").unwrap(), &Json::String("5".into()));
    check_idle(id);
    assert_eq!(ll_session_drop(id), 0);
}

#[test]
fn successive_cacheable_pages_fit_exact_credit_and_release() {
    let s = fixture();
    let id = ll_session_new(LOW);
    assert_eq!(send(id, OPEN.replace("100000", "300").as_bytes(), None), 0);
    assert_eq!(
        send(id, br#"{"op":"pick","revision":"1","view":"1","request":"1","group":0}"#, None),
        Failure::Invalid as u32
    );
    let mut last_ticket = 0;
    for i in 1..=3 {
        let mut j = Json::parse(&s.render).unwrap();
        let Json::Object(fields) = &mut j else { panic!() };
        let Json::Object(begin) = fields.get_mut("begin").unwrap() else { panic!() };
        for k in ["request", "tx_id"] {
            begin.insert(k.into(), Json::String(i.to_string()));
        }
        assert_eq!(send(id, j.encode().unwrap().as_bytes(), None), 0);
        let mut bytes = 0u64;
        let mut pulls = 0;
        for _ in 0..100 {
            let j = message();
            match request::op(&j).unwrap() {
                "need" => {
                    let ticket: u32 =
                        request::small(request::field(&j, "ticket").unwrap()).unwrap();
                    assert!(ticket > last_ticket);
                    last_ticket = ticket;
                    let page = request::field(&j, "kind").unwrap() == &Json::String("page".into());
                    assert_eq!(send(id, if page { &s.page } else { &s.header }, Some(ticket)), 0);
                    pulls += 1;
                    continue;
                }
                "tx_begin" => {
                    assert_eq!(request::field(&j, "step").unwrap(), &Json::Number("4".into()))
                }
                "frame" => bytes += ll_binary_len() as u64,
                "tx_commit" => break,
                _ => (),
            }
            assert_eq!(ll_poll(id), 0);
        }
        assert_eq!(request::op(&message()).unwrap(), "tx_commit");
        assert_eq!(bytes, 300);
        assert!(pulls >= 2);
        check_idle(id);
    }
    assert_eq!(ll_session_drop(id), 0);
}
