//! Intern immutable layer expressions by their exact, ordered operands.
//! All edges point to earlier nodes. Neither comparison nor drop walks a tree.
use super::*;
use assertions::bad_rule;
use delivery::{arr, int, layer, obj, text};
use laylark_evidence::Value as V;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Layer(laylark_layout::Layer),
    Named(String, u32),
    Chip,
    Offset(&'static str, u32, Num, Num),
    Binary(&'static str, u32, u32),
}

#[derive(Default)]
pub(super) struct Nodes {
    keys: BTreeMap<Arc<Node>, u32>,
    nodes: Vec<Arc<Node>>,
}

impl Nodes {
    fn get(&self, key: u32) -> Result<&Node> {
        self.nodes.get(key as usize).map(Arc::as_ref).ok_or_else(bad_rule)
    }

    pub(super) fn named(&self, key: u32) -> bool {
        matches!(self.get(key), Ok(Node::Named(..)))
    }

    pub(super) fn definition(&self, key: u32) -> Result<(&str, u32)> {
        let Node::Named(name, expr) = self.get(key)? else { return Err(bad_rule()) };
        Ok((name, *expr))
    }

    // E.3 back references are local to one expression. Number only anonymous
    // operators, at completion, visiting the left operand first.
    pub(super) fn encode(&self, budget: &mut crate::Budget<'_>, root: u32) -> Result<V> {
        let mut done = BTreeMap::new();
        let mut values = Vec::new();
        let mut tasks = vec![(root, false)];
        while let Some((key, finish)) = tasks.pop() {
            budget.step()?;
            let node = self.get(key)?;
            if !finish {
                budget.reserve(384)?;
                values.try_reserve(1).map_err(|_| limit("memory"))?;
                if let Some(index) = done.get(&key) {
                    values.push(obj([("expr_ref", int(index))]));
                    continue;
                }
                match node {
                    Node::Layer(l) => {
                        budget.reserve(l.number().bit_size())?;
                        values.push(layer(l));
                        continue;
                    }
                    Node::Named(name, _) => {
                        budget.reserve(name.len() as u64)?;
                        values.push(obj([("derived", text(name)), ("_definition", int(key))]));
                        continue;
                    }
                    _ => {}
                }
                tasks.try_reserve(3).map_err(|_| limit("memory"))?;
                tasks.push((key, true));
                match node {
                    Node::Offset(_, x, ..) => tasks.push((*x, false)),
                    Node::Binary(_, x, y) => tasks.extend([(*y, false), (*x, false)]),
                    _ => {}
                }
                continue;
            }
            let mut pop = || values.pop().ok_or_else(bad_rule);
            let row = match node {
                Node::Chip => obj([("op", text("chip")), ("args", arr([]))]),
                Node::Binary(op, ..) => {
                    let y = pop()?;
                    let x = pop()?;
                    obj([("op", text(*op)), ("args", arr([x, y]))])
                }
                Node::Offset(op, _, dx, dy) => {
                    for n in [dx, dy] {
                        budget.reserve(
                            n.bit_size()
                                .checked_mul(4)
                                .and_then(|b| b.checked_add(320))
                                .ok_or_else(|| limit("memory"))?,
                        )?;
                    }
                    obj([
                        ("op", text(*op)),
                        ("args", arr([pop()?])),
                        ("distance", arr([V::from(dx), V::from(dy)])),
                    ])
                }
                _ => return Err(bad_rule()),
            };
            done.insert(key, done.len() as u64);
            values.push(row);
        }
        values.pop().ok_or_else(bad_rule)
    }
}

impl Engine<'_, '_> {
    fn intern_layer(&mut self, node: Node) -> Result<u32> {
        let nodes = &mut self.run.job.layers;
        if let Some(key) = nodes.keys.get(&node) {
            return Ok(*key);
        }
        self.run.budget.reserve(256)?;
        let key = u32::try_from(nodes.nodes.len()).map_err(|_| limit("memory"))?;
        nodes.nodes.try_reserve(1).map_err(|_| limit("memory"))?;
        let node = Arc::new(node);
        nodes.keys.insert(node.clone(), key);
        nodes.nodes.push(node);
        Ok(key)
    }

    fn operand(&mut self, id: Id) -> Result<u32> {
        match self.dv(id).map_err(|_| bad_rule())?.as_ref() {
            Domain::Layer(l) if l.datatype() >= 0 => self.intern_layer(Node::Layer(l.clone())),
            Domain::Derived(key) => Ok(*key),
            _ => Err(bad_rule()),
        }
    }

    pub(super) fn derived(&mut self, name: &str, a: &[Id], kw: &[(String, Id)]) -> Result<Id> {
        use domain::bind;
        let node = match name {
            "derive_layer" => {
                let [k, x] = bind(["name", "expr"], 2, a, kw)?;
                let k = k.ok_or_else(signature)?;
                let name = self.string(k).ok().filter(|s| !s.is_empty()).ok_or_else(bad_rule)?;
                let len = name.len();
                self.run.budget.reserve(len as u64)?;
                let mut name = String::new();
                name.try_reserve_exact(len).map_err(|_| limit("memory"))?;
                name.push_str(self.string(k)?);
                Node::Named(name, self.operand(x.ok_or_else(signature)?)?)
            }
            "chip_bounds" => {
                bind([], 0, a, kw)?;
                Node::Chip
            }
            "layer_grow" | "layer_shrink" => {
                let [x, dx, dy] = bind(["a", "dx", "dy?"], 3, a, kw)?;
                let dx = self.scalar(dx).map_err(|_| bad_rule())?;
                let dy =
                    self.optional_number(dy).map_err(|_| bad_rule())?.unwrap_or_else(|| dx.clone());
                if dx < Num::ZERO || dy < Num::ZERO {
                    return Err(bad_rule());
                }
                Node::Offset(
                    if name == "layer_grow" { "grow" } else { "shrink" },
                    self.operand(x.ok_or_else(signature)?)?,
                    dx,
                    dy,
                )
            }
            _ => {
                let op = match name {
                    "layer_and" => "and",
                    "layer_or" => "or",
                    "layer_not" => "not",
                    _ => return Err(bad_rule()),
                };
                let [x, y] = bind(["a", "b"], 2, a, kw)?;
                Node::Binary(
                    op,
                    self.operand(x.ok_or_else(signature)?)?,
                    self.operand(y.ok_or_else(signature)?)?,
                )
            }
        };
        let id = self.intern_layer(node)?;
        self.domain(Domain::Derived(id))
    }

    // Outside a definition only physical/special or declared named layers
    // can occur. The declaration table checks the private key before export.
    fn endpoint(&mut self, id: Id) -> Result<u32> {
        let key = self.operand(id)?;
        if matches!(self.run.job.layers.get(key)?, Node::Layer(_) | Node::Named(..)) {
            Ok(key)
        } else {
            Err(bad_rule())
        }
    }

    fn endpoints(&mut self, id: Id) -> Result<Vec<u32>> {
        let Data::List(xs) = self.data(id) else { return Ok(vec![self.endpoint(id)?]) };
        let n = xs.len();
        self.run.budget.reserve((n as u64).checked_mul(32).ok_or_else(|| limit("memory"))?)?;
        let mut out = Vec::new();
        out.try_reserve_exact(n).map_err(|_| limit("memory"))?;
        for j in 0..n {
            self.run.budget.step()?;
            let Data::List(xs) = self.data(id) else { return Err(bad_rule()) };
            out.push(self.endpoint(*xs.get(j).ok_or_else(bad_rule)?)?);
        }
        Ok(out)
    }

    pub(super) fn rule_ref(&mut self, id: Id) -> Result<V> {
        let key = self.endpoint(id)?;
        self.run.job.layers.encode(&mut self.run.budget, key)
    }

    pub(super) fn rule_refs(&mut self, id: Id) -> Result<Vec<V>> {
        let keys = self.endpoints(id)?;
        let mut out = Vec::new();
        out.try_reserve_exact(keys.len()).map_err(|_| limit("memory"))?;
        for key in keys {
            out.push(self.run.job.layers.encode(&mut self.run.budget, key)?);
        }
        Ok(out)
    }

    pub(super) fn blocker(&mut self, id: Id) -> Result<V> {
        let mut parts = self.endpoints(id)?;
        // Pairwise balanced union, in source order.
        while parts.len() > 1 {
            let mut next = Vec::new();
            next.try_reserve_exact(parts.len().div_ceil(2)).map_err(|_| limit("memory"))?;
            let mut iter = parts.into_iter();
            while let Some(a) = iter.next() {
                next.push(if let Some(b) = iter.next() {
                    self.run.budget.step()?;
                    self.intern_layer(Node::Binary("or", a, b))?
                } else {
                    a
                });
            }
            parts = next;
        }
        self.run.job.layers.encode(&mut self.run.budget, parts.pop().ok_or_else(bad_rule)?)
    }
}
