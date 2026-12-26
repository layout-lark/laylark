//! E.3 expression references are scoped to one operand, in completion order.
use super::*;
use laylark_diag::codes::{E15_1, E15_2};

#[derive(Debug)]
pub(crate) enum Node {
    Raw(Layer),
    Named(String, usize),
    Chip,
    And(usize, usize),
    Or(usize, usize),
    Not(usize, usize),
    Size { grow: bool, input: usize, x: Num, y: Num },
}
#[derive(Debug)]
pub(crate) struct Via {
    pub via: usize,
    pub joins: Vec<usize>,
    pub to: usize,
    pub stop: Option<usize>,
    pub within: Option<usize>,
}
#[derive(Default, Debug)]
pub struct Rules {
    pub(crate) nodes: Vec<Node>,
    pub(crate) conductors: Vec<usize>,
    pub(crate) cuts: Vec<Option<usize>>,
    pub(crate) vias: Vec<Via>,
    pub(crate) pins: Vec<(Layer, Vec<usize>)>,
}
fn rule_error(e: Error, via: bool) -> Error {
    match e {
        Error::InvalidEvidence(s) => {
            Error::Diagnostic(Box::new(Diagnostic::error(if via { E15_2 } else { E15_1 }, s)))
        }
        _ => e,
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Conductor<'a> {
    Raw(&'a Layer),
    Derived(&'a str),
}
impl Rules {
    /// Index in the E.3 conductor declaration order, shared by both graphs.
    pub fn conductor(&self, id: usize) -> Option<Conductor<'_>> {
        match &self.nodes[*self.conductors.get(id)?] {
            Node::Raw(l) => Some(Conductor::Raw(l)),
            Node::Named(s, _) => Some(Conductor::Derived(s)),
            _ => None,
        }
    }
    pub fn conductor_count(&self) -> usize {
        self.conductors.len()
    }

    /// Returns all physical/special layers covered by this connectivity table:
    /// positive raw layer sources of declared conductors unioned with `pin_map` source layers.
    pub fn covered_layers(&self) -> std::collections::BTreeSet<Layer> {
        let mut pos: Vec<std::collections::BTreeSet<Layer>> = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            let set = match n {
                Node::Raw(l) => std::collections::BTreeSet::from([l.clone()]),
                Node::Named(_, a) | Node::Size { input: a, .. } | Node::Not(a, _) => {
                    pos[*a].clone()
                }
                Node::And(a, b) | Node::Or(a, b) => pos[*a].union(&pos[*b]).cloned().collect(),
                Node::Chip => std::collections::BTreeSet::new(),
            };
            pos.push(set);
        }
        let mut out = std::collections::BTreeSet::new();
        for &c in &self.conductors {
            out.extend(pos[c].iter().cloned());
        }
        for (pin_layer, _) in &self.pins {
            out.insert(pin_layer.clone());
        }
        out
    }

    pub fn from_evidence(ctx: &mut GeomContext, e: &CheckEvidence) -> Result<Option<Self>> {
        match e.fields().get("connectivity_rules") {
            Some(Value::Null) => Ok(None),
            Some(v) => Self::decode(ctx, v).map(Some),
            None => Err(Invalid("connectivity_rules")),
        }
    }
    pub fn decode(ctx: &mut GeomContext, v: &Value) -> Result<Self> {
        Self::table(ctx, v).map_err(|e| rule_error(e, false))
    }
    fn table(c: &mut GeomContext, v: &Value) -> Result<Self> {
        let mut r = Self::default();
        for d in arr(field(v, "derive")?)? {
            let name = string(field(d, "name")?)?;
            c.work(r.nodes.len() as u64 + 1)?;
            if name.is_empty() || r.nodes.iter().any(|n| matches!(n,Node::Named(s,_) if s==name)) {
                return Err(Invalid("derived name"));
            }
            let root = r.expr(c, field(d, "expr")?)?;
            push(&mut r.nodes, Node::Named(text(name)?, root))?;
        }
        for x in arr(field(v, "conductors")?)? {
            let id = r.reference(c, x)?;
            if r.conductors.contains(&id) {
                return Err(Invalid("duplicate conductor"));
            }
            push(&mut r.conductors, id)?;
            push(&mut r.cuts, None)?;
        }
        if r.conductors.is_empty() {
            return Err(Invalid("no conductors"));
        }
        for entry in arr(field(v, "stop")?)? {
            let [i, m] = arr(entry)? else { return Err(Invalid("stop")) };
            let n = index(unsigned(i)?)?;
            let mask = r.mask(c, m)?.ok_or(Invalid("empty stop"))?;
            if r.cuts.get_mut(n).ok_or(Invalid("stop conductor"))?.replace(mask).is_some() {
                return Err(Invalid("duplicate stop"));
            }
        }
        for entry in arr(field(v, "pin_map")?)? {
            let [l, targets] = arr(entry)? else { return Err(Invalid("pin_map")) };
            let l = Layer::decode(l)?;
            c.work(r.pins.len() as u64 + 1)?;
            if r.pins.iter().any(|(k, _)| *k == l) {
                return Err(Invalid("duplicate pin layer"));
            }
            let targets = r.targets(c, targets)?;
            push(&mut r.pins, (l, targets))?;
        }
        for x in arr(field(v, "connect")?).map_err(|e| rule_error(e, true))? {
            let via = r.via(c, x).map_err(|e| rule_error(e, true))?;
            push(&mut r.vias, via)?;
        }
        Ok(r)
    }
    fn via(&mut self, c: &mut GeomContext, v: &Value) -> Result<Via> {
        Ok(Via {
            via: self.reference(c, field(v, "via")?)?,
            joins: self.targets(c, field(v, "joins")?)?,
            to: self.target(c, field(v, "to")?)?,
            stop: self.mask(c, v.get("stop").unwrap_or(&Value::Null))?,
            within: self.mask(c, v.get("within").unwrap_or(&Value::Null))?,
        })
    }
    fn target(&mut self, c: &mut GeomContext, v: &Value) -> Result<usize> {
        let id = self.reference(c, v)?;
        self.conductors.iter().position(|n| *n == id).ok_or(Invalid("undeclared conductor"))
    }
    fn targets(&mut self, c: &mut GeomContext, v: &Value) -> Result<Vec<usize>> {
        let mut ids = Vec::new();
        for t in arr(v)? {
            push(&mut ids, self.target(c, t)?)?
        }
        if ids.is_empty() {
            return Err(Invalid("empty targets"));
        }
        Ok(ids)
    }
    fn reference(&mut self, c: &mut GeomContext, v: &Value) -> Result<usize> {
        c.work(self.nodes.len() as u64 + 1)?;
        if let Some(name) = v.get("derived") {
            let name = string(name)?;
            return self
                .nodes
                .iter()
                .position(|n| matches!(n,Node::Named(s,_) if s==name))
                .ok_or(Invalid("unknown derived layer"));
        }
        let l = Layer::decode(v)?;
        if let Some(i) = self.nodes.iter().position(|n| matches!(n,Node::Raw(k) if *k==l)) {
            return Ok(i);
        }
        let i = self.nodes.len();
        push(&mut self.nodes, Node::Raw(l))?;
        Ok(i)
    }
    fn mask(&mut self, c: &mut GeomContext, v: &Value) -> Result<Option<usize>> {
        if matches!(v, Value::Null) {
            return Ok(None);
        }
        let start = self.nodes.len();
        let id = self.expr(c, v)?;
        if self.nodes[start..].iter().any(|n| !matches!(n, Node::Or(..) | Node::Raw(_))) {
            return Err(Invalid("mask must be a union of layer references"));
        }
        Ok(Some(id))
    }
    fn expr(&mut self, c: &mut GeomContext, v: &Value) -> Result<usize> {
        let mut pending = Vec::new();
        let mut done = Vec::new();
        let mut ids = Vec::new();
        push(&mut pending, (v, false))?;
        while let Some((item, finish)) = pending.pop() {
            c.work(1)?;
            if let Some(i) = item.get("expr_ref") {
                push(
                    &mut ids,
                    *done.get(index(unsigned(i)?)?).ok_or(Invalid("expression reference"))?,
                )?;
            } else if let Some(op) = item.get("op") {
                let args = arr(field(item, "args")?)?;
                if !finish {
                    push(&mut pending, (item, true))?;
                    for arg in args.iter().rev() {
                        push(&mut pending, (arg, false))?
                    }
                    continue;
                }
                let start = ids.len().checked_sub(args.len()).ok_or(Invalid("operands"))?;
                let node = match (string(op)?, &ids[start..]) {
                    ("chip", []) => Node::Chip,
                    ("and", [a, b]) => Node::And(*a, *b),
                    ("or", [a, b]) => Node::Or(*a, *b),
                    ("not", [a, b]) => Node::Not(*a, *b),
                    (op @ ("grow" | "shrink"), [a]) => {
                        let [x, y] = arr(field(item, "distance")?)? else {
                            return Err(Invalid("distance"));
                        };
                        let (x, y) = (number(x)?, number(y)?);
                        if x < 0.into() || y < 0.into() {
                            return Err(Invalid("negative distance"));
                        }
                        Node::Size { grow: op == "grow", input: *a, x, y }
                    }
                    _ => return Err(Invalid("derived operator")),
                };
                ids.truncate(start);
                push(&mut done, self.nodes.len())?;
                push(&mut ids, self.nodes.len())?;
                push(&mut self.nodes, node)?;
            } else {
                push(&mut ids, self.reference(c, item)?)?
            }
        }
        ids.pop().ok_or(Invalid("empty expression"))
    }
}
