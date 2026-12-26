//! Encode the frozen suite's GDS description independently of candidate output.
//! Coordinates in these fixtures are micrometres with a fixed 1 nm DBU.
use super::Json;
use laylark_gds::{
    real8::Real8,
    units::Units,
    writer::{
        Element, ElementBody as Body, LibraryHeader, PathFields, StructureHeader, Transform, Writer,
    },
};
use laylark_num::Num;
use std::{collections::BTreeMap, str::FromStr};

type Result<T> = std::result::Result<T, String>;

// Match gdscheck.py's shlex.split with comments disabled. Opening a quote
// starts a word even if the quoted part is empty.
fn split_words(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, ' ' | '\t' | '\r' | '\n') => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
                continue;
            }
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None | Some('"'), '\\') => {
                let next = chars.next().ok_or("trailing backslash in GDS description")?;
                // Double quotes only consume escapes for " and \. Single
                // quotes keep backslashes literally.
                if quote.is_some() && !matches!(next, '"' | '\\') {
                    word.push('\\');
                }
                word.push(next);
            }
            _ => word.push(c),
        }
        started = true;
    }
    if quote.is_some() {
        return Err("unterminated quote in GDS description".into());
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

#[test]
fn text_escapes_reach_the_gds_string_record() {
    for (source, expected) in [
        (r#""a\"b""#, "a\"b"),
        (r#""a\\b""#, "a\\b"),
        (r#""a  b""#, "a  b"),
        (r#""""#, ""),
        (r#""a\qb""#, r"a\qb"),
        (r"'a\\b'", r"a\\b"),
        (r"a\ b", "a b"),
        (r#"a" b"'c'"#, "a bc"),
        ("prop=5:x", "prop=5:x"),
    ] {
        let lines = [
            Json::String("structures top".into()),
            Json::String(format!("top text 1/0 1,1 {source} presentation=5")),
        ];
        let bytes = encode(&lines).unwrap();
        let mut records = bytes.as_slice();
        let mut string = None;
        while !records.is_empty() {
            let len = usize::from(u16::from_be_bytes([records[0], records[1]]));
            assert!(len >= 4);
            if records[2] == 0x19 {
                let payload = &records[4..len];
                string = Some(payload.strip_suffix(&[0]).unwrap_or(payload));
            }
            records = &records[len..];
        }
        assert_eq!(string, Some(expected.as_bytes()), "{source}");
    }
}

#[test]
fn unfinished_gds_words_are_rejected() {
    for source in ["\"a", "'a", "a\\", "\"a\\", "\"a\\\""] {
        assert!(split_words(source).is_err(), "{source}");
    }
}

fn number<T: FromStr>(s: &str) -> Result<T> {
    s.parse().map_err(|_| format!("invalid integer {s}"))
}

pub(super) fn exact(s: &str) -> Result<Num> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let positive = n.strip_prefix('-').unwrap_or(n);
    let n_abs = Num::from_literal(positive, 4096).map_err(|_| format!("invalid number {s}"))?;
    let value = if n.starts_with('-') { n_abs.neg() } else { n_abs };
    value.div(&Num::from(number::<i64>(d)?)).map_err(|_| format!("invalid ratio {s}"))
}

fn dbu(s: &str) -> Result<i32> {
    exact(s)?
        .mul(&Num::from(1000))
        .to_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("not an INT4 coordinate at 1 nm: {s}"))
}

fn wire<T>(result: laylark_gds::Result<T>) -> Result<T> {
    result.map_err(|e| format!("invalid reference GDS: {e:?}"))
}

pub(super) fn encode(lines: &[Json]) -> Result<Vec<u8>> {
    let mut items = BTreeMap::new();
    for line in lines {
        let Json::String(line) = line else { return Err("expected a GDS description line".into()) };
        if let Some(names) = line.strip_prefix("structures ") {
            if !items.is_empty() {
                return Err("duplicate structures list".into());
            }
            for name in names.split(',').map(str::trim) {
                if name.is_empty() || items.insert(name, Vec::new()).is_some() {
                    return Err(format!("invalid structure name {name}"));
                }
            }
        } else {
            let words = split_words(line)?;
            let name = words.first().ok_or("missing structure name")?;
            items
                .get_mut(name.as_str())
                .ok_or_else(|| format!("undeclared structure {name}"))?
                .push(words);
        }
    }
    if items.is_empty() {
        return Err("missing structures list".into());
    }
    let mut writer = Writer::new(Vec::new());
    let timestamps = [0; 12];
    wire(writer.write_library_header(LibraryHeader {
        name: b"reference",
        version: 600,
        timestamps,
        units: wire(Units::from_dbu_um(&exact("0.001")?))?,
        reference_libraries: None,
        fonts: None,
        attribute_table: None,
        generations: None,
    }))?;
    for (name, group) in items {
        wire(writer.begin_structure(StructureHeader {
            name: name.as_bytes(),
            timestamps,
            class: None,
        }))?;
        for words in group {
            write(&mut writer, &words[1..])?;
        }
        wire(writer.end_structure())?;
    }
    wire(writer.end_library())?;
    wire(writer.finish())
}

fn write(writer: &mut Writer<Vec<u8>>, tokens: &[String]) -> Result<()> {
    let mut words = tokens.iter().map(String::as_str);
    let kind = words.next().ok_or("missing kind")?;
    let target = words.next().ok_or("missing target")?;
    let mut points = Vec::new();
    let mut properties = Vec::new();
    let mut fields = PathFields::default();
    let mut xform = Transform::default();
    let (mut flags, mut plex, mut presentation) = (None, None, None);
    let (mut begin_extension, mut end_extension) = (None, None);
    let (mut columns, mut rows, mut text) = (None, None, None);
    for word in words {
        if kind == "text" && !points.is_empty() && text.is_none() {
            text = Some(word.as_bytes());
            continue;
        }
        let (key, v) = word.split_once('=').unwrap_or((word, ""));
        match key {
            "elflags" => flags = Some(number(v)?),
            "plex" => plex = Some(number(v)?),
            "presentation" => presentation = Some(number(v)?),
            "prop" => {
                let (attr, value) = v.split_once(':').ok_or("invalid property")?;
                properties.push((number(attr)?, value.as_bytes()));
            }
            "pathtype" => fields.path_type = Some(number(v)?),
            "width" => fields.width = Some(dbu(v)?),
            "bgnext" => begin_extension = Some(dbu(v)?),
            "endext" => end_extension = Some(dbu(v)?),
            "angle" => xform.angle = Some(wire(Real8::encode_exact(&exact(v)?))?),
            "mag" => xform.magnification = Some(wire(Real8::encode_exact(&exact(v)?))?),
            "reflect" => xform.flags |= 0x8000,
            "abs_mag" => xform.flags |= 4,
            "abs_angle" => xform.flags |= 2,
            "cols" => columns = Some(number(v)?),
            "rows" => rows = Some(number(v)?),
            _ => {
                let (x, y) =
                    word.split_once(',').ok_or_else(|| format!("invalid element token {word}"))?;
                points.push([dbu(x)?, dbu(y)?]);
            }
        }
    }
    let transform = (xform != Transform::default()).then_some(xform);
    let layer = if matches!(kind, "sref" | "aref") {
        (0, 0)
    } else {
        let (l, d) = target.split_once('/').ok_or("invalid layer")?;
        (number(l)?, number(d)?)
    };
    let target = target.as_bytes();
    let body = match (kind, points.as_slice()) {
        ("rect", &[[x0, y0], [x1, y1]]) => {
            points = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
            Body::Boundary { layer, points: &points }
        }
        ("polygon", &[first, ..]) => {
            points.push(first);
            Body::Boundary { layer, points: &points }
        }
        ("path", points) => Body::Path { layer, points, fields, begin_extension, end_extension },
        ("box", points) => Body::Box { layer, points },
        ("node", points) => Body::Node { layer, points },
        ("text", &[origin]) => Body::Text {
            layer,
            origin,
            fields,
            presentation,
            transform,
            text: text.ok_or("missing string")?,
        },
        ("sref", &[origin]) => Body::SRef { target, origin, transform },
        ("aref", &[a, b, c]) => Body::ARef {
            target,
            points: [a, b, c],
            columns: columns.ok_or("missing cols")?,
            rows: rows.ok_or("missing rows")?,
            transform,
        },
        _ => return Err(format!("invalid element {tokens:?}")),
    };
    wire(writer.write_element(Element { body, flags, plex, properties: &properties }))?;
    Ok(())
}
