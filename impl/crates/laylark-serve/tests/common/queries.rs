//! Same assertions through the loopback socket and the polled ABI.
use laylark_record::sidecar::Json;

pub(super) const DESIGN: &str = r#"from __future__ import laylark_0_2
A=layer(1,0)
class T(BaseTech):
    dbu=nm
    grid=nm
    def render_pin(self,p):
        place(p.shape,layer=p.layer)
@cell(name="leaf",tech=T)
def leaf(w:int):
    value=w+1
    for i in range(2):
        place(box((0,0),(w,3)),x=i*5,layer=A)
    place(pin("P",layer=A,shape=box((10,0),(12,2))))
@cell(name="top",tech=T)
def top():
    place(leaf(2),x=10)
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(top())
"#;

pub(super) const IMPORT: &str = r#"from __future__ import laylark_0_2
class T(BaseTech):
    dbu=nm
    grid=nm
@cell(name="wrapper",tech=T)
def wrapper():
    place(gds_file("a.gds",prefix="X_",layers={(1,0):layer(1,0)}))
@entry(tech=T,dbu=nm,grid=nm)
def main():
    place(wrapper())
"#;

pub(super) fn dense(ending: &str) -> String {
    DESIGN
        .replace(
            "    place(leaf(2),x=10)",
            "    v=leaf(2)\n    for j in range(300):\n        place(v,x=j*20)",
        )
        .replace('\n', ending)
}

pub(super) fn regressions(rev: u64, bytes: &[u8], mut send: impl FnMut(&str, u16) -> String) {
    let side = laylark_record::sidecar::Sidecar::open(&bytes, bytes.len() as u64).unwrap();
    let exhausted = 1 + side.blocks().len();
    let ask = |id: u64, fields: &str| {
        format!(r#"{{"revision":"{rev}","view":"1","request":"{id}","group":0,{fields}}}"#)
    };
    let limited = send(&ask(1, &format!(r#""op":"exact","node":1,"work":"{exhausted}""#)), 200);
    assert!(
        limited.contains(r#""reason":"reduce""#) && !limited.contains("structure"),
        "{limited}"
    );
    for (id, line, status) in [(2, 12, "hit"), (3, 1, "unexecuted")] {
        let r = send(
            &ask(
                id,
                &format!(
                    r#""op":"search","tier":"resident","file":"workspace/main.lyk","lines":[{line},{}],"limit":10,"offset":"0""#,
                    line + 1
                ),
            ),
            200,
        );
        assert!(r.contains(&format!(r#""status":"{status}""#)), "{r}");
    }
    let source = r#""op":"source","tier":"default","node":2,"ordinal":"0""#;
    let row = send(&ask(4, source), 200);
    assert!(row.contains(r#""line":12,"#), "{row}");
    for bad in [
        source.replace(r#""0""#, r#""99""#),
        source.replace("2", "999"),
        format!(r#"{source},"root":99,"path":[]"#),
        format!(r#"{source},"root":0,"path":[]"#),
        format!(r#"{source},"cold":"1""#),
    ] {
        send(&ask(6, &bad), 400);
        send(&ask(u64::MAX, &bad), 400);
    }
    send(&ask(6, source).replace(r#""group":0"#, r#""group":1"#), 400);
    let tx = ask(
        6,
        r#""op":"tx_begin","tx_id":"1","target":"vectors","kinds":15,"expected":null,"step":1,"covered_box":["0","0","32","32"],"layer":[3,1]"#,
    );
    send(&tx, 200);
}

pub(super) fn check(revision: u64, mut send: impl FnMut(&str, u16) -> String) {
    let request = |id: u64, fields: &str| {
        format!(r#"{{"revision":"{revision}","view":"1","group":0,"request":"{id}",{fields}}}"#)
    };
    let exact = r#""op":"exact","node":2,"ordinal":"0""#;
    let boundary = r#""op":"pick","root":1,"window":["11000","1","11000","1"],"layers":[[1,0]],"mode":"through","limit":4,"max_depth":8,"path_scratch":"1048576""#;
    for invalid in ["-1", "4294967296", "true", r#""1""#] {
        send(&request(1, &format!(r#"{boundary},"stop_depth":{invalid}"#)), 400);
    }
    let valid = request(1, exact);
    send(&valid.replace(r#""view":"1""#, r#""view":"2""#), 409);
    send(&valid.replace(&format!(r#""revision":"{revision}""#), r#""revision":"0""#), 409);
    send(&valid.replace(r#""ordinal":"0""#, r#""ordinal":"00""#), 400);
    send(&valid.replace(r#""ordinal":"0""#, r#""ordinal":0"#), 400);
    send(&request(0, exact), 400);
    let result = send(&valid, 200);
    for field in [
        r#""area":"6000000""#,
        r#""width":"2000""#,
        r#""height":"3000""#,
        r#""formals":["w"]"#,
        r#""points":[[0, 0],[2000, 3000]]"#,
    ] {
        assert!(result.contains(field), "{field} in {result}");
    }
    send(&valid, 409);
    let mut id = 1;
    let mut ask = |fields: &str| {
        id += 1;
        let reply = send(&request(id, fields), 200);
        let Json::Object(m) = Json::parse(&reply).unwrap() else { panic!() };
        for (k, n) in [("request", id), ("view", 1), ("revision", revision)] {
            assert_eq!(m[k], Json::String(n.to_string()));
        }
        reply
    };
    for (depth, kind) in [("0", "inst"), ("1", "inst"), ("2", "el"), ("null", "el")] {
        let reply = ask(&format!(r#"{boundary},"stop_depth":{depth}"#));
        assert!(
            reply.contains(r#""stage":"exact""#) && reply.contains(&format!(r#""kind":"{kind}""#)),
            "{reply}"
        );
        assert_eq!(reply.contains(r#""path":[]"#), depth == "0");
    }
    for (mode, kind) in [("level", "inst"), ("through", "el")] {
        for window in [r#""11000","1","11000","1""#, r#""9000","-1","13000","4""#] {
            let r = ask(&format!(
                r#""op":"pick","root":1,"window":[{window}],"layers":[[1,0]],"mode":"{mode}","limit":4,"max_depth":8,"work":"100000","path_scratch":"1048576""#
            ));
            assert!(
                r.contains(r#""stage":"exact""#)
                    && r.contains(&format!(r#""kind":"{kind}""#))
                    && r.contains(r#""kind":"SREF""#),
                "{r}"
            );
        }
    }
    let r = ask(r#""op":"source","tier":"resident","node":2,"ordinal":"0""#);
    assert!(r.contains(r#""statements":["#) && r.contains(r#""file":"main.lyk""#), "{r}");
    let r = ask(
        r#""op":"source","tier":"default","node":2,"ordinal":"2","root":0,"path":[{"kind":"SREF","owner":1,"child":2,"element":"0","place_seq":"0","flatten_copy":null}]"#,
    );
    assert!(
        r.contains(r#""kind":"pin""#)
            && r.contains(r#""pin_name":{"utf8":"P"}"#)
            && r.contains(r#""render_source":{"root":"workspace""#),
        "{r}"
    );
    let r = ask(r#""op":"source","tier":"complete","node":2,"ordinal":"1","cold":"2""#);
    assert!(r.contains(r#""iteration":"1""#) && r.contains(r#""kind":"place""#), "{r}");
    for (line, status, kind) in [
        (8, "hit", "definition"),
        (10, "empty_emitted", "executed"),
        (12, "hit", "elements"),
        (14, "hit", "root"),
        (20, "unexecuted", ""),
    ] {
        let r = ask(&format!(
            r#""op":"search","file":"workspace/main.lyk","lines":[{line},{}],"offset":"0","limit":10,"tier":"default""#,
            line + 1
        ));
        assert!(r.contains(&format!(r#""status":"{status}""#)) && r.contains(kind), "{line} {r}");
    }
    let r = ask(
        r#""op":"search","file":"workspace/missing.lyk","lines":[1,2],"offset":"0","limit":1,"tier":"resident""#,
    );
    assert!(r.contains("unavailable") && !r.contains("hits"));
    let r = ask(
        r#""op":"search","file":"workspace/main.lyk","bytes":["0","999"],"offset":"0","limit":1,"tier":"resident""#,
    );
    assert!(r.contains(r#""next":"1""#), "{r}");
    let r = ask(r#""op":"exact","node":2,"ordinal":"0","work":"1""#);
    assert!(r.contains("unavailable") && !r.contains("element"));
    let r = ask(r#""op":"exact","node":2"#);
    assert!(r.contains(r#""element":null"#) && r.contains(r#""formals":["w"]"#));
    let r = ask(
        r#""op":"pick","root":1,"window":["0","0","1","1"],"layers":[[1,0]],"mode":"through","limit":4294967295,"max_depth":8,"path_scratch":"65536""#,
    );
    assert!(r.contains("unavailable") && !r.contains("hits"));
}

pub(super) fn external(revision: u64, mut send: impl FnMut(&str, u16) -> String) {
    let result = send(
        &format!(
            r#"{{"op":"source","revision":"{revision}","view":"1","group":0,"request":"100","node":3,"ordinal":"0","tier":"default","cold":null}}"#
        ),
        200,
    );
    assert!(
        result.contains(r#""kind":"external""#)
            && result.contains(r#""original_strname":{"utf8":"leaf"}"#)
            && result.contains("a.gds"),
        "{result}"
    );
}
