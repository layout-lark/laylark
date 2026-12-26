use std::fmt;

use laylark_evidence::{Result, write_exact, write_logical_bytes};
use laylark_num::Num;

use crate::{
    AreaDifference, Difference, ExitCode, Side, geometry::report::write_area,
    report::write_difference,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoordinateUnit {
    Dbu,
    Micrometre,
}

impl CoordinateUnit {
    fn label(self) -> &'static str {
        match self {
            Self::Dbu => "dbu",
            Self::Micrometre => "um",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlatStatus {
    Equivalent,
    Different,
    Uncompared,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UncomparedReason {
    AbsoluteTransform,
    NonUnitScale,
    NonOrthogonalRotation,
}

impl UncomparedReason {
    fn label(self) -> &'static str {
        match self {
            Self::AbsoluteTransform => "absolute_transform",
            Self::NonUnitScale => "non_unit_scale",
            Self::NonOrthogonalRotation => "non_orthogonal_rotation",
        }
    }
}

/// One unsupported reference site under a selected root, regardless of how often
/// an ancestor instantiates that structure.
#[derive(Debug)]
pub struct Uncompared {
    pub side: Side,
    pub structure: Box<[u8]>,
    pub target: Box<[u8]>,
    pub offset: u64,
    pub reason: UncomparedReason,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum FlatDifference {
    Record(Difference),
    Area(Box<AreaDifference>),
}

#[derive(Debug)]
pub struct FlatReport {
    pub left_root: Box<[u8]>,
    pub right_root: Box<[u8]>,
    pub coordinate_unit: CoordinateUnit,
    pub difference: Option<FlatDifference>,
    pub uncompared: Vec<Uncompared>,
}

impl FlatReport {
    pub fn status(&self) -> FlatStatus {
        if !self.uncompared.is_empty() {
            FlatStatus::Uncompared
        } else if self.difference.is_some() {
            FlatStatus::Different
        } else {
            FlatStatus::Equivalent
        }
    }

    pub fn exit_code(&self) -> ExitCode {
        match self.status() {
            FlatStatus::Equivalent => ExitCode::Success,
            FlatStatus::Different | FlatStatus::Uncompared => ExitCode::VerificationFailed,
        }
    }

    pub fn write_json(&self, out: &mut impl fmt::Write) -> Result<()> {
        let status = match self.status() {
            FlatStatus::Equivalent => "equivalent",
            FlatStatus::Different => "different",
            FlatStatus::Uncompared => "uncompared",
        };
        let unit = self.coordinate_unit.label();
        write!(
            out,
            "{{\"type\":\"result\",\"schema\":\"laylark-compare\",\"schema_version\":\"1.0-draft\",\"mode\":\"flat\",\"scope\":\"roots\",\"status\":\"{status}\",\"coordinate_unit\":\"{unit}\",\"left_root\":"
        )?;
        write_logical_bytes(out, &self.left_root)?;
        out.write_str(",\"right_root\":")?;
        write_logical_bytes(out, &self.right_root)?;
        out.write_str(",\"difference\":")?;
        match &self.difference {
            None => out.write_str("null")?,
            Some(FlatDifference::Area(area)) => write_area(out, area, unit)?,
            Some(FlatDifference::Record(difference)) => {
                out.write_str("{\"kind\":\"record\",\"detail\":")?;
                write_difference(out, difference)?;
                out.write_char('}')?;
            }
        }
        out.write_str(",\"uncompared\":[")?;
        for (index, item) in self.uncompared.iter().enumerate() {
            if index != 0 {
                out.write_char(',')?;
            }
            let side = match item.side {
                Side::Left => "left",
                Side::Right => "right",
            };
            write!(out, "{{\"side\":\"{side}\",\"structure\":")?;
            write_logical_bytes(out, &item.structure)?;
            out.write_str(",\"target\":")?;
            write_logical_bytes(out, &item.target)?;
            out.write_str(",\"offset\":")?;
            write_exact(out, &Num::from(item.offset))?;
            write!(out, ",\"reason\":\"{}\"}}", item.reason.label())?;
        }
        out.write_str("]}")?;
        Ok(())
    }
}
