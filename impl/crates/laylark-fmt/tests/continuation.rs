use std::sync::Arc;

use laylark_diag::{RootId, VPath};
use laylark_fmt::{FormatError, FormatOptions, format_source};
use laylark_syntax::{FILE_MARKER_V2, ParseOptions, Source, parse_v2};

fn checked(text: &str) -> Source {
    let input =
        Source::new(VPath::new(RootId(0), "lines.lyk").unwrap(), Arc::from(text.as_bytes()));
    let file = parse_v2(input.clone(), &ParseOptions::default());
    assert!(file.module().is_some(), "{text:?}: {:?}", file.diagnostic);
    input
}

fn cases(bodies: &[&str], verify: impl Fn(&Source, &str, FormatOptions)) -> String {
    let mut record = String::new();
    for line_width in [None, Some(12)] {
        let options = FormatOptions { line_width, ..FormatOptions::default() };
        for body in bodies {
            let input = checked(&format!("{FILE_MARKER_V2}\n{body}"));
            let output = format_source(&input, &options).unwrap();
            assert_eq!(format_source(&checked(&output), &options).unwrap(), output);
            verify(&input, &output, options);
            record.push_str(&output);
        }
    }
    record
}

#[test]
fn terminal_continuation_needs_two_budgeted_breaks() -> std::io::Result<()> {
    let record = cases(&["x=1\\\n\n", "x=1\\\r\n\r\n\r\n"], |input, output, mut options| {
        assert!(output.ends_with("x = 1 \\\n\n"));
        options.max_output_bytes = output.len() as u64;
        assert_eq!(format_source(input, &options).unwrap(), output);
        options.max_output_bytes -= 1;
        assert!(matches!(format_source(input, &options), Err(FormatError::OutputLimit { .. })));
        options.max_output_bytes += 1;
        let parsed = parse_v2(checked(output), &ParseOptions::default());
        options.limits.tokens = u32::try_from(parsed.cst.unwrap().tokens().len()).unwrap();
        assert_eq!(format_source(input, &options).unwrap(), output);
        options.limits.tokens -= 1;
        assert!(matches!(format_source(input, &options), Err(FormatError::TokenLimit)));
    });
    laylark_testkit::record_equal!("continuation/end", record.as_bytes())
}

#[test]
fn blank_and_comment_lines_end_continuation_indent() -> std::io::Result<()> {
    let record =
        cases(&["\\\n# hi\nx=1\n", "\\\n\nx=1\n", "\\\n  \n# hi\nx=1\n"], |_, output, _| {
            assert!(output.ends_with("\nx = 1\n"))
        });
    laylark_testkit::record_equal!("continuation/indent", record.as_bytes())
}

#[test]
fn section_spacing_cannot_split_a_continuation() -> std::io::Result<()> {
    let record = cases(
        &[
            "\\\ndef f():\n pass\n",
            "\\\npackage(name='p', version='1')\n",
            "\\\n\\\ndef f():\n pass\n",
        ],
        |_, output, _| assert!(!output.contains("\\\n\n")),
    );
    laylark_testkit::record_equal!("continuation/section", record.as_bytes())
}
