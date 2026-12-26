//! Deterministic scale checks, and opt-in release workloads for the external profile driver.

use std::convert::Infallible;
use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_syntax::{FILE_MARKER, Limits, ParseOptions, Source, parse, parse_cst};

#[derive(Clone, Copy, Debug)]
enum Shape {
    S3,
    Flat,
    Nested,
    LongLine,
    Comments,
}

impl Shape {
    fn try_input(self, size: usize) -> Option<String> {
        if matches!(self, Self::S3) {
            return try_s3_input(750_000 * size);
        }
        let mut text = format!("{FILE_MARKER}\n");
        match self {
            Self::S3 => unreachable!(),
            Self::Flat => {
                text.push_str("values = [");
                text.push_str(&"1, ".repeat(40_000 * size));
                text.push_str("]\n");
            }
            Self::Nested => {
                let depth = 16 * size;
                let line = format!("x = {}1{}\n", "[".repeat(depth), "]".repeat(depth));
                text.push_str(&line.repeat(2_000));
            }
            Self::LongLine => {
                text.push_str("payload = \"");
                text.push_str(&"material".repeat(90_000 * size));
                text.push_str("\"\n");
            }
            Self::Comments => {
                text.push_str(
                    &"# leading comment for the next line\nx = 1  # trailing comment\n\n"
                        .repeat(5_000 * size),
                );
            }
        }
        Some(text)
    }
}

fn try_s3_input(target: usize) -> Option<String> {
    let fixture = laylark_testkit::try_read_bytes("impl/tools/difftest/drivers/syntax/s3.bin")?;
    let mut input = fixture.strip_prefix(b"W14S3\0\x01").unwrap();
    let mut groups = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    while !input.is_empty() {
        let name = field(&mut input);
        let source = field(&mut input);
        let result = field(&mut input);
        let Some(group) = [b"tests/".as_slice(), b"docs_marker/", b"examples/", b"gen/"]
            .iter()
            .position(|prefix| name.starts_with(prefix))
        else {
            continue;
        };
        if result.starts_with(b"OK ") {
            let source = std::str::from_utf8(source).unwrap();
            if source.contains("package(") || source.contains("load(") {
                continue;
            }
            if let Some((_, body)) = source.split_once("from __future__ import laylark_1_0\n") {
                groups[group].push(body);
            }
        }
    }
    let marker = format!("{FILE_MARKER}\n");
    let mut text = String::with_capacity(target + 4096);
    text.push_str(&marker);
    for body in groups.into_iter().flatten().cycle() {
        text.push_str(body);
        if text.len() >= target {
            break;
        }
    }
    assert!(text.len() >= target);
    Some(text)
}

fn field<'a>(input: &mut &'a [u8]) -> &'a [u8] {
    let (size, rest) = input.split_at(4);
    let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    let (field, rest) = rest.split_at(size);
    *input = rest;
    field
}

fn source(raw: impl AsRef<[u8]>) -> Source {
    let path = VPath::new(RootId(0), "scale.lyk").unwrap();
    Source::new(path, Arc::from(raw.as_ref()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Measurement {
    bytes: usize,
    tokens: usize,
    nodes: usize,
    edges: usize,
    arena: usize,
    expressions: usize,
}

fn try_measure(shape: Shape, size: usize) -> Option<Measurement> {
    Some(parse_roundtrip(&source(shape.try_input(size)?), shape, size))
}

fn parse_roundtrip(input: &Source, shape: Shape, size: usize) -> Measurement {
    let options =
        ParseOptions { limits: Limits { tokens: Limits::MAX_TOKENS, ..Limits::default() } };
    let file = parse(input.clone(), &options);
    assert!(file.diagnostic.is_none(), "{shape:?} x{size}: {:?}", file.diagnostic);
    let cst = file.cst.as_ref().unwrap();
    let raw = file.source.bytes();
    let mut at = 0;
    cst.write_original(|chunk| {
        assert_eq!(chunk, &raw[at..at + chunk.len()]);
        at += chunk.len();
        Ok::<_, Infallible>(())
    })
    .unwrap();
    assert_eq!(at, raw.len());
    let storage = cst.storage();
    assert_eq!(storage.child_entries + 1, storage.tokens + storage.nodes);
    Measurement {
        bytes: raw.len(),
        tokens: storage.tokens,
        nodes: storage.nodes,
        edges: storage.child_entries,
        arena: storage.arena_bytes,
        expressions: file.ast.as_ref().unwrap().expressions().len(),
    }
}

#[test]
fn arena_storage_scales_and_nesting_aborts_with_the_source() -> std::io::Result<()> {
    let mut results = Vec::new();
    for shape in [Shape::S3, Shape::Flat, Shape::Nested, Shape::LongLine, Shape::Comments] {
        let (Some(small), Some(large)) = (try_measure(shape, 2), try_measure(shape, 4)) else {
            continue;
        };
        assert!(large.bytes > small.bytes);
        let bounded = |small: usize, large: usize| {
            assert!(large <= small * 3, "{shape:?}: {small} -> {large}");
        };
        bounded(small.tokens, large.tokens);
        bounded(small.nodes, large.nodes);
        bounded(small.edges, large.edges);
        bounded(small.expressions, large.expressions);
        bounded(small.arena, large.arena);
        results.push((shape, small.arena, large.arena));
    }
    let nested = "[".repeat(4096);
    let raw = format!("{FILE_MARKER}\nx = {nested}");
    let error = parse_cst(source(&raw), Limits::default()).unwrap_err();
    assert_eq!(error.source.bytes(), raw.as_bytes());
    assert_eq!(error.diagnostic.code.as_str(), "limit:syntax-nesting");
    laylark_testkit::record_equal!("syntax/scale-arenas", format!("{results:?}").as_bytes())
}

fn profile(shape: Shape, size: usize) {
    const PASSES: usize = 8;
    let input = source(shape.try_input(size).expect("missing s3.bin fixture for S3 profile"));
    let got = parse_roundtrip(&input, shape, size);
    for _ in 1..PASSES {
        assert_eq!(got, parse_roundtrip(&input, shape, size));
    }
    let stats = format!(
        "{} {} {} {} {} {} {PASSES}\n",
        got.bytes, got.tokens, got.nodes, got.edges, got.arena, got.expressions,
    );
    laylark_testkit::record_equal!("profile/stats", stats.as_bytes()).unwrap();
}

macro_rules! profiles {
    ($( $case:ident, $shape:ident, $size:literal; )+) => {$(
        #[test]
        #[ignore = "run the external profile driver in release mode"]
        fn $case() {
            profile(Shape::$shape, $size);
        }
    )+};
}

profiles! {
    s3_1, S3, 1;
    s3_2, S3, 2;
    s3_4, S3, 4;
    flat_1, Flat, 1;
    flat_2, Flat, 2;
    flat_4, Flat, 4;
    nested_1, Nested, 1;
    nested_2, Nested, 2;
    nested_4, Nested, 4;
    long_line_1, LongLine, 1;
    long_line_2, LongLine, 2;
    long_line_4, LongLine, 4;
    comments_1, Comments, 1;
    comments_2, Comments, 2;
    comments_4, Comments, 4;
}
