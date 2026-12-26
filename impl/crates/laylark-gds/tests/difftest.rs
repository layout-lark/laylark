//! Compare the reader to the Python record table (spec 10 and 19.3.2).

use std::fmt::{self, Write};

use laylark_gds::{
    GdsError,
    reader::{Event, Input, Reader, Scope},
};
use laylark_testkit::{read_text, record_equal, try_read_text};

#[path = "support/corpus.rs"]
mod corpus;
#[path = "support/roundtrip.rs"]
mod roundtrip;

fn table(input: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let mut reader = Reader::new(Input::Slice(input), Scope::Library, roundtrip::LIMITS);
    let mut out = String::from("{\"records\":[");
    let mut separator = "";
    loop {
        match reader.next_event() {
            Ok(Some(Event::Record { record, .. })) => {
                write!(
                    out,
                    "{separator}{{\"offset\":\"{}\",\"length\":{},\"code\":{},\"data_type\":{},\"payload_hex\":\"",
                    record.offset(),
                    record.bytes().len(),
                    record.code(),
                    record.data_type_code()
                )?;
                write_hex(&mut out, record.payload())?;
                out.push_str("\"}");
                separator = ",";
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(GdsError::Invalid { code, offset, .. }) => {
                let offset = offset.map_or_else(|| "null".into(), |at| format!("\"{at}\""));
                return Ok(format!("{{\"code\":\"{code}\",\"offset\":{offset}}}"));
            }
            Err(err) => return Err(err.into()),
        }
    }
    out.push_str("]}");
    Ok(out)
}

fn write_hex(out: &mut String, bytes: &[u8]) -> fmt::Result {
    for byte in bytes {
        write!(out, "{byte:02x}")?;
    }
    Ok(())
}

fn compare(text: &str) -> Result<(String, Vec<u8>), Box<dyn std::error::Error>> {
    let mut result = String::new();
    let mut streams = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#') && !line.is_empty()) {
        let mut parts = line.splitn(3, '\t');
        let case = parts.next().ok_or("missing case name")?;
        let input = corpus::decode_hex(parts.next().ok_or("missing input bytes")?)?;
        let expected = parts.next().ok_or("missing JSON table")?;
        let actual = table(&input)?;
        assert_eq!(actual, expected, "{case}");
        if expected.starts_with("{\"records\":") {
            let output = roundtrip::copy(&input)?;
            assert_eq!(output, input, "whole-library round trip of {case}");
            streams.extend(u64::try_from(output.len())?.to_le_bytes());
            streams.extend(output);
        }
        writeln!(result, "{case}\t{actual}")?;
    }
    Ok((result, streams))
}

#[test]
fn prototype_record_tables() -> Result<(), Box<dyn std::error::Error>> {
    let Some(vectors) = try_read_text("impl/tools/difftest/drivers/gds/vectors.tsv") else {
        return Ok(());
    };
    let (actual, streams) = compare(&vectors)?;
    assert!(actual.lines().count() >= 101);
    record_equal!("reader/prototype-tables.tsv", actual.as_bytes())?;
    record_equal!("writer/prototype-streams.bin", &streams)?;
    Ok(())
}

#[test]
#[ignore = "generate impl/target/difftest/gds.tsv with the Python driver"]
fn generated_record_tables() -> Result<(), Box<dyn std::error::Error>> {
    compare(&read_text("impl/target/difftest/gds.tsv"))?;
    Ok(())
}
