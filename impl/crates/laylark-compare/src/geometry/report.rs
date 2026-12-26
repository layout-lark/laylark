use std::fmt;

use laylark_evidence::{Result, write_exact, write_logical_bytes};
use laylark_geom::{Box2, CanonicalRegion, Point};
use laylark_num::Num;

use super::PhysicalUnits;
use crate::{Difference, ExitCode, report::write_difference};

#[derive(Debug)]
pub struct GeometryReport {
    pub difference: Option<GeometryDifference>,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum GeometryDifference {
    Units(Box<UnitDifference>),
    Record(Difference),
    Boundary(Box<AreaDifference>),
}

#[derive(Debug)]
pub struct UnitDifference {
    /// Identified values, or exact decoded readings when checking a supplied target.
    pub left: PhysicalUnits,
    pub left_offset: u64,
    pub right: PhysicalUnits,
    pub right_offset: u64,
    pub target: Option<PhysicalUnits>,
}

#[derive(Debug)]
pub struct AreaProperty {
    pub attribute: u16,
    pub value: Box<[u8]>,
}

#[derive(Debug)]
pub struct AreaDifference {
    pub structure: Box<[u8]>,
    pub layer: u16,
    pub datatype: u16,
    /// The group's property set in attribute order.
    pub properties: Vec<AreaProperty>,
    /// The envelope and contours use the enclosing report's coordinate unit.
    pub bbox: Box2,
    pub xor: CanonicalRegion,
}

impl GeometryReport {
    pub fn is_equivalent(&self) -> bool {
        self.difference.is_none()
    }

    pub fn exit_code(&self) -> ExitCode {
        if self.is_equivalent() { ExitCode::Success } else { ExitCode::VerificationFailed }
    }

    /// Write one compact I-05 result, without a trailing newline.
    pub fn write_json(&self, out: &mut impl fmt::Write) -> Result<()> {
        let status = if self.is_equivalent() { "equivalent" } else { "different" };
        write!(
            out,
            "{{\"type\":\"result\",\"schema\":\"laylark-compare\",\"schema_version\":\"1.0-draft\",\"mode\":\"geometry\",\"scope\":\"library\",\"status\":\"{status}\",\"difference\":"
        )?;
        match &self.difference {
            None => out.write_str("null")?,
            Some(GeometryDifference::Units(difference)) => write_unit_difference(out, difference)?,
            Some(GeometryDifference::Record(difference)) => {
                out.write_str("{\"kind\":\"record\",\"detail\":")?;
                write_difference(out, difference)?;
                out.write_char('}')?;
            }
            Some(GeometryDifference::Boundary(difference)) => write_area(out, difference, "dbu")?,
        }
        out.write_char('}')?;
        Ok(())
    }
}

fn write_unit_difference(out: &mut impl fmt::Write, difference: &UnitDifference) -> Result<()> {
    out.write_str("{\"kind\":\"units\",\"field\":\"UNITS\",\"left_offset\":")?;
    write_exact(out, &Num::from(difference.left_offset))?;
    out.write_str(",\"right_offset\":")?;
    write_exact(out, &Num::from(difference.right_offset))?;
    out.write_str(",\"left\":")?;
    write_units(out, &difference.left)?;
    out.write_str(",\"right\":")?;
    write_units(out, &difference.right)?;
    out.write_str(",\"target\":")?;
    if let Some(target) = &difference.target {
        write_units(out, target)?;
    } else {
        out.write_str("null")?;
    }
    out.write_char('}')?;
    Ok(())
}

fn write_units(out: &mut impl fmt::Write, units: &PhysicalUnits) -> Result<()> {
    out.write_str("{\"user_units_per_dbu\":")?;
    write_exact(out, &units.user_units_per_dbu)?;
    out.write_str(",\"dbu_um\":")?;
    write_exact(out, &units.dbu_um)?;
    out.write_char('}')?;
    Ok(())
}

pub(crate) fn write_area(
    out: &mut impl fmt::Write,
    area: &AreaDifference,
    unit: &str,
) -> Result<()> {
    out.write_str("{\"kind\":\"boundary_xor\",\"structure\":")?;
    write_logical_bytes(out, &area.structure)?;
    out.write_str(",\"layer\":")?;
    write_exact(out, &Num::from(i32::from(area.layer)))?;
    out.write_str(",\"datatype\":")?;
    write_exact(out, &Num::from(i32::from(area.datatype)))?;
    out.write_str(",\"properties\":[")?;
    for (index, property) in area.properties.iter().enumerate() {
        if index != 0 {
            out.write_char(',')?;
        }
        out.write_char('[')?;
        write_exact(out, &Num::from(i32::from(property.attribute)))?;
        out.write_char(',')?;
        write_logical_bytes(out, &property.value)?;
        out.write_char(']')?;
    }
    write!(out, "],\"coordinate_unit\":\"{unit}\",\"bbox\":[")?;
    write_point(out, area.bbox.lower_left())?;
    out.write_char(',')?;
    write_point(out, area.bbox.upper_right())?;
    out.write_str("],\"xor\":[")?;
    for (index, component) in area.xor.components().enumerate() {
        if index != 0 {
            out.write_char(',')?;
        }
        out.write_str("{\"outer\":")?;
        write_ring(out, component.outer)?;
        out.write_str(",\"holes\":[")?;
        for (index, hole) in component.holes().enumerate() {
            if index != 0 {
                out.write_char(',')?;
            }
            write_ring(out, hole)?;
        }
        out.write_str("]}")?;
    }
    out.write_str("]}")?;
    Ok(())
}

fn write_ring(out: &mut impl fmt::Write, ring: &[Point]) -> Result<()> {
    out.write_char('[')?;
    for (index, point) in ring.iter().enumerate() {
        if index != 0 {
            out.write_char(',')?;
        }
        write_point(out, point)?;
    }
    out.write_char(']')?;
    Ok(())
}

pub(crate) fn write_point(out: &mut impl fmt::Write, point: &Point) -> Result<()> {
    out.write_char('[')?;
    write_exact(out, &point.x)?;
    out.write_char(',')?;
    write_exact(out, &point.y)?;
    out.write_char(']')?;
    Ok(())
}
