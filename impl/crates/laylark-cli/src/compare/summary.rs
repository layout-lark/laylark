//! Compact human output. Full observations and XOR contours are in W06 JSON.

use laylark_compare::{
    AreaDifference, Difference, FlatDifference, FlatReport, GeometryDifference, GeometryReport,
    RecordReport,
};

fn name(bytes: &[u8]) -> String {
    bytes.escape_ascii().to_string()
}

fn field(d: &Difference) -> String {
    let scope = d
        .structure
        .as_deref()
        .map_or_else(|| "library".to_owned(), |s| format!("structure '{}'", name(s)));
    let mut why = format!("{scope}, {:?}", d.field);
    for (side, item) in [("left", &d.left), ("right", &d.right)] {
        if let Some(item) = item {
            why.push_str(&format!(", {side} byte {}", item.offset));
        } else {
            why.push_str(&format!(", {side} absent"));
        }
    }
    why
}

fn area(d: &AreaDifference) -> String {
    let b = &d.bbox;
    format!(
        "structure '{}', layer {}/{}, XOR box ({}, {}) to ({}, {})",
        name(&d.structure),
        d.layer,
        d.datatype,
        b.x0(),
        b.y0(),
        b.x1(),
        b.y1()
    )
}

pub(super) fn record(report: &RecordReport) -> String {
    match &report.difference {
        None => "record: equivalent".into(),
        Some(d) => format!("record: different at {}", field(d)),
    }
}

pub(super) fn geometry(report: &GeometryReport) -> String {
    let why = match &report.difference {
        None => return "geometry: equivalent".into(),
        Some(GeometryDifference::Units(u)) => {
            format!("UNITS, left byte {}, right byte {}", u.left_offset, u.right_offset)
        }
        Some(GeometryDifference::Record(d)) => field(d),
        Some(GeometryDifference::Boundary(d)) => format!("{} dbu", area(d)),
        _ => "see --json".into(),
    };
    format!("geometry: different at {why}")
}

pub(super) fn flat(report: &FlatReport) -> String {
    if let Some(site) = report.uncompared.first() {
        return format!(
            "flat: uncompared, {:?} structure '{}' at byte {} ({:?})",
            site.side,
            name(&site.structure),
            site.offset,
            site.reason
        );
    }
    let why = match &report.difference {
        None => return "flat: equivalent".into(),
        Some(FlatDifference::Record(d)) => field(d),
        Some(FlatDifference::Area(d)) => format!("{} {:?}", area(d), report.coordinate_unit),
        _ => "see --json".into(),
    };
    format!("flat: different at {why}")
}
