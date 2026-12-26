use super::*;
use laylark_gds::units::Units;

pub(super) fn public_identifier(name: &str) -> bool {
    name.is_ascii()
        && !name.starts_with('_')
        && laylark_syntax::FragmentBuilder::default().name(name).is_ok()
}

// Generated modules are all at the workspace root. Keep ./@dir/... distinct
// from @slot/... and leave mount, override and privacy checks to W15.
pub(super) fn load_path(module: &str) -> Result<String> {
    let path = laylark_syntax::LoadPath::parse(module).ok_or(Error::InvalidOption)?;
    if path
        .relative
        .split('/')
        .any(|part| matches!(part.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic()))
    {
        return Err(Error::InvalidOption);
    }
    let caller = laylark_host::VPath::new(laylark_host::RootId(0), "main.lyk")
        .map_err(|_| Error::InvalidOption)?;
    path.canonical_from_path(&caller).ok_or(Error::InvalidOption)
}

pub(super) fn layer_member(name: &str) -> bool {
    name.len() <= 128
        && public_identifier(name)
        && !matches!(
            name,
            "dbu"
                | "grid"
                | "layer_map"
                | "connectivity"
                | "tool_config"
                | "render_pin"
                | "BaseTech"
        )
}

pub(super) fn scan<'a>(
    input: &'a [u8],
    o: &Options<'_>,
    builder: fn(BuildLimits) -> ModuleBuilder,
) -> Result<Plan<'a>> {
    if o.source_path.contains(['\\', ':', '\0'])
        || o.source_path.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(Error::InvalidOption);
    }
    let technology_path = if let Some(tech) = o.technology {
        let path = load_path(tech.module)?;
        if path.strip_prefix("./").is_some_and(verify::reserved)
            || [tech.interface, tech.implementation]
                .iter()
                .any(|s| !public_identifier(s) || raw_name(s).is_some())
        {
            return Err(Error::InvalidOption);
        }
        // L0 and referenced subtrees may never emit the member access.
        for member in o.layer_names.values() {
            if !layer_member(member) {
                return Err(Error::InvalidOption);
            }
        }
        Some(path)
    } else {
        None
    };
    let mut p = Plan {
        technology_path,
        cells: Vec::new(),
        layers: BTreeMap::new(),
        ids: BTreeMap::new(),
        headers: Vec::new(),
        lib: &[],
        units: [0; 16],
        dbu: Num::ZERO,
        md5: String::new(),
        summary: Summary::default(),
    };
    let mut reader = Reader::new(Input::Slice(input), Scope::Library, o.read);
    let mut layer = 0;
    let mut array = None;
    let mut symbols = BTreeSet::new();
    while let Some(event) = reader.next_event()? {
        let Event::Record { record: r, structure_offset, .. } = event else { continue };
        let b = payload(input, r)?;
        let k = r.kind().ok_or(Error::InvalidRecord)?;
        match k {
            K::LibraryName => p.lib = logical(b),
            K::Units => {
                p.units = b.try_into().map_err(|_| Error::InvalidRecord)?;
                p.dbu = Units::from_bytes(p.units)?.identified_values()?.1;
            }
            K::ReferenceLibraries | K::Fonts
                if b.chunks_exact(44)
                    .any(|slot| slot.windows(2).any(|w| w[0] == 0 && w[1] != 0)) =>
            {
                return Err(Error::UnsupportedHeader(k));
            }
            K::Header | K::Generations | K::ReferenceLibraries | K::Fonts | K::AttributeTable => {
                push(&mut p.headers, (k, b))?
            }
            K::Format
            | K::Mask
            | K::EndMasks
            | K::LibraryDirectorySize
            | K::SrfName
            | K::LibrarySecurity => {
                inc(&mut p.summary.legacy_headers)?;
                push(&mut p.headers, (k, b))?;
            }
            K::StructureName => {
                let name = logical(b);
                let reason = if o.level == Level::L0 {
                    Some("L0")
                } else if !(1..=32).contains(&name.len())
                    || !name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    Some("name")
                } else {
                    None
                };
                p.ids.insert(name, p.cells.len());
                push(
                    &mut p.cells,
                    Cell {
                        name,
                        range: ByteRange {
                            start: structure_offset.ok_or(Error::InvalidRecord)?,
                            end: 0,
                        },
                        children: BTreeSet::new(),
                        root: true,
                        fractional: false,
                        count: 0,
                        reason,
                    },
                )?;
            }
            K::ColumnsRows => array = Some(b),
            K::Xy => {
                if let Some(counts) = array.take()
                    && element::fractional_pitch(counts, b)?
                {
                    let c = p.cells.last_mut().ok_or(Error::InvalidRecord)?;
                    c.fractional = true;
                    if o.reference_fractional_arrays {
                        c.reason.get_or_insert("fractional_pitch");
                    }
                }
            }
            K::Layer => layer = short(b)?,
            K::DataType | K::TextType | K::BoxType | K::NodeType => {
                let ld = (layer, short(b)?);
                if let std::collections::btree_map::Entry::Vacant(e) = p.layers.entry(ld) {
                    let symbol = if let Some(alias) = o.layer_names.get(&ld) {
                        if alias.is_empty()
                            || alias.len() > 128
                            || !alias.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        {
                            return Err(Error::InvalidOption);
                        }
                        if o.technology.is_some() {
                            alias.clone()
                        } else {
                            format!("Layer_{alias}")
                        }
                    } else {
                        format!("L{layer}_{}", ld.1)
                    };
                    if !symbols.insert(symbol.clone()) {
                        return Err(Error::InvalidOption);
                    }
                    e.insert(symbol);
                }
            }
            K::ReferenceName => {
                let c = p.cells.last_mut().ok_or(Error::InvalidRecord)?;
                if std::str::from_utf8(logical(b)).is_err() {
                    c.reason.get_or_insert("binary_child");
                }
                c.children.insert(logical(b));
            }
            K::EndElement => {
                inc(&mut p.cells.last_mut().ok_or(Error::InvalidRecord)?.count)?;
                inc(&mut p.summary.elements)?;
            }
            K::StructureClass => {
                p.cells.last_mut().ok_or(Error::InvalidRecord)?.reason.get_or_insert("STRCLASS");
            }
            K::EndStructure => {
                let c = p.cells.last_mut().ok_or(Error::InvalidRecord)?;
                c.range.end = r.offset().checked_add(4).ok_or(Error::Limit)?;
                if c.count > o.reference_threshold {
                    c.reason.get_or_insert("threshold");
                }
            }
            _ => {}
        }
    }
    for (&ld, name) in &p.layers {
        if o.technology.is_none() || !o.layer_names.contains_key(&ld) || raw_name(name).is_some() {
            push(&mut p.summary.unmapped, ld)?;
        }
    }
    if o.forbid_raw_layers && !p.summary.unmapped.is_empty() {
        return Err(Error::RawLayers(p.summary.unmapped));
    }
    p.summary.raw_layers = p.summary.unmapped.len() as u64;
    let mut md5 = Md5State::new()?;
    md5.update(input)?;
    md5.finish()?.write_hex(&mut p.md5)?;
    graph(&mut p, o, input, builder)?;
    if p.cells.iter().any(|c| c.reason == Some("syntax_limit")) {
        push(
            &mut p.summary.warnings,
            "I-09 module budget exceeded. Referencing oversized structures and their descendants.",
        )?;
    }
    if p.summary.raw_layers > 0 {
        push(
            &mut p.summary.warnings,
            "CONFIDENTIAL: generated sources expose original layer numbers and dimensions. Do not publish.",
        )?;
    } else {
        push(
            &mut p.summary.warnings,
            "CONFIDENTIAL: exact source dimensions and the private mapping manifest must not be published.",
        )?;
    }
    if p.cells.iter().any(|c| c.fractional && c.reason.is_none()) {
        push(
            &mut p.summary.warnings,
            "E8-1: exact fractional AREF pitch is off GRID. Use reference_fractional_arrays for evaluation.",
        )?;
    }
    if p.summary.legacy_headers > 0 {
        push(
            &mut p.summary.warnings,
            "Legacy library records cannot be emitted by @entry. Whole-library equivalence is not guaranteed.",
        )?;
    }
    Ok(p)
}

// Kahn order propagates both longest paths and external-reference closure,
// including shared descendants reached from multiple roots.
fn graph(
    p: &mut Plan<'_>,
    o: &Options<'_>,
    input: &[u8],
    builder: fn(BuildLimits) -> ModuleBuilder,
) -> Result {
    let mut counts = Vec::new();
    counts.try_reserve(p.cells.len()).map_err(|_| Error::Limit)?;
    counts.resize(p.cells.len(), (0u64, 0u64));
    for c in &p.cells {
        for name in &c.children {
            let id = *p.ids.get(name).ok_or(Error::MissingTarget)?;
            inc(&mut counts[id].0)?;
        }
    }
    let mut queue = Vec::new();
    for (i, c) in p.cells.iter_mut().enumerate() {
        c.root = counts[i].0 == 0;
        if c.root {
            push(&mut queue, i)?;
        }
    }
    if queue.is_empty() {
        return Err(Error::NoRoot);
    }
    let roots = queue.len();
    let mut visited = 0u64;
    while let Some(i) = queue.pop() {
        inc(&mut visited)?;
        // Decide before propagating the external closure or staging any file.
        // The final render checks again because a child may itself fall back.
        if p.cells[i].reason.is_none() {
            match emit::cell(builder(o.build), p, &p.cells[i], i, input, o)
                .and_then(|m| render(m, o))
            {
                Ok(_) => {}
                Err(Error::Limit) => p.cells[i].reason = Some("syntax_limit"),
                Err(e) => return Err(e),
            }
        }
        let external = p.cells[i].reason.is_some();
        if external {
            inc(&mut p.summary.referenced)?
        } else {
            p.summary.peak_cell_elements = p.summary.peak_cell_elements.max(p.cells[i].count)
        }
        let depth = counts[i].1;
        if depth > o.read.max_reference_depth {
            return Err(Error::Limit);
        }
        if std::str::from_utf8(p.cells[i].name).is_err() && p.cells[i].root && roots > 1 {
            return Err(Error::UnaddressableRoot);
        }
        let children = std::mem::take(&mut p.cells[i].children);
        for name in &children {
            let j = *p.ids.get(name).ok_or(Error::MissingTarget)?;
            if external {
                p.cells[j].reason.get_or_insert("closure");
            }

            counts[j].1 = counts[j].1.max(depth.checked_add(1).ok_or(Error::Limit)?);
            counts[j].0 = counts[j].0.checked_sub(1).ok_or(Error::InvalidRecord)?;
            if counts[j].0 == 0 {
                push(&mut queue, j)?;
            }
        }
        p.cells[i].children = children;
    }
    if visited != p.cells.len() as u64 {
        return Err(Error::Cycle);
    }
    Ok(())
}
