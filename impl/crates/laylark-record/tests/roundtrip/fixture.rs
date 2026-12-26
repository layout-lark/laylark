//! Independent GDS record fixtures and a minimal structure framer.

use laylark_record::{Layer, Point};

pub(super) fn record(out: &mut Vec<u8>, kind: u8, ty: u8, data: &[u8]) {
    let length = u16::try_from(data.len() + data.len() % 2 + 4).unwrap();
    out.extend(length.to_be_bytes());
    out.extend([kind, ty]);
    out.extend_from_slice(data);
    if !data.len().is_multiple_of(2) {
        out.push(0);
    }
}

fn layer(out: &mut Vec<u8>, Layer(number, ty): Layer, type_record: u8) {
    record(out, 0x0d, 2, &number.to_be_bytes());
    record(out, type_record, 2, &ty.to_be_bytes());
}

fn xy(out: &mut Vec<u8>, points: &[Point]) {
    let mut bytes = Vec::new();
    for &[x, y] in points {
        bytes.extend(x.to_be_bytes());
        bytes.extend(y.to_be_bytes());
    }
    record(out, 0x10, 3, &bytes);
}

pub(super) fn shape(kind: u8, l: Layer, ty: u8, points: &[Point]) -> Vec<u8> {
    let mut out = Vec::new();
    record(&mut out, kind, 0, &[]);
    layer(&mut out, l, ty);
    xy(&mut out, points);
    record(&mut out, 0x11, 0, &[]);
    out
}

pub(super) fn path(l: Layer, points: &[Point], width: i32, cap: i16, ends: [i32; 2]) -> Vec<u8> {
    let mut out = Vec::new();
    record(&mut out, 0x09, 0, &[]);
    layer(&mut out, l, 0x0e);
    if cap != 0 {
        record(&mut out, 0x21, 2, &cap.to_be_bytes());
    }
    if width != 0 {
        record(&mut out, 0x0f, 3, &width.to_be_bytes());
    }
    if cap == 4 {
        for (code, offset) in [(0x30, ends[0]), (0x31, ends[1])] {
            if offset != 0 {
                record(&mut out, code, 3, &offset.to_be_bytes());
            }
        }
    }
    xy(&mut out, points);
    record(&mut out, 0x11, 0, &[]);
    out
}

pub(super) fn reference(array: bool) -> Vec<u8> {
    let mut out = Vec::new();
    record(&mut out, if array { 0x0b } else { 0x0a }, 0, &[]);
    record(&mut out, 0x12, 6, b"target!");
    record(&mut out, 0x1a, 1, &0x8000u16.to_be_bytes());
    record(&mut out, 0x1b, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]);
    record(&mut out, 0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]);
    if array {
        record(&mut out, 0x13, 2, &[0, 7, 0, 3]);
        xy(&mut out, &[[3, 5], [900, 12], [20, -70]]);
    } else {
        xy(&mut out, &[[3, 5]]);
    }
    record(&mut out, 0x11, 0, &[]);
    out
}

pub(super) fn text(l: Layer, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    record(&mut out, 0x0c, 0, &[]);
    layer(&mut out, l, 0x16);
    xy(&mut out, &[[7, -5]]);
    record(&mut out, 0x19, 6, value);
    record(&mut out, 0x11, 0, &[]);
    out
}

pub(super) fn take_record<'a>(bytes: &mut &'a [u8]) -> &'a [u8] {
    let length = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
    assert!(length >= 4 && length.is_multiple_of(2));
    let (head, tail) = bytes.split_at(length);
    *bytes = tail;
    head
}

pub(super) fn element_opener(code: u8) -> bool {
    matches!(code, 0x08..=0x0c | 0x15 | 0x2d)
}
