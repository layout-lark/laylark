//! Streaming I-07 control output. All variable fields here are integers or closed enums.
use super::{Reason, Report, Target};
use std::fmt;

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = self.key;
        let scope = self.scope;
        let b = scope.covered_box;
        let reason = match self.reason {
            Reason::Vector => "vector",
            Reason::CacheBypass => "cache_bypass",
            Reason::Memory => "memory",
            Reason::Credit => "credit",
            Reason::Precision => "precision",
            Reason::Missing => "missing",
            Reason::Unsupported => "unsupported",
        };
        write!(
            f,
            r#"{{"op":"report","revision":"{}","view":"{}","request":"{}","tx_id":"{}","#,
            key.stamp.revision, key.stamp.view, key.request, key.tx_id
        )?;
        write!(
            f,
            r#""covered_box":["{}","{}","{}","{}"],"layer":[{},{}],"group":{},"#,
            b.min[0], b.min[1], b.max[0], b.max[1], scope.layer.0, scope.layer.1, scope.group
        )?;
        match scope.target {
            Target::Page { node, page, kinds } => {
                write!(f, r#""target":"page","node":{node},"page":{page},"kinds":{kinds},"#)?
            }
            Target::Vectors => write!(f, r#""target":"vectors","#)?,
            Target::Tiles { plane_mask } => {
                write!(f, r#""target":"tiles","plane_mask":{plane_mask},"#)?
            }
        }
        write!(f, r#""step":{},"reason":"{}","complete":{}}}"#, scope.step, reason, self.complete)
    }
}
