use super::*;
use std::fmt::{self, Display, Formatter};

pub struct Publication<'a> {
    pub batch: Batch<'a>,
    pub report: Report,
    pub stats: Stats,
    pub quality: Quality,
}

/// Stream the JSON envelope into a bounded host writer. Binary payloads
/// borrow their batch and remain charged until the batch is dropped.
pub enum Message<'a> {
    Begin(Begin, Quality),
    Frame(Key, u64, &'a [u8]),
    Commit(Key, u64),
    Cancelled(Cancelled),
    Report(Report),
}
impl Publication<'_> {
    pub fn messages(&self) -> impl Iterator<Item = Message<'_>> {
        let key = self.batch.begin.key;
        let mut begin = self.batch.begin;
        let count = self.batch.frames().len() as u64;
        begin.expected = Some(count);
        std::iter::once(Message::Report(self.report))
            .chain(std::iter::once(Message::Begin(begin, self.quality)))
            .chain(
                (0u64..)
                    .zip(self.batch.frames())
                    .map(move |(i, f)| Message::Frame(key, i, f.bytes())),
            )
            .chain(std::iter::once(Message::Commit(key, count)))
    }
}
impl Message<'_> {
    pub fn binary(&self) -> Option<&[u8]> {
        match self {
            Self::Frame(_, _, b) => Some(b),
            _ => None,
        }
    }
}
impl Display for Message<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let (op, k) = match self {
            Self::Begin(b, _) => ("tx_begin", b.key),
            Self::Frame(k, ..) => ("frame", *k),
            Self::Commit(k, _) => ("tx_commit", *k),
            Self::Cancelled(c) => (Cancelled::NAME, c.key),
            Self::Report(r) => return r.fmt(f),
        };
        write!(
            f,
            r#"{{"op":"{op}","revision":"{}","view":"{}","request":"{}","tx_id":"{}""#,
            k.stamp.revision, k.stamp.view, k.request, k.tx_id
        )?;
        match self {
            Self::Begin(b, q) => {
                let s = b.scope;
                let area = s.covered_box;
                write!(
                    f,
                    r#","covered_box":["{}","{}","{}","{}"],"layer":[{},{}],"group":{},"step":{},"preview":{}"#,
                    area.min[0],
                    area.min[1],
                    area.max[0],
                    area.max[1],
                    s.layer.0,
                    s.layer.1,
                    s.group,
                    s.step,
                    *q == Quality::Preview
                )?;
                match b.expected {
                    Some(n) => write!(f, r#","expected":"{n}""#)?,
                    None => f.write_str(r#","expected":null"#)?,
                }
                match s.target {
                    Target::Page { node, page, kinds } => write!(
                        f,
                        r#","target":"page","node":{node},"page":{page},"kinds":{kinds}"#
                    )?,
                    Target::Vectors => write!(f, r#","target":"vectors","kinds":{VECTOR_KINDS}"#)?,
                    Target::Tiles { plane_mask } => {
                        write!(f, r#","target":"tiles","plane_mask":{plane_mask}"#)?
                    }
                }
            }
            Self::Frame(_, n, _) => write!(f, r#","sequence":"{n}""#)?,
            Self::Commit(_, n) => write!(f, r#","count":"{n}","complete":true"#)?,
            _ => {}
        }
        f.write_str("}")
    }
}
