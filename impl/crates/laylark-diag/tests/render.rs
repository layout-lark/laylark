//! The two renderings on fixed diagnostics: exact text and JSON, recorded for the native and
//! WebAssembly comparison.

use laylark_diag::render::{self, Sources};
use laylark_diag::{
    Context, Diagnostic, Exact, Frame, LineIndex, Loc, OtherCode, PlacementStep, RootId, Span,
    TextLoc, VPath, codes,
};

const TOP: &str = "from __future__ import laylark_0_1\n\n@cell(name=\"top\", tech=T)\ndef top():\n\tplace(box((1/2, 0), (3/2, 2)), M1)\n";

struct Files;

impl Sources for Files {
    fn display(&self, path: &VPath) -> String {
        path.rel().to_string()
    }
    fn text(&self, path: &VPath) -> Option<&str> {
        (path.rel() == "top.lyk").then_some(TOP)
    }
}

fn top() -> VPath {
    VPath::new(RootId(0), "top.lyk").unwrap()
}

fn loc_of(needle: &str, len: usize) -> Loc {
    let start = TOP.find(needle).unwrap();
    let span =
        Span { start: u32::try_from(start).unwrap(), end: u32::try_from(start + len).unwrap() };
    TextLoc::of(top(), TOP, &LineIndex::new(TOP), span).into()
}

/// An `E8-1` with the extra fields 20.2.2 item 4 requires, in a generation.
fn off_grid() -> Diagnostic {
    let half = Exact::new("1", "2", "1/2").unwrap();
    Diagnostic::error(codes::E8_1, "coordinate off grid at placement")
        .at(loc_of("place(", 34))
        .with_extra("off_grid_count", 2)
        .with_extra(
            "smallest",
            laylark_diag::Value::List(vec![half.into(), "xmin".into(), 0.into()]),
        )
        .with_context(Context::Generation(vec![
            Frame::new("entry main", None),
            Frame::new("top", Some(loc_of("def top", 7))),
        ]))
}

fn placed() -> Diagnostic {
    Diagnostic::error(codes::E11_1, "same name \"cell\", different content")
        .at(Loc::File(VPath::new(RootId(0), "out.gds").unwrap()))
        .with_context(Context::placement(
            "TOP",
            vec![PlacementStep::new(loc_of("place(", 5), 3, Some((1, 0)), "cell")],
        ))
        .with_related(loc_of("def top", 7), "first generated here")
}

#[test]
fn text_rendering() {
    let text = render::to_text(&off_grid(), &Files);
    let want = "\
error[E8-1]: coordinate off grid at placement
  --> top.lyk:5:2
  |
5 |     place(box((1/2, 0), (3/2, 2)), M1)
  |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   = off_grid_count: 2
   = smallest: [1/2, xmin, 0]
   = generation call stack:
       entry main
       top (top.lyk:4:1)
     placement path: not applicable
";
    assert_eq!(text, want);
    laylark_testkit::record_equal!("render/off-grid.txt", text.as_bytes()).unwrap();
}

#[test]
fn text_rendering_uses_the_supplied_line_index() {
    struct CachedFiles {
        index: LineIndex,
        requested: std::cell::Cell<bool>,
    }

    impl Sources for CachedFiles {
        fn display(&self, path: &VPath) -> String {
            Files.display(path)
        }

        fn text(&self, path: &VPath) -> Option<&str> {
            Files.text(path)
        }

        fn line_index(&self, path: &VPath) -> Option<&LineIndex> {
            assert_eq!(path, &top());
            self.requested.set(true);
            Some(&self.index)
        }
    }

    let cached = CachedFiles { index: LineIndex::new(TOP), requested: false.into() };
    let diagnostic = off_grid();
    assert_eq!(render::to_text(&diagnostic, &cached), render::to_text(&diagnostic, &Files));
    assert!(cached.requested.get());
}

#[test]
fn json_rendering() {
    let json = render::to_json(&off_grid(), &Files);
    let want = concat!(
        r#"{"kind":"error","code":"E8-1","message":"coordinate off grid at placement","#,
        r#""loc":{"type":"text","file":"top.lyk","root":0,"rel":"top.lyk","line":5,"col":2,"end_line":5,"end_col":36,"start_byte":74,"end_byte":108},"#,
        r#""context":{"kind":"generation","stack":[{"name":"entry main","loc":null},"#,
        r#"{"name":"top","loc":{"type":"text","file":"top.lyk","root":0,"rel":"top.lyk","line":4,"col":1,"end_line":4,"end_col":8,"start_byte":62,"end_byte":69}}],"placement_path":"not_applicable"},"#,
        r#""extra":{"off_grid_count":2,"smallest":[{"num":"1","den":"2","text":"1/2"},"xmin",0]},"#,
        r#""suggestion":null,"related":[]}"#
    );
    assert_eq!(json, want);
    let placed = render::to_json(&placed(), &Files);
    assert!(
        placed.contains(r#""context":{"kind":"placement","root":"TOP","placement_path":[{"loc":"#)
    );
    assert!(placed.contains(r#""seq":3,"element":[1,0],"structure":"cell"}]}"#));
    assert!(placed.contains(r#""message":"same name \"cell\", different content""#));
    laylark_testkit::record_equal!("render/off-grid.json", json.as_bytes()).unwrap();
    laylark_testkit::record_equal!("render/placed.json", placed.as_bytes()).unwrap();
}

#[test]
fn other_kinds_render_their_codes() {
    let abort =
        Diagnostic::resource_abort(OtherCode::new("limit:steps").unwrap(), "too many steps");
    assert!(
        render::to_text(&abort, &Files)
            .starts_with("resource abort[limit:steps]: too many steps\n")
    );
    let abort = abort
        .at(Loc::binary(top(), u64::MAX))
        .with_context(Context::placement(
            "TOP",
            vec![PlacementStep::new(loc_of("place(", 5), u64::MAX, None, "cell")],
        ))
        .with_extra("steps", Exact::new(u64::MAX.to_string(), "1", u64::MAX.to_string()).unwrap());
    let json = render::to_json(&abort, &Files);
    assert!(json.starts_with(r#"{"kind":"resource_abort","code":"limit:steps","#));
    assert!(json.contains(r#""offset":18446744073709551615}"#));
    assert!(json.contains(r#""seq":18446744073709551615,"#));
    assert!(json.contains(
        r#""steps":{"num":"18446744073709551615","den":"1","text":"18446744073709551615"}"#
    ));
    let json = render::to_json(&Diagnostic::cancelled(), &render::PlainSources);
    assert_eq!(
        json,
        r#"{"kind":"cancelled","code":"run:cancelled","message":"cancelled","loc":null,"context":null,"extra":{},"suggestion":null,"related":[]}"#
    );
}

#[test]
fn json_strings_are_escaped() {
    let mut out = String::new();
    render::string(&mut out, "a\"b\\c\nd\u{1}é");
    assert_eq!(out, r#""a\"b\\c\nd\u0001é""#);
}
