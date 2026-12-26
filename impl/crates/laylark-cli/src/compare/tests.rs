use super::*;
use laylark_diag::{Diagnostic, RootId, codes};
use laylark_geom::GeomError;

#[test]
fn geometry_uses_the_input_offset_only_for_unlocated_diagnostics() {
    let files = Files::default();
    let left = VPath::new(RootId(0), "left.gds").unwrap();
    let right = VPath::new(RootId(1), "right.gds").unwrap();
    let base = Diagnostic::error(codes::E6_4, "bad boundary");
    for (d, side, expected, offset) in [
        (base.clone(), Side::Left, "left.gds", 37),
        (base.clone(), Side::Right, "right.gds", 37),
        (base.at(Loc::binary(left.clone(), 12)), Side::Right, "left.gds", 12),
    ] {
        let error = CompareError::Geometry {
            structure: Box::from(&b"TOP"[..]),
            input: Some((side, 37)),
            source: GeomError::Diagnostic(Box::new(d)),
        };
        let mut out = Vec::new();
        let result = Err(files.failure(error, &left, &right));
        let code = Sink::new(true, &mut out, &mut std::io::sink()).finish(result).unwrap();
        assert_eq!(code, ExitCode::Invalid);
        let json = String::from_utf8(out).unwrap();
        assert!(json.contains(&format!(r#""file":"{expected}""#)), "{json}");
        assert!(json.contains(&format!(r#""offset":{offset}"#)), "{json}");
    }
}
