mod tag;

use std::fmt;

use laylark_evidence::{Result, write_exact, write_logical_bytes};
use laylark_gds::record::{ElementPosition, RecordKind};
use laylark_num::Num;

use crate::{ExitCode, FieldValue, RecordScope};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordStatus {
    Equivalent,
    Different,
}

#[derive(Debug)]
pub struct Observation {
    pub record: RecordKind,
    /// Byte offset of an actual input record of this kind. For inherited TEXT
    /// orientation it can be on an ancestor reference.
    pub offset: u64,
    pub element: Option<ElementPosition>,
    pub value: FieldValue,
    pub text_orientation: Option<Box<TextOrientationSource>>,
}

/// Input offsets contributing to an effective flat TEXT orientation field.
/// An inherited rotation uses a representative ANGLE on the placement path.
#[derive(Clone, Debug)]
pub struct TextOrientationSource {
    pub local_offset: Option<u64>,
    pub reference_angle_offset: Option<u64>,
    pub reference_reflection_offset: Option<u64>,
}

/// The first discrepancy in library fields, names, or a same-name structure.
/// An absent observation means the field is absent after default normalization.
#[derive(Debug)]
pub struct Difference {
    pub structure: Option<Box<[u8]>>,
    pub field: RecordKind,
    pub left: Option<Observation>,
    pub right: Option<Observation>,
}

#[derive(Debug)]
pub struct RecordReport {
    pub scope: RecordScope,
    pub rename_map_applied: bool,
    /// Distinct left-side map entries matched by STRNAME or SNAME in the selected scope.
    pub applied_count: u64,
    pub difference: Option<Difference>,
}

impl RecordReport {
    pub fn status(&self) -> RecordStatus {
        if self.difference.is_none() { RecordStatus::Equivalent } else { RecordStatus::Different }
    }

    pub fn exit_code(&self) -> ExitCode {
        match self.status() {
            RecordStatus::Equivalent => ExitCode::Success,
            RecordStatus::Different => ExitCode::VerificationFailed,
        }
    }

    /// Write a single compact machine-readable result, without a trailing newline.
    pub fn write_json(&self, out: &mut impl fmt::Write) -> Result<()> {
        let scope = match self.scope {
            RecordScope::Library => "library",
            RecordScope::Structure { .. } => "structure",
        };
        let status = match self.status() {
            RecordStatus::Equivalent => "equivalent",
            RecordStatus::Different => "different",
        };
        write!(
            out,
            "{{\"type\":\"result\",\"schema\":\"laylark-compare\",\"schema_version\":\"1.0-draft\",\"mode\":\"record\",\"scope\":\"{scope}\",\"status\":\"{status}\",\"rename_map_applied\":{},\"applied_count\":",
            self.rename_map_applied
        )?;
        write_exact(out, &Num::from(self.applied_count))?;
        out.write_str(",\"difference\":")?;
        if let Some(difference) = &self.difference {
            write_difference(out, difference)?;
        } else {
            out.write_str("null")?;
        }
        out.write_char('}')?;
        Ok(())
    }
}

pub(crate) fn write_difference(out: &mut impl fmt::Write, difference: &Difference) -> Result<()> {
    write!(out, "{{\"field\":\"{}\",\"structure\":", tag::name(difference.field))?;
    if let Some(name) = &difference.structure {
        write_logical_bytes(out, name)?;
    } else {
        out.write_str("null")?;
    }
    out.write_str(",\"left\":")?;
    write_observation(out, difference.left.as_ref())?;
    out.write_str(",\"right\":")?;
    write_observation(out, difference.right.as_ref())?;
    out.write_char('}')?;
    Ok(())
}

fn write_observation(out: &mut impl fmt::Write, item: Option<&Observation>) -> Result<()> {
    let Some(item) = item else {
        out.write_str("null")?;
        return Ok(());
    };
    write!(out, "{{\"record\":\"{}\",\"offset\":", tag::name(item.record))?;
    write_exact(out, &Num::from(item.offset))?;
    if let Some(element) = item.element {
        out.write_str(",\"element\":{\"offset\":")?;
        write_exact(out, &Num::from(element.offset))?;
        out.write_str(",\"ordinal\":")?;
        write_exact(out, &Num::from(element.ordinal))?;
        out.write_char('}')?;
    }
    if let Some(source) = &item.text_orientation {
        out.write_str(",\"text_orientation\":{")?;
        let mut separator = "";
        for (name, offset) in [
            ("local_offset", source.local_offset),
            ("reference_angle_offset", source.reference_angle_offset),
            ("reference_reflection_offset", source.reference_reflection_offset),
        ] {
            if let Some(offset) = offset {
                write!(out, "{separator}\"{name}\":")?;
                write_exact(out, &Num::from(offset))?;
                separator = ",";
            }
        }
        out.write_char('}')?;
    }
    out.write_str(",\"value\":")?;
    match &item.value {
        FieldValue::Marker => out.write_str("null")?,
        FieldValue::Integer(value) => write_exact(out, &Num::from(*value))?,
        FieldValue::Words(values) => {
            out.write_char('[')?;
            for (index, &value) in values.iter().enumerate() {
                if index != 0 {
                    out.write_char(',')?;
                }
                write_exact(out, &Num::from(i32::from(value)))?;
            }
            out.write_char(']')?;
        }
        FieldValue::Real(value) => write_exact(out, value)?,
        FieldValue::Points(points) => {
            out.write_char('[')?;
            for (index, &[x, y]) in points.iter().enumerate() {
                out.write_str(if index == 0 { "[" } else { ",[" })?;
                write_exact(out, &Num::from(x))?;
                out.write_char(',')?;
                write_exact(out, &Num::from(y))?;
                out.write_char(']')?;
            }
            out.write_char(']')?;
        }
        FieldValue::ExactPoints(points) => {
            out.write_char('[')?;
            for (index, point) in points.iter().enumerate() {
                if index != 0 {
                    out.write_char(',')?;
                }
                crate::geometry::report::write_point(out, point)?;
            }
            out.write_char(']')?;
        }
        FieldValue::Bytes(bytes) => write_logical_bytes(out, bytes)?,
    }
    out.write_char('}')?;
    Ok(())
}
