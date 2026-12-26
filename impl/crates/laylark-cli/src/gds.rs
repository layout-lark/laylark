//! Strict, read-only I-03 dump. Only one formatted record is live at a time.
mod tag;

use crate::input::{self, Files};
use crate::output::{Failure, Reply, Sink};
use laylark_gds::{
    reader::{Event, Input, Reader},
    record::Scope,
};
use std::fmt::Write;

pub(crate) const HELP: &str = "Dump a GDS library in record order
Usage: laylark gds dump FILE [--max-memory BYTES] [--max-records N] [--json]
  Snapshot limit: 268435456 bytes. Record limit: 10000000.
  Rows show byte offset, record name, length and hexadecimal payload.
  Use -- before a path starting with a dash.";

pub(crate) fn run(args: &[String], sink: &mut Sink<'_>) -> Result<Reply, Failure> {
    let mut args = args.iter().map(String::as_str);
    if args.next() != Some("dump") {
        return Err(Failure::usage(HELP));
    }
    let mut paths = Vec::new();
    let mut memory = None;
    let mut records = None;
    while let Some(arg) = args.next() {
        if arg == "--" {
            paths.extend(args);
            break;
        }
        if !arg.starts_with('-') {
            paths.push(arg);
            continue;
        }
        let (key, value) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        let slot = match key {
            "--max-memory" => &mut memory,
            "--max-records" => &mut records,
            _ => return Err(Failure::usage(format!("unknown gds dump option {key:?}"))),
        };
        if slot.is_some() {
            return Err(Failure::usage(format!("duplicate {key}")));
        }
        *slot = Some(
            value
                .or_else(|| args.next())
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| Failure::usage(format!("{key} requires a nonnegative integer")))?,
        );
    }
    let [name] = paths.as_slice() else {
        return Err(Failure::usage(HELP));
    };
    let mut limits = input::limits(memory.unwrap_or(input::DEFAULT_BYTES));
    if let Some(n) = records {
        limits.max_records = n;
    }
    let mut files = Files::default();
    let (path, blob) = files.snapshot(name, limits.max_bytes)?;
    let mut reader = Reader::new(Input::Slice(&blob), Scope::Library, limits);
    let mut count = 0;
    let mut hex = String::new();
    while let Some(event) = reader.next_event().map_err(|e| files.gds_error(&path, &e))? {
        match event {
            Event::Record { record, .. } => {
                let kind = record
                    .kind()
                    .map(tag::name)
                    .ok_or_else(|| Failure::unsupported("unknown I-03 record"))?;
                let offset = record.offset();
                let length = record.bytes().len();
                let data_type = record.data_type_code();
                hex.clear();
                for b in record.payload() {
                    write!(hex, "{b:02x}").expect("string write");
                }
                sink.row(format_args!("{offset:>10} {kind:<12} {length:>5} {hex}"),
                format_args!(r#""event":"record","offset":{offset},"kind":"{kind}","length":{length},"data_type":{data_type},"payload_hex":"{hex}""#))?;
                count += 1;
            }
            Event::Padding { offset, bytes } => {
                let length = bytes.len();
                sink.row(
                    format_args!("{offset:>10} PADDING      {length:>5}"),
                    format_args!(r#""event":"padding","offset":{offset},"length":{length}"#),
                )?;
            }
            _ => return Err(Failure::unsupported("unknown I-03 event")),
        }
    }
    Ok(sink.count("records", count))
}
