use super::*;
use laylark_evidence::{write_exact, write_logical_bytes};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Buffer(pub(super) String);
impl Write for Buffer {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.try_reserve(s.len()).map_err(|_| std::fmt::Error)?;
        self.0.push_str(s);
        Ok(())
    }
}
fn comma(out: &mut Buffer, i: usize) -> Result {
    if i != 0 {
        out.write_char(',')?;
    }
    Ok(())
}
pub(super) fn json(p: &Plan<'_>, o: &Options<'_>, verify: bool) -> Result<String> {
    let mut out = Buffer::default();
    write!(
        out,
        r#"{{"schema":"laylark.import_manifest","schema_version":"0.2","level":"{:?}","md5":"{}","source":"#,
        o.level, p.md5
    )?;
    write_logical_bytes(&mut out, o.source_path.as_bytes())?;
    out.write_str(",\"technology\":")?;
    if let (Some(t), Some(path)) = (o.technology, &p.technology_path) {
        write!(
            out,
            r#"{{"module":{},"interface":"{}","implementation":"{}"}}"#,
            memory::quoted(path),
            t.interface,
            t.implementation
        )?;
    } else {
        out.write_str("null")?;
    }
    out.write_str(",\"libname\":")?;
    write_logical_bytes(&mut out, p.lib)?;
    out.write_str(",\"dbu_um\":")?;
    write_exact(&mut out, &p.dbu)?;
    out.write_str(",\"units_hex\":\"")?;
    for byte in p.units {
        write!(out, "{byte:02x}")?;
    }
    out.write_str("\",\"headers\":[")?;
    for (i, (k, b)) in p.headers.iter().enumerate() {
        comma(&mut out, i)?;
        write!(out, r#"{{"code":{},"payload_hex":""#, *k as u8)?;
        for byte in *b {
            write!(out, "{byte:02x}")?;
        }
        out.write_str("\"}")?;
    }
    write!(out, r#"],"exact":true,"raw_layers":{{"count":{},"files":["#, p.summary.raw_layers)?;
    for (i, path) in p.summary.raw_files.iter().enumerate() {
        comma(&mut out, i)?;
        write!(out, "\"{path}\"")?;
    }
    out.write_str("]},\"unmapped_layers\":[")?;
    for (i, (l, d)) in p.summary.unmapped.iter().enumerate() {
        comma(&mut out, i)?;
        write!(out, "[{l},{d}]")?;
    }
    out.write_str("],\"layers\":[")?;
    for (i, ((l, d), symbol)) in p.layers.iter().enumerate() {
        comma(&mut out, i)?;
        write!(out, r#"{{"ld":[{l},{d}],"symbol":"{symbol}"}}"#)?;
    }
    out.write_str("],\"structures\":[")?;
    for (i, c) in p.cells.iter().enumerate() {
        comma(&mut out, i)?;
        out.write_str("{\"name\":")?;
        write_logical_bytes(&mut out, c.name)?;
        write!(out, r#","root":{},"elements":{},"offset":{}"#, c.root, c.count, c.range.start)?;
        if let Some(reason) = c.reason {
            write!(out, r#","reference":"{reason}""#)?;
        } else {
            write!(out, r#","file":"cell_{i}.lyk","function":"Cell_{i}""#)?;
        }
        out.write_char('}')?;
    }
    out.write_str("],\"warnings\":[")?;
    for (i, w) in p.summary.warnings.iter().enumerate() {
        comma(&mut out, i)?;
        write!(out, "\"{w}\"")?;
    }
    out.write_str(if verify {
        "],\"verification\":{\"status\":\"see_report\",\"file\":\"import-report.json\"}}\n"
    } else {
        "],\"verification\":{\"status\":\"not_run\"}}\n"
    })?;
    Ok(out.0)
}
