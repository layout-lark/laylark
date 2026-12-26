//! Relative identities for generation caching (14.2.5, 14.4.1).
use super::*;
use laylark_diag::Kind;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Controlled {
    Val(Num),
    Uneval(Unresolved),
}

/// Path-free identity of a failed read. Keep the programs that were actually
/// entered, including caller-side overrides. No diagnostics or bindings escape.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unresolved {
    pub code: String,
    programs: Vec<(Dialect, String, Option<Program>)>,
}

fn controlled(value: Result<Num>, trace: Vec<&Parameter>) -> Result<Controlled> {
    match value {
        Ok(n) => Ok(Controlled::Val(n)),
        Err(e) if e.kind == Kind::Adapter || e.code.as_str() == "E14-6" => {
            let mut programs = Vec::new();
            for p in trace {
                reserve(&mut programs, 1, &p.loc)?;
                programs.push((p.dialect, p.name.clone(), p.value.clone()));
            }
            Ok(Controlled::Uneval(Unresolved { code: e.code.as_str().to_owned(), programs }))
        }
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Collection {
    Params,
    Devices,
    Instances,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Relative {
    Subckt(String, Vec<String>),
    // Terminal roles are determined uniquely by kind and ordered local nets.
    Device(DeviceKind, Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ElementKey {
    relative: Relative,
    // Effective declaration determines whether an uppercase lookup falls back.
    params: Vec<(String, bool, Controlled)>,
    count: Controlled,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Element(ElementKey, Vec<String>),
    // A single declaration shares its program, parameter environment and
    // count across all elements. Only indices and local leaf nets vary.
    Group(ElementKey, std::sync::Arc<Vec<(Num, Vec<String>)>>),
}

/// Opaque ordered identity. Equality compares the entire typed tuple.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CacheKey {
    h_nl: [u8; 16],
    rounding: Option<Num>,
    owner: Owner,
    collection: Option<Collection>,
}

impl View<'_> {
    pub fn controlled_param(&self, name: &str) -> Result<Controlled> {
        let mut trace = Vec::new();
        controlled(self.eval_param(name, &mut ReadMode::Probe(&mut trace)), trace)
    }

    pub fn controlled_count(&self) -> Result<Controlled> {
        let mut trace = Vec::new();
        controlled(self.eval_count(&mut ReadMode::Probe(&mut trace)), trace)
    }

    /// G.5.3 only tests the presence of declarations in callers. Keep
    /// names that can collide with a reachable non-overridden default.
    fn descendant_conflicts(&self, sub: &Subckt) -> Result<Vec<String>> {
        let mut ancestors = BTreeSet::new();
        for f in &self.frames[..self.frames.len() - 1] {
            if let Some(parent) = f.sub {
                ancestors.extend(parent.params.iter().map(|p| p.name.as_str()));
            }
        }
        // These declarations are already present on every path through sub.
        for p in self.nl.params.iter().chain(&sub.params) {
            ancestors.remove(p.name.as_str());
        }
        if ancestors.is_empty() {
            return Ok(vec![]);
        }
        let mut conflicts = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut stack = vec![sub];
        while let Some(parent) = stack.pop() {
            for m in &parent.members {
                let Target::Subckt(name) = &m.target else { continue };
                let Some(child) = self.nl.subckts.iter().find(|s| s.name == *name) else {
                    continue;
                };
                for p in &child.params {
                    if p.dialect != Dialect::Spectre
                        && ancestors.contains(p.name.as_str())
                        && !m.params.iter().any(|arg| arg.name == p.name)
                    {
                        conflicts.insert(p.name.clone());
                    }
                }
                if visited.insert(name) {
                    reserve(&mut stack, 1, &m.loc)?;
                    stack.push(child);
                }
            }
        }
        Ok(conflicts.into_iter().collect())
    }

    fn element_key(&self) -> Result<ElementKey> {
        let relative = if let Some(s) = self.definition() {
            Relative::Subckt(s.name.clone(), self.descendant_conflicts(s)?)
        } else if let Some((Member { target: Target::Device { kind, model }, .. }, _)) =
            self.binding()
        {
            Relative::Device(*kind, model.clone())
        } else {
            return Err(Box::new(
                Diagnostic::error(
                    codes::E5_1,
                    "a netlist root or its collections cannot enter a cell",
                )
                .at(self.loc().clone()),
            ));
        };
        let mut params = Vec::new();
        for p in self.parameters() {
            reserve(&mut params, 1, &p.loc)?;
            params.push((
                p.name.clone(),
                p.dialect != Dialect::Spectre,
                self.controlled_param(&p.name)?,
            ));
        }
        Ok(ElementKey { relative, params, count: self.controlled_count()? })
    }

    pub fn cache_key(&self) -> Result<CacheKey> {
        Ok(CacheKey {
            h_nl: self.nl.h_nl.bytes(),
            rounding: self.nl.rounding.clone(),
            owner: Owner::Element(
                self.element_key()?,
                self.binding()
                    .filter(|_| self.definition().is_none())
                    .map_or_else(Vec::new, |(_, e)| e.port_nets.clone()),
            ),
            collection: None,
        })
    }

    pub fn collection_key(&self, collection: Collection) -> Result<CacheKey> {
        if self.binding().is_some()
            && self.definition().is_none()
            && collection != Collection::Params
        {
            return Err(missing(self.loc(), "device collection"));
        }
        Ok(CacheKey { collection: Some(collection), ..self.cache_key()? })
    }

    pub fn group_key(&self, name: &str) -> Result<CacheKey> {
        let member = self.lookup(name)?;
        let first = member
            .elements
            .first()
            .filter(|e| e.index.is_some())
            .ok_or_else(|| missing(&member.loc, "array index"))?;
        let leaf = matches!(member.target, Target::Device { .. });
        // Fixed cross-target accounting, independent of pointer width. Charge
        // the variable part before allocating it or evaluating any parameter.
        let over = || limit(&member.loc, "limit:netlist-memory");
        let mut remaining = 8_u64 * 1024 * 1024;
        for e in &member.elements {
            remaining = remaining.checked_sub(64).ok_or_else(over)?;
            if leaf {
                for net in &e.port_nets {
                    remaining = remaining
                        .checked_sub(32)
                        .and_then(|r| r.checked_sub(net.len() as u64))
                        .ok_or_else(over)?;
                }
            }
        }
        let mut keys = Vec::new();
        reserve(&mut keys, member.elements.len(), &member.loc)?;
        for e in &member.elements {
            let index = e.index.as_ref().ok_or_else(|| missing(&member.loc, "array index"))?;
            let mut nets = Vec::new();
            if leaf {
                reserve(&mut nets, e.port_nets.len(), &member.loc)?;
                for net in &e.port_nets {
                    let mut copy = String::new();
                    copy.try_reserve_exact(net.len()).map_err(|_| over())?;
                    copy.push_str(net);
                    nets.push(copy);
                }
            }
            keys.push((index.clone(), nets));
        }
        let shared = self.child(member, first).element_key()?;
        Ok(CacheKey {
            h_nl: self.nl.h_nl.bytes(),
            rounding: self.nl.rounding.clone(),
            owner: Owner::Group(shared, keys.into()),
            collection: None,
        })
    }
}
