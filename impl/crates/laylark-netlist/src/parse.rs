use super::*;
use crate::bind::{Pending, expand};
use laylark_diag::VPath;

fn classify(d: Dialect, t: &str) -> DeviceKind {
    use DeviceKind::*;
    if d == Dialect::Spectre {
        match t {
            "mos1" | "mos2" | "mos3" | "ekv" => Mos,
            _ if ["bsim", "psp", "hisim"].iter().any(|p| t.starts_with(p)) => Mos,
            "resistor" => Res,
            "capacitor" => Cap,
            "diode" => Diode,
            "inductor" => Ind,
            "bjt" | "vbic" => Bjt,
            _ => Other,
        }
    } else {
        match t.to_ascii_lowercase().as_str() {
            "nmos" | "pmos" => Mos,
            t if t.starts_with("bsim") => Mos,
            "r" | "res" => Res,
            "c" | "cap" => Cap,
            "l" | "ind" => Ind,
            "d" | "diode" => Diode,
            "npn" | "pnp" => Bjt,
            _ => Other,
        }
    }
}

/// Parse one self-contained main file. Use Snapshots::open for includes or section selection.
pub fn parse(path: VPath, bytes: &[u8], d: Dialect) -> Result<Netlist> {
    let (loc, lines) = source::selected(path, bytes, d, None, None)?;
    for line in &lines {
        if source::include(line)?.is_some() {
            return Err(line.dialect.error(
                &line.loc,
                "include-needs-host",
                "use Snapshots::open for includes",
            ));
        }
    }
    let h_nl = open::hash(&laylark_diag::Loc::from(loc.clone()), |state| {
        state.update(
            format!("{}\0\0{}\0{}\0\0{}\0", d.as_str(), 0, loc.path.rel(), bytes.len()).as_bytes(),
        )?;
        state.update(bytes)
    })?;
    build(loc, d, h_nl, lines.into_iter().map(|line| Step::Line(0, line)).chain([Step::End(0)]))
}

pub(super) enum Step {
    Line(u64, lex::Line),
    End(u64),
}

pub(super) fn build(
    loc: TextLoc,
    d: Dialect,
    h_nl: laylark_evidence::Md5Digest,
    steps: impl IntoIterator<Item = Step>,
) -> Result<Netlist> {
    let mut nl = Netlist {
        h_nl,
        loc,
        dialect: d,
        globals: BTreeSet::from(["0".into()]),
        subckts: vec![],
        params: vec![],
        scale: 1.into(),
        rounding: None,
    };
    let mut budget = bind::Budget::new();
    let mut current: Option<(usize, u64)> = None;
    let mut models = BTreeMap::new();
    let mut pending = Vec::new();
    let mut scaled = false;
    for step in steps {
        let (scope, line) = match step {
            Step::Line(scope, line) => (scope, line),
            Step::End(scope) => {
                // A body-only include may leave its caller's subcircuit open.
                if let Some((i, open_scope)) = current
                    && open_scope == scope
                {
                    let sub = &nl.subckts[i];
                    return Err(sub.dialect.error(
                        &sub.loc,
                        "unclosed-subckt",
                        "unclosed subcircuit",
                    ));
                }
                continue;
            }
        };
        let lex::Line { text, loc, dialect: d, mega, bus, title } = line;
        let spectre = d == Dialect::Spectre;
        let text = text.as_str();
        let cut =
            text.find(|c: char| c.is_whitespace() || (spectre && c == '(')).unwrap_or(text.len());
        let (head, rest) = text.split_at(cut);
        let (head, rest) = if spectre && head == "inline" {
            let rest = rest.trim_start();
            rest.split_once(char::is_whitespace)
                .filter(|(key, _)| *key == "subckt")
                .ok_or_else(|| d.error(&loc, "bad-statement", "expected inline subckt"))?
        } else {
            (head, rest.trim_start())
        };
        let key = d.key(head);
        let cmd = key.as_str();
        let bad = || d.error(&loc, "bad-statement", format!("invalid {head} statement"));
        if head.is_empty() {
            return Err(bad());
        }
        let reject =
            || d.error(&loc, "rejected-statement", format!("unsupported {head} statement"));
        if cmd == "simulator" {
            return Err(reject());
        }
        if spectre {
            if cmd.starts_with('.')
                || matches!(
                    cmd,
                    "include"
                        | "section"
                        | "endsection"
                        | "if"
                        | "else"
                        | "function"
                        | "paramset"
                        | "real"
                        | "export"
                        | "subcktmodel"
                )
            {
                return Err(reject());
            }
        } else {
            match cmd {
                ".tran" | ".ac" | ".dc" | ".op" | ".noise" | ".tf" | ".pz" | ".meas"
                | ".measure" | ".save" | ".probe" | ".print" | ".plot" | ".ic" | ".nodeset"
                | ".temp" | ".alter" | ".end" => continue,
                _ if cmd.starts_with("*.") && !matches!(cmd, "*.global" | "*.scale") => continue,
                _ => (),
            }
        }
        let keyword = if spectre {
            cmd
        } else {
            cmd.strip_prefix('.').or_else(|| cmd.strip_prefix("*.")).unwrap_or("")
        };
        if keyword == "model" {
            let mut words = rest.split_whitespace();
            let name = words.next().ok_or_else(bad)?;
            let ty = words
                .next()
                .ok_or_else(bad)?
                .split('(')
                .next()
                .filter(|s| !s.is_empty())
                .ok_or_else(bad)?;
            models.insert(d.name(name), classify(d, ty));
            continue;
        }
        if !spectre && current.is_none() && cmd.starts_with(['v', 'i']) {
            continue;
        }
        let (pos, pairs) = lex::split(rest, d, &loc)?;
        let mut words =
            if spectre { lex::spectre_words(pos, keyword, &loc)? } else { lex::words(pos, &loc)? };
        if matches!(cmd, ".option" | ".opt" | ".options" | "*.scale") {
            let value = if cmd == "*.scale" {
                match rest.trim().to_ascii_lowercase().as_str() {
                    "meter" => 1.into(),
                    "micron" => Num::ratio(1, 1_000_000).map_err(|_| bad())?,
                    _ => return Err(bad()),
                }
            } else {
                let Some((_, v)) = pairs.iter().find(|(k, _)| k.eq_ignore_ascii_case("scale"))
                else {
                    continue;
                };
                let tokens = expr::compile(v, d, mega, &loc)?;
                let [expr::Token::Number(n)] = tokens.as_slice() else { return Err(bad()) };
                n.clone()
            };
            if !value.is_positive() {
                return Err(d.error(&loc, "bad-scale", "scale must be positive"));
            }
            if scaled && value != nl.scale {
                return Err(d.error(&loc, "two-scales", "conflicting scale declarations"));
            }
            scaled = true;
            nl.scale = value;
            continue;
        }
        let mut params = Vec::new();
        for (k, v) in pairs {
            let (v, required) = if spectre && keyword == "parameters" {
                lex::declaration(v, &loc)?
            } else {
                (v, vec![])
            };
            let name = d.key(k);
            put(
                &mut params,
                Parameter {
                    dialect: d,
                    name,
                    loc: loc.clone(),
                    value: Some(expr::compile(v, d, mega, &loc)?.into()),
                },
            )?;
            for name in required {
                put(
                    &mut params,
                    Parameter { dialect: d, name: name.to_owned(), loc: loc.clone(), value: None },
                )?;
            }
        }
        match keyword {
            "global" => {
                if words.is_empty() || !params.is_empty() {
                    return Err(bad());
                }
                nl.globals.extend(words.iter().map(|n| d.name(n)));
                continue;
            }
            "subckt" => {
                if current.is_some() {
                    return Err(d.error(&loc, "nested-subckt", "nested subcircuit"));
                }
                let (name, ports) = words.split_first().ok_or_else(bad)?;
                let name = d.name(name);
                if nl.subckts.iter().any(|s| s.name == name) {
                    return Err(d.error(&loc, "duplicate-subckt", name));
                }
                let mut ports = ports;
                if d == Dialect::Cdl && ports.last() == Some(&"/") {
                    ports = &ports[..ports.len() - 1];
                }
                if ports.contains(&"/") {
                    return Err(bad());
                }
                let mut widths = Vec::new();
                let mut expanded = Vec::new();
                reserve(&mut widths, ports.len(), &loc)?;
                for port in ports {
                    let group = expand(&mut budget, port, bus, d, &loc)?;
                    widths.push(group.len());
                    reserve(&mut expanded, group.len(), &loc)?;
                    expanded.extend(group);
                }
                current = Some((nl.subckts.len(), scope));
                reserve(&mut nl.subckts, 1, &loc)?;
                nl.subckts.push(Subckt {
                    dialect: d,
                    name,
                    ports: expanded,
                    widths,
                    loc,
                    params,
                    members: vec![],
                });
                continue;
            }
            "ends" => {
                let (i, open_scope) = current
                    .take()
                    .ok_or_else(|| d.error(&loc, "stray-ends", "no open subcircuit"))?;
                if open_scope != scope
                    || words.len() > 1
                    || !params.is_empty()
                    || words.first().is_some_and(|n| d.name(n) != nl.subckts[i].name)
                {
                    return Err(d.error(&loc, "ends-mismatch", "subcircuit end mismatch"));
                }
                continue;
            }
            "param" if !spectre => {
                if !words.is_empty() || params.is_empty() {
                    return Err(bad());
                }
            }
            "parameters" if spectre => {
                if (words.is_empty() && params.is_empty())
                    || words.iter().any(|name| !lex::identifier(name))
                {
                    return Err(d.error(&loc, "bad-parameter", "expected a parameter identifier"));
                }
            }
            _ if cmd.starts_with('.') => return Err(reject()),
            _ => {
                let letter = if spectre { 'x' } else { cmd.chars().next().ok_or_else(bad)? };
                let native = match letter {
                    'x' => None,
                    'm' => Some(DeviceKind::Mos),
                    'r' => Some(DeviceKind::Res),
                    'c' => Some(DeviceKind::Cap),
                    'l' => Some(DeviceKind::Ind),
                    'd' => Some(DeviceKind::Diode),
                    'q' => Some(DeviceKind::Bjt),
                    'v' | 'i' if current.is_none() => continue,
                    _ if title => continue,
                    _ => return Err(d.error(&loc, "rejected-device", head)),
                };
                if title && words.len() < 2 {
                    continue;
                }
                let last = words.pop().ok_or_else(bad)?;
                if last == "/" {
                    return Err(bad());
                }
                let mut master = Some(d.name(last));
                if matches!(letter, 'r' | 'c' | 'l') {
                    let mut value = expr::passive(last, d, mega, &loc, false)?;
                    if value.is_some() {
                        master = None;
                    } else if let [_, _, .., candidate] = words.as_slice() {
                        value = expr::passive(candidate, d, mega, &loc, true)?;
                        if value.is_some() {
                            words.pop();
                        }
                    }
                    if let Some(tokens) = value {
                        let name = letter.to_string();
                        if !params.iter().any(|p| p.name == name) {
                            put(
                                &mut params,
                                Parameter {
                                    dialect: d,
                                    name,
                                    loc: loc.clone(),
                                    value: Some(tokens.into()),
                                },
                            )?;
                        }
                    }
                }
                if d == Dialect::Cdl && letter == 'x' && words.last() == Some(&"/") {
                    words.pop();
                }
                if words.contains(&"/") || native.is_some() && words.is_empty() {
                    return Err(bad());
                }
                let mut args = Vec::new();
                reserve(&mut args, words.len(), &loc)?;
                for word in words {
                    args.push(expand(&mut budget, word, bus, d, &loc)?);
                }
                let Some((owner, _)) = current else {
                    bind::range(head, bus, d, &loc, true)?;
                    continue;
                };
                reserve(&mut pending, 1, &loc)?;
                pending.push(Pending {
                    bare_analysis: spectre && rest == last && source::analysis(last),
                    dialect: d,
                    owner,
                    name: d.name(head),
                    master,
                    native,
                    args,
                    params,
                    loc,
                    bus,
                });
                continue;
            }
        }
        let table = match current {
            Some((i, _)) => &mut nl.subckts[i].params,
            None => &mut nl.params,
        };
        for name in words {
            put(
                table,
                Parameter { dialect: d, name: name.to_owned(), loc: loc.clone(), value: None },
            )?
        }
        for p in params {
            put(table, p)?
        }
    }
    bind::finish(&mut nl, models, pending, budget)?;
    Ok(nl)
}
