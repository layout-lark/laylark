//! G.9 / H.9. Expand ranges with exact endpoints, then bind columns in declaration order.
use super::*;

pub(super) struct Pending {
    pub bare_analysis: bool,
    pub dialect: Dialect,
    pub owner: usize,
    pub name: String,
    pub master: Option<String>,
    pub native: Option<DeviceKind>,
    pub args: Vec<Vec<String>>,
    pub params: Params,
    pub loc: TextLoc,
    pub bus: (char, char),
}
pub(super) fn range<'a>(
    name: &'a str,
    bus: (char, char),
    d: Dialect,
    loc: &TextLoc,
    instance: bool,
) -> Result<(&'a str, Vec<Num>)> {
    let bad = || d.error(loc, "bad-range", format!("invalid range {name}"));
    let Some((base, tail)) = name.split_once(bus.0) else { return Ok((name, vec![])) };
    if !tail.contains(':') {
        if instance {
            let index = tail.strip_suffix(bus.1).ok_or_else(bad)?;
            if base.is_empty() || index.is_empty() || !index.bytes().all(|c| c.is_ascii_digit()) {
                return Err(bad());
            }
        }
        return Ok((name, vec![]));
    }
    let mut parts = tail.strip_suffix(bus.1).ok_or_else(bad)?.split(':');
    let integer = |s: &str| {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        Num::parse_int(s, 10).map_err(|_| bad())
    };
    let mut a = integer(parts.next().ok_or_else(bad)?)?;
    let b = integer(parts.next().ok_or_else(bad)?)?;
    let step = integer(parts.next().unwrap_or("1"))?;
    if parts.next().is_some() || step.is_zero() || base.is_empty() {
        return Err(bad());
    }
    let n = (&a - &b).abs().floor_div(&step).map_err(|_| bad())?;
    if n >= Num::from(65536) {
        return Err(limit(loc, "limit:sequence-length"));
    }
    let step = if a > b { -&step } else { step };
    let mut out = Vec::new();
    let len = usize::try_from(n.to_i64().ok_or_else(bad)?).map_err(|_| bad())? + 1;
    reserve(&mut out, len, loc)?;
    for _ in 0..len {
        out.push(a.clone());
        a = &a + &step;
    }
    Ok((base, out))
}
pub(super) struct Budget(u64);
impl Budget {
    pub(super) fn new() -> Self {
        Self(1_000_000)
    }
    fn reserve(&mut self, n: u64, loc: &TextLoc) -> Result<()> {
        self.0 = self.0.checked_sub(n).ok_or_else(|| limit(loc, "limit:sequence-length"))?;
        Ok(())
    }
}

pub(super) fn expand(
    budget: &mut Budget,
    word: &str,
    bus: (char, char),
    d: Dialect,
    loc: &TextLoc,
) -> Result<Vec<String>> {
    let mut nets = Vec::new();
    for net in word.split(',') {
        if net.is_empty() {
            return Err(d.error(loc, "bad-bus", "empty bus element"));
        }
        let (base, indices) = range(net, bus, d, loc, false)?;
        budget.reserve((indices.len() as u64).max(1), loc)?;
        reserve(&mut nets, indices.len().max(1), loc)?;
        if indices.is_empty() {
            nets.push(d.name(net));
        } else {
            for i in indices {
                nets.push(format!("{}{}{i}{}", d.name(base), bus.0, bus.1))
            }
        }
    }
    Ok(nets)
}
pub(super) fn finish(
    nl: &mut Netlist,
    models: BTreeMap<String, DeviceKind>,
    pending: Vec<Pending>,
    mut budget: Budget,
) -> Result<()> {
    let defs: BTreeMap<_, _> =
        nl.subckts.iter().enumerate().map(|(i, s)| (s.name.clone(), i)).collect();
    let folded: BTreeSet<_> = defs.keys().chain(models.keys()).map(|k| k.to_lowercase()).collect();
    let mut taken = BTreeSet::new();
    for Pending {
        dialect: d,
        owner,
        name,
        master,
        native,
        args,
        params,
        loc,
        bus,
        bare_analysis,
    } in pending
    {
        if bare_analysis
            && master.as_ref().is_some_and(|name| {
                !defs.get(name).is_some_and(|&id| nl.subckts[id].ports.is_empty())
                    && !models.contains_key(name)
            })
        {
            continue;
        }
        let (base, indices) = range(&name, bus, d, &loc, true)?;
        for key in std::iter::once(base.to_owned())
            .chain(indices.iter().map(|i| format!("{base}{}{i}{}", bus.0, bus.1)))
        {
            if !taken.insert((owner, key.clone())) {
                return Err(d.error(&loc, "duplicate-instance", key));
            }
        }
        let mut def = None;
        let target = if let Some(kind) = native {
            Target::Device { kind, model: master }
        } else {
            let name = master.ok_or_else(|| d.error(&loc, "bad-instance", "missing master"))?;
            if let Some(&i) = defs.get(&name) {
                def = Some(&nl.subckts[i]);
                Target::Subckt(name)
            } else {
                if d == Dialect::Cdl
                    && !models.contains_key(&name)
                    && folded.contains(&name.to_lowercase())
                {
                    return Err(d.error(&loc, "case-mismatch", name));
                }
                Target::Device {
                    kind: models.get(&name).copied().unwrap_or(DeviceKind::Other),
                    model: Some(name),
                }
            }
        };
        let bad = || d.error(&loc, "port-width", format!("port width mismatch for {name}"));
        let mut elements = Vec::new();
        reserve(&mut elements, indices.len().max(1), &loc)?;
        if indices.is_empty() {
            let mut port_nets = Vec::new();
            for group in args {
                reserve(&mut port_nets, group.len(), &loc)?;
                port_nets.extend(group);
            }
            if def.is_some_and(|s| s.ports.len() != port_nets.len()) {
                return Err(bad());
            }
            elements.push(Element { index: None, port_nets });
        } else {
            let n = indices.len();
            if def.is_some_and(|s| s.widths.len() != args.len()) {
                return Err(bad());
            }
            let width = def.map_or(args.len(), |s| s.ports.len());
            budget.reserve((n as u64).saturating_mul((width as u64).max(1)), &loc)?;
            for (k, index) in indices.into_iter().enumerate() {
                let mut port_nets = Vec::new();
                reserve(&mut port_nets, width, &loc)?;
                for (col, arg) in args.iter().enumerate() {
                    let w = def.map_or(1, |s| s.widths[col]);
                    if arg.len() == w {
                        port_nets.extend_from_slice(arg)
                    } else if w.checked_mul(n) == Some(arg.len()) {
                        port_nets.extend_from_slice(&arg[k * w..(k + 1) * w])
                    } else {
                        return Err(bad());
                    }
                }
                elements.push(Element { index: Some(index), port_nets });
            }
        }
        reserve(&mut nl.subckts[owner].members, 1, &loc)?;
        nl.subckts[owner].members.push(Member {
            dialect: d,
            name: base.to_owned(),
            target,
            loc,
            params,
            elements,
        });
    }
    check_cycles(nl, &defs)
}

/// Iterative DFS keeps long, acyclic definition chains off the WASI call stack.
fn check_cycles(nl: &Netlist, defs: &BTreeMap<String, usize>) -> Result<()> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Active,
        Done,
    }
    let mut state = Vec::new();
    reserve(&mut state, nl.subckts.len(), &nl.loc)?;
    state.resize(nl.subckts.len(), State::New);
    for root in 0..nl.subckts.len() {
        if state[root] != State::New {
            continue;
        }
        state[root] = State::Active;
        let mut stack = vec![(root, nl.subckts[root].members.iter())];
        while let Some((id, members)) = stack.last_mut() {
            let Some(m) = members.next() else {
                state[*id] = State::Done;
                stack.pop();
                continue;
            };
            let Target::Subckt(name) = &m.target else { continue };
            let child = defs[name];
            match state[child] {
                State::Active => {
                    return Err(m.dialect.error(
                        &m.loc,
                        "recursive-subckt",
                        format!("{} recursively instantiates {name}", m.name),
                    ));
                }
                State::New => {
                    state[child] = State::Active;
                    reserve(&mut stack, 1, &m.loc)?;
                    stack.push((child, nl.subckts[child].members.iter()));
                }
                State::Done => (),
            }
        }
    }
    Ok(())
}
