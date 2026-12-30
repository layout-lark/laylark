//! Shared declaration checks for source decorators and Step 1. Reading
//! configuration fields must not execute the prelude or allocate VM objects.
use super::*;
use crate::assembly::{pointer, precheck};
use ArgumentValue as Arg;

type Checked<T> = std::result::Result<T, (String, &'static str)>;

#[derive(PartialEq)]
enum Sequence {
    List,
    Tuple,
    Either,
}

#[derive(Clone, Copy)]
pub(super) enum Field<'a> {
    Live(&'a [Object], Id),
    Config(&'a Arg),
}
impl<'a> Field<'a> {
    fn data(self) -> Option<&'a Data> {
        match self {
            Self::Live(objects, id) => Some(&objects[id].data),
            _ => None,
        }
    }
    fn is_none(self) -> bool {
        matches!(self, Self::Config(Arg::None)) || matches!(self.data(), Some(Data::None))
    }
    fn string(self) -> Option<&'a str> {
        match (self, self.data()) {
            (Self::Config(Arg::String(s)), _) | (_, Some(Data::Str(s))) => Some(s),
            _ => None,
        }
    }
    fn bytes(self) -> Option<&'a [u8]> {
        match (self, self.data()) {
            (Self::Config(Arg::Bytes(b)), _) | (_, Some(Data::Bytes(b))) => Some(b),
            _ => None,
        }
    }
    fn raw(self, at: &str, max: usize, slot: bool) -> Checked<Vec<u8>> {
        let bytes = if let Some(s) = self.string() {
            if s.contains('\0') {
                return Err((at.into(), "string contains NUL"));
            }
            s.as_bytes()
        } else {
            self.bytes().ok_or_else(|| (at.into(), "expected string or bytes"))?
        };
        if bytes.len() > max {
            return Err((at.into(), "GDS string exceeds the field width"));
        }
        if (slot && bytes.contains(&0))
            || (bytes.len().is_multiple_of(2) && bytes.last() == Some(&0))
        {
            return Err((at.into(), "invalid NUL in GDS byte string"));
        }
        Ok(bytes.to_vec())
    }
    fn number(self) -> Option<Num> {
        match self {
            Self::Config(Arg::Int(n) | Arg::Num(n)) => Some(n.clone()),
            _ => self.data()?.number().cloned(),
        }
    }
    fn small(self) -> Option<i16> {
        let n = match (self, self.data()) {
            (Self::Config(Arg::Int(n)), _) | (_, Some(Data::Int(n))) => n,
            _ => return None,
        };
        n.to_i64()?.try_into().ok()
    }
    fn sequence(self, kind: Sequence) -> Option<Vec<Self>> {
        match (self, self.data()) {
            (Self::Config(Arg::List(a)), _) if kind != Sequence::Tuple => {
                Some(a.iter().map(Self::Config).collect())
            }
            (Self::Config(Arg::Tuple(a)), _) if kind != Sequence::List => {
                Some(a.iter().map(Self::Config).collect())
            }
            (Self::Live(objects, _), Some(Data::List(a))) if kind != Sequence::Tuple => {
                Some(a.iter().map(|&id| Self::Live(objects, id)).collect())
            }
            (Self::Live(objects, _), Some(d)) if kind != Sequence::List && d.is_tuple() => {
                let a = d.tuple_slice().expect("tuple");
                Some(a.iter().map(|&id| Self::Live(objects, id)).collect())
            }
            _ => None,
        }
    }
    fn fields(self, at: &str) -> Checked<Vec<(&'a str, Self)>> {
        let bad = || (at.into(), "expected a dictionary with string keys");
        match (self, self.data()) {
            (Self::Config(Arg::Dict(a)), _) => a
                .iter()
                .map(|(k, v)| Ok((Self::Config(k).string().ok_or_else(bad)?, Self::Config(v))))
                .collect(),
            (Self::Live(objects, _), Some(Data::Dict(a))) => a
                .iter()
                .map(|&(k, v)| {
                    Ok((Self::Live(objects, k).string().ok_or_else(bad)?, Self::Live(objects, v)))
                })
                .collect(),
            _ => Err(bad()),
        }
    }
}
fn slots<const N: usize>(field: Field<'_>, at: &str) -> Checked<[Vec<u8>; N]> {
    let bad = || (at.into(), "incorrect GDS string slot count");
    let fields = field.sequence(Sequence::Either).filter(|a| a.len() == N).ok_or_else(bad)?;
    let values = fields
        .into_iter()
        .enumerate()
        .map(|(i, v)| v.raw(&format!("{at}/{i}"), 44, true))
        .collect::<Checked<Vec<_>>>()?;
    values.try_into().map_err(|_| bad())
}
fn header(name: &str, lib: Option<Field<'_>>, hdr: Option<Field<'_>>) -> Checked<Header> {
    let mut h = Header {
        name: match lib {
            Some(v) => v.raw("libname", 65530, false)?,
            None => name.as_bytes().to_vec(),
        },
        version: 600,
        ..Default::default()
    };
    if let Some(fields) = hdr {
        for (key, v) in fields.fields("gds_header")? {
            let at = format!("gds_header/{}", pointer(key));
            match key {
                "version" => {
                    h.version = v
                        .small()
                        .filter(|i| matches!(i, 3..=5 | 600))
                        .ok_or((at, "expected GDS version 3, 4, 5 or 600"))?
                }
                "generations" => {
                    h.generations = Some(
                        v.small()
                            .filter(|i| (2..=99).contains(i))
                            .ok_or((at, "generations must be an integer in 2..99"))?,
                    )
                }
                "attrtable" => h.table = Some(v.raw(&at, 44, false)?),
                "reflibs" => h.libs = Some(slots(v, &at)?),
                "fonts" => h.fonts = Some(slots(v, &at)?),
                _ => return Err((at, "unknown GDS header field")),
            }
        }
    }
    Ok(h)
}
fn net_inputs(decl: Option<Field<'_>>) -> Checked<Vec<(String, NetInput)>> {
    let mut out = Vec::new();
    let Some(v) = decl else { return Ok(out) };
    for (name, cfg) in v.fields("netlists")? {
        let at = format!("netlists/{}", pointer(name));
        if name.is_empty() {
            return Err((at, "empty logical netlist name"));
        }
        let mut spec = NetInput::default();
        if let Some(path) = cfg.string() {
            spec.path = path.into();
        } else {
            let fields = cfg.fields(&at)?;
            if !fields.iter().any(|(key, _)| *key == "path") {
                return Err((format!("{at}/path"), "missing netlist path"));
            }
            for (key, v) in fields {
                let field = format!("{at}/{}", pointer(key));
                let string = || {
                    v.string()
                        .map(str::to_owned)
                        .ok_or_else(|| (field.clone(), "expected a string"))
                };
                match key {
                    "path" => spec.path = string()?,
                    "format" | "section" | "md5" if v.is_none() => {}
                    "format" => spec.format = Some(string()?),
                    "section" => spec.section = Some(string()?),
                    "md5" => spec.md5 = Some(string()?),
                    "roots" => {
                        let roots = v
                            .sequence(Sequence::List)
                            .ok_or_else(|| (field.clone(), "expected a list of root paths"))?;
                        spec.roots = Some(
                            roots
                                .into_iter()
                                .enumerate()
                                .map(|(i, r)| {
                                    r.string().map(str::to_owned).ok_or_else(|| {
                                        (format!("{field}/{i}"), "expected a root path string")
                                    })
                                })
                                .collect::<Checked<_>>()?,
                        );
                    }
                    _ => return Err((field, "unknown netlist field")),
                }
            }
        }
        out.push((name.into(), spec));
    }
    Ok(out)
}
// Grid construction also checks the generated REAL8 range. Preserve that
// diagnostic (E10-7) separately from malformed declaration values (E5-4).
pub(super) enum Failure {
    Field(String, &'static str),
    Grid(layout::LayoutError),
}
impl From<(String, &'static str)> for Failure {
    fn from((path, reason): (String, &'static str)) -> Self {
        Self::Field(path, reason)
    }
}
impl Failure {
    pub(super) fn source(self) -> EvalError {
        match self {
            Self::Field(key, why) => error(codes::E5_4, format!("Invalid @entry {key}: {why}")),
            Self::Grid(e) => e.into(),
        }
    }
    fn config(self) -> EvalError {
        match self {
            Self::Field(key, why) => precheck(codes::E5_4, format!("/single_cell/{key}"), why),
            Self::Grid(e) => match EvalError::from(e) {
                EvalError::Diagnostic(d) if d.code == laylark_diag::Code::Error(codes::E10_7) => {
                    precheck(codes::E10_7, "/single_cell/dbu", d.message)
                }
                EvalError::Diagnostic(d) => precheck(codes::E5_4, "/single_cell/units", d.message),
                other => other,
            },
        }
    }
}
pub(super) fn prepare(
    name: &str,
    dbu: Num,
    grid: Num,
    units: Option<Field<'_>>,
    lib: Option<Field<'_>>,
    hdr: Option<Field<'_>>,
    nets: Option<Field<'_>>,
) -> std::result::Result<Prepared, Failure> {
    let bad = || ("units".to_owned(), "expected a pair of exact units or 16 raw bytes");
    let spec = match units {
        None => layout::UnitSpec::Generated,
        Some(v) if v.bytes().is_some() => {
            layout::UnitSpec::Raw(v.bytes().ok_or_else(bad)?.try_into().map_err(|_| bad())?)
        }
        Some(v) => {
            let fields = v.sequence(Sequence::Tuple).filter(|p| p.len() == 2).ok_or_else(bad)?;
            layout::UnitSpec::Exact(
                fields[0].number().ok_or_else(bad)?,
                fields[1].number().ok_or_else(bad)?,
            )
        }
    };
    let grid = layout::Grid::new(dbu, grid, spec).map_err(Failure::Grid)?;
    let header = header(name, lib, hdr)?;
    laylark_gds::writer::Writer::new(Vec::new())
        .write_library_header(header.view(&grid))
        .map_err(|_| ("gds_header".to_owned(), "invalid GDS library header"))?;
    Ok(Prepared { grid, header, default_libname: lib.is_none(), nets: net_inputs(nets)? })
}
pub(crate) fn preflight_single(run: &mut Run<'_>, s: &SingleCell) -> Result<()> {
    let field = |v| Option::map(v, Field::Config);
    run.job.single = Some(
        prepare(
            &s.cell,
            s.dbu.clone(),
            s.grid.clone(),
            field(s.units.as_ref()),
            field(s.libname.as_ref()),
            field(s.gds_header.as_ref()),
            field(s.netlists.as_ref()),
        )
        .map_err(Failure::config)?,
    );
    Ok(())
}
