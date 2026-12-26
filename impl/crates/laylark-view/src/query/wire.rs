//! Streaming reply fragments. Hosts own the bounded writer and only publish on success.
use super::*;
use crate::session::control::Name;
use laylark_record::{
    graph::{ExactBox, Extent, LanguageBounds},
    sidecar::ExportId,
};
use std::fmt::{self, Display, Formatter};

struct Optional(Option<u64>);
impl Display for Optional {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(i) => write!(f, "\"{i}\""),
            None => f.write_str("null"),
        }
    }
}
struct Digest(Option<Hash>);
impl Display for Digest {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let Some(hash) = self.0 else { return f.write_str("null") };
        f.write_str("\"")?;
        for b in hash.0 {
            write!(f, "{b:02x}")?;
        }
        f.write_str("\"")
    }
}

impl Display for Need {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Segment(node, h) => {
                write!(f, r#"{{"need":"segment","node":{node},"hash":{}}}"#, Digest(*h))
            }
            Self::Page(node, page, h) => write!(
                f,
                r#"{{"need":"page","node":{node},"page":{page},"hash":{}}}"#,
                Digest(Some(*h))
            ),
            Self::Companion(node, page) => {
                write!(f, r#"{{"need":"companion","node":{node},"page":{page}}}"#)
            }
            Self::Blob(h) => write!(f, r#"{{"need":"blob","hash":{}}}"#, Digest(Some(*h))),
            Self::Default(node) => write!(f, r#"{{"need":"default","node":{node}}}"#),
            Self::Complete(owner, ordinal) => write!(
                f,
                r#"{{"need":"complete","node":{},"cold":{},"ordinal":"{ordinal}"}}"#,
                owner.node,
                Optional(owner.cold)
            ),
            Self::Routes => f.write_str(r#"{"need":"routes"}"#),
            Self::Identities => f.write_str(r#"{"need":"identities"}"#),
        }
    }
}
fn missing(f: &mut Formatter<'_>, value: Option<Need>) -> fmt::Result {
    if let Some(n) = value { write!(f, "{n}") } else { f.write_str("null") }
}

impl Display for Picks<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let t = self.ticket;
        let stage = match self.stage {
            Stage::Coarse => "coarse",
            Stage::Exact => "exact",
        };
        write!(
            f,
            r#"{{"op":"reply","revision":"{}","view":"{}","request":"{}","group":{},"stage":"{stage}","task_id":"{}","truncated":{},"pending":"#,
            t.stamp.revision, t.stamp.view, t.request, t.group, t.request, self.truncated
        )?;
        missing(f, self.first_missing)?;
        f.write_str(r#","hits":["#)?;
        for (i, hit) in self.hits().iter().enumerate() {
            if i != 0 {
                f.write_str(",")?;
            }
            let kind = match hit.kind {
                Kind::Text => "text",
                Kind::Inst => "inst",
                Kind::Box => "box",
                Kind::El => "el",
            };
            write!(
                f,
                r#"{{"node":{},"kind":"{kind}","ordinal":{},"layers":[[{},{}]],"pending":"#,
                hit.node,
                Optional(hit.ordinal),
                hit.layer.0,
                hit.layer.1
            )?;
            missing(f, hit.pending)?;
            f.write_str(r#","path":["#)?;
            for (i, s) in hit.path.iter().enumerate() {
                if i != 0 {
                    f.write_str(",")?;
                }
                write!(
                    f,
                    r#"{{"owner":{},"element":"{}","child":{},"place_seq":{},"flatten_copy":{},"#,
                    s.owner,
                    s.element,
                    s.child,
                    Optional(s.place_seq),
                    Optional(s.flatten_copy)
                )?;
                match s.array {
                    Some([col, row]) => write!(f, r#""kind":"AREF","col":{col},"row":{row}}}"#)?,
                    None => f.write_str(r#""kind":"SREF"}"#)?,
                }
            }
            f.write_str("]}")?;
        }
        f.write_str("]}")
    }
}

fn exact_box(f: &mut Formatter<'_>, b: &ExactBox) -> fmt::Result {
    write!(f, r#"[["{}","{}"],["{}","{}"]]"#, b[0][0], b[0][1], b[1][0], b[1][1])
}

impl Display for Structure<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"{{"structure_name":{},"segment_hash":{},"spatial_bounds":"#,
            Name(self.structure_name),
            Digest(self.segment_hash)
        )?;
        match self.spatial_bounds {
            Extent::Empty => f.write_str("\"empty\"")?,
            Extent::Unknown => f.write_str("\"unknown\"")?,
            Extent::Known(b) => {
                write!(f, r#"["{}","{}","{}","{}"]"#, b.min[0], b.min[1], b.max[0], b.max[1])?
            }
        }
        f.write_str(r#","declared_bbox":"#)?;
        if let Some(b) = self.declared_bbox {
            exact_box(f, b)?;
        } else {
            f.write_str("null")?;
        }
        f.write_str(r#","language_bounds":"#)?;
        match self.language_bounds {
            Some(LanguageBounds::Known(b)) => {
                f.write_str(r#"{"known":"#)?;
                exact_box(f, b)?;
                f.write_str("}")?;
            }
            Some(LanguageBounds::Empty) => f.write_str("\"empty\"")?,
            Some(LanguageBounds::Uncomputable) => f.write_str("\"uncomputable\"")?,
            Some(LanguageBounds::Unavailable) | None => f.write_str("\"unavailable\"")?,
        }
        f.write_str("}")
    }
}
impl Display for Delta<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            r#"{{"node":{},"before":{},"segment_hash":{},"removed":{},"reuse_from":"#,
            self.node,
            Digest(self.before),
            Digest(self.after),
            self.removed
        )?;
        if let Some(n) = self.reuse_from {
            write!(f, "{n}")?;
        } else {
            f.write_str("null")?;
        }
        f.write_str(r#","structure":"#)?;
        if let Some(s) = self.structure {
            write!(f, "{s}")?;
        } else {
            f.write_str("null")?;
        }
        f.write_str("}")
    }
}
pub(super) fn export(id: ExportId) -> (&'static str, u64) {
    match id {
        ExportId::Generation(n) => ("gen", n),
        ExportId::Trial(n) => ("trial", n),
        ExportId::Aborted(n) => ("aborted", n),
    }
}
fn location(f: &mut Formatter<'_>, p: Option<laylark_record::prov::SourcePosition>) -> fmt::Result {
    if let Some(p) = p {
        write!(
            f,
            r#"{{"file":{},"line":{},"column":{},"byte":{}}}"#,
            p.file,
            p.line,
            p.column,
            Optional(p.byte)
        )
    } else {
        f.write_str("null")
    }
}
impl Display for Trace<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        use laylark_record::prov::OriginKind;
        let (namespace, number) = export(self.export);
        let kind = match self.origin.kind {
            OriginKind::Place => "place",
            OriginKind::RenderPin { .. } => "pin",
            OriginKind::External { .. } => "external",
            OriginKind::Flatten { .. } => "flatten",
            OriginKind::Unknown => return Err(fmt::Error),
        };
        write!(
            f,
            r#"{{"status":"ok","kind":"{kind}","owner":"{namespace}:{number}","node":{},"cold":{},"ordinal":"{}","place_seq":{},"flatten_copy":{},"loc":"#,
            self.owner.node,
            Optional(self.owner.cold),
            self.ordinal,
            Optional(self.origin.origin.place_seq),
            Optional(self.flatten_copy)
        )?;
        location(f, self.loc)?;
        if let OriginKind::External { structure, .. } = self.origin.kind {
            write!(f, r#","original_strname":{},"external_path":"#, Name(structure))?;
            if let Some(p) = self.external_path {
                write!(f, "{}", Name(p.as_bytes()))?;
            } else {
                f.write_str("null")?;
            }
        }
        if matches!(self.origin.kind, OriginKind::RenderPin { .. }) {
            f.write_str(r#","render_loc":"#)?;
            location(f, self.render_loc)?;
            f.write_str(r#","pin_name":"#)?;
            if let Some(name) = self.pin_name {
                write!(f, "{}", Name(name.as_bytes()))?;
            } else {
                f.write_str("null")?;
            }
        }
        if let Some(slot) = self.slot {
            write!(f, r#","slot":{slot}"#)?;
        }
        f.write_str(r#","stack":["#)?;
        for (i, id) in self.stack.iter().enumerate() {
            if i != 0 {
                f.write_str(",")?;
            }
            write!(f, "{id}")?;
        }
        f.write_str(r#"],"cuts":["#)?;
        for (i, cut) in self.cuts().enumerate() {
            if i != 0 {
                f.write_str(",")?;
            }
            write!(
                f,
                r#"{{"first":"{}","end":"{}","place_seq":{},"stack":{},"position":"#,
                cut.elements.start,
                cut.elements.end,
                Optional(cut.source.place_seq),
                cut.source.stack
            )?;
            if let Some(id) = cut.source.position {
                write!(f, "{id}")?;
            } else {
                f.write_str("null")?;
            }
            f.write_str("}")?;
        }
        f.write_str("]}")
    }
}
