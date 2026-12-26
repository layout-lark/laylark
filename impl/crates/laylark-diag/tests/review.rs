//! Rendering fixtures only. The evaluator owns event collection and cache replay.

use laylark_diag::render::{self, Sources};
use laylark_diag::{
    Context, Diagnostic, Exact, Frame, LineIndex, Loc, OtherCode, RootId, Span, TextLoc, VPath,
    codes, sort,
};

struct File(&'static str);

impl Sources for File {
    fn display(&self, path: &VPath) -> String {
        path.rel().to_owned()
    }

    fn text(&self, _: &VPath) -> Option<&str> {
        Some(self.0)
    }
}

impl File {
    fn at(&self, needle: &str) -> Loc {
        let start = self.0.find(needle).unwrap();
        let span = Span {
            start: u32::try_from(start).unwrap(),
            end: u32::try_from(start + needle.len()).unwrap(),
        };
        let path = VPath::new(RootId(0), "review.lyk").unwrap();
        TextLoc::of(path, self.0, &LineIndex::new(self.0), span).into()
    }
}

#[test]
fn effective_bindings_and_inherited_conflict() {
    let file = File(
        "class A:\n    def m(self, x): pass\nclass B:\n    def m(self, y): pass\nclass C(A, B): pass\nC.m = other\n",
    );
    let error = Diagnostic::error(codes::E3_13, "incompatible method m")
        .with_context(Context::ModuleLoad(vec![Frame::new("review.lyk", None)]));
    let direct = error.clone().at(file.at("C.m")).with_related(file.at("def m(self, x)"), "A.m");
    let inherited = error
        .at(file.at("class C"))
        .with_related(file.at("def m(self, x)"), "A.m")
        .with_related(file.at("def m(self, y)"), "B.m");
    let mut output = String::new();
    for (d, primary, notes) in [(direct, "6:1", 1), (inherited, "5:1", 2)] {
        let text = render::to_text(&d, &file);
        let json = render::to_json(&d, &file);
        assert!(text.starts_with(&format!(
            "error[E3-13]: incompatible method m\n  --> review.lyk:{primary}\n"
        )));
        assert!(text.contains("note: review.lyk:2:5: A.m"));
        assert_eq!(text.contains("note: review.lyk:4:5: B.m"), notes == 2);
        assert!(json.contains(r#""kind":"module_load""#));
        assert_eq!(json.matches(r#""note":"#).count(), notes);
        output.push_str(&text);
        output.push_str(&json);
        output.push('\n');
    }
    laylark_testkit::record_equal!("render/override", output.as_bytes()).unwrap();
}

#[test]
fn runtime_stream_and_location_view_are_distinct() {
    let file = File(
        "def update():\n    set_bbox(b)\n    return int(4.0)\nset_bbox(a)\nupdate()\nupdate()\n",
    );
    let bbox = |previous| {
        Diagnostic::warning(OtherCode::BBOX_REDEFINED, "bounding box redefined")
            .at(file.at("set_bbox(b)"))
            .with_related(file.at(previous), "previous declaration")
    };
    let cast = Diagnostic::warning(OtherCode::INT_FROM_NUM, "integer-valued num converted to int")
        .at(file.at("int(4.0)"))
        .with_extra("value", Exact::new("4", "1", "4").unwrap())
        .with_suggestion("use floor, ceil or round");
    let events = [bbox("set_bbox(a)"), cast.clone(), bbox("set_bbox(b)"), cast];
    let mut by_location = events.clone();
    sort(&mut by_location);
    assert_eq!(by_location[1].code, OtherCode::BBOX_REDEFINED.into());
    let mut text = String::new();
    let mut json = String::new();
    for d in &events {
        text.push_str(&render::to_text(d, &file));
        json.push_str(&render::to_json(d, &file));
        json.push('\n');
    }
    assert_eq!(
        text.lines().filter(|s| s.starts_with("warning[")).collect::<Vec<_>>(),
        [
            "warning[warning:bbox-redefined]: bounding box redefined",
            "warning[warning:int-from-num]: integer-valued num converted to int",
            "warning[warning:bbox-redefined]: bounding box redefined",
            "warning[warning:int-from-num]: integer-valued num converted to int",
        ]
    );
    assert!(text.contains("note: review.lyk:4:1: previous declaration"));
    assert!(text.contains("note: review.lyk:2:5: previous declaration"));
    assert_eq!(text.matches("help: use floor, ceil or round").count(), 2);
    assert_eq!(text.matches("--> review.lyk:3:12").count(), 2);
    assert_eq!(json.matches(r#""kind":"warning","code":"warning:bbox-redefined""#).count(), 2);
    assert_eq!(json.matches(r#""kind":"warning","code":"warning:int-from-num""#).count(), 2);
    assert_eq!(json.matches(r#""value":{"num":"4","den":"1","text":"4"}"#).count(), 2);
    laylark_testkit::record_equal!("render/runtime.txt", text.as_bytes()).unwrap();
    laylark_testkit::record_equal!("render/runtime.jsonl", json.as_bytes()).unwrap();
}
