//! Pre-waiver assertion results. Evidence validation and graph construction
//! are shared with extraction. No host operations occur here.
use super::*;
use laylark_geom::{Orient, Transform};
use laylark_netlist::{OpenError, Opened};
use plan::Entry;
pub(super) use plan::Trace;
pub use plan::{Action, Decision};
use selection::Geo;
use std::borrow::Cow;
pub(crate) mod delivery;
mod electrical;
mod geometry;
mod measures;
pub(super) mod offline;
mod parameters;
mod plan;
mod selection;
mod sources;
mod upper;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Status {
    Satisfied,
    Violation,
    Unchecked,
}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Selected {
    Exact(u64),
    Interval(u64, u64),
    Unknown,
}
#[derive(Debug)]
pub enum Mark {
    Area(Region),
    Segment(Point, Point),
    Point(Point),
    Component { index: usize, region: Region },
    Dangling { declaration: usize, site: Site },
    Expectation,
    Parameter(String),
}
#[derive(Debug)]
pub struct Instance {
    pub occurrence: u64,
    pub assertion: u64,
    pub class: String,
    pub status: Status,
    pub selected: Selected,
    pub units: Vec<Mark>,
    pub unchecked: Option<&'static str>,
    pub dangling: u64,
    details: Details,
}
#[derive(Debug)]
pub struct Assessment {
    pub level: CheckLevel,
    pub occurrences: Vec<Occurrence>,
    pub decisions: Vec<Decision>,
    pub instances: Vec<Instance>,
    pub skipped_subcell_assertions: u64,
    pub envelope_uncertain: bool,
}
/// A caller resolves its frozen E.3 binding to an I-11 path. The caller
/// retains the Opened value, including every dialect expansion manifest.
pub enum Readers<'a> {
    Opened(&'a Opened),
    Single(&'a laylark_netlist::Netlist),
}
/// A scalar member or an indexed element in a composed schematic path.
pub type BindingStep<'a> = (Cow<'a, str>, Option<Num>);
pub struct Binding<'a> {
    pub readers: Readers<'a>,
    pub root: &'a str,
    pub steps: Cow<'a, [BindingStep<'a>]>,
}
pub trait BindingSource {
    fn resolve(
        &self,
        occurrences: &[Occurrence],
        id: u64,
        device: &str,
        explicit: Option<&Value>,
    ) -> std::result::Result<Option<Binding<'_>>, OpenError>;
}
#[derive(Default, Debug)]
struct Details {
    // Preserve the assertion's uncertainty set through waiver resolution.
    affected: Option<upper::Upper>,
    hidden_dependency: bool,
    missing_ring_rules: bool,
    source_window: Option<Region>,
    ring_sources: Vec<sources::Origin>,
    marks: Vec<Mark>,
    extent_unknown: bool,
    parameters: Vec<(String, Value, Num)>,
    shorts: Vec<usize>,
    stable_short: bool,
    empty: Option<&'static str>,
}
struct Outcome {
    details: Details,
    selected: Selected,
    units: Vec<Mark>,
    unchecked: Option<&'static str>,
    dangling: u64,
}
impl Outcome {
    fn new(selected: Selected) -> Self {
        Self {
            details: Details::default(),
            selected,
            units: Vec::new(),
            unchecked: None,
            dangling: 0,
        }
    }
    fn unknown(reason: &'static str) -> Self {
        Self { unchecked: Some(reason), ..Self::new(Selected::Unknown) }
    }
    fn hidden(reason: &'static str) -> Self {
        let mut out = Self::unknown(reason);
        out.details.hidden_dependency = true;
        out
    }
    fn expect(&mut self, cls: &str, p: &Value) -> Result<()> {
        if cls == "connected" && self.unchecked.is_some() {
            return Ok(());
        }
        let Some(value) = present(p.get("expect")) else { return Ok(()) };
        let Value::Integer(n) = value else { return Err(Invalid("expect")) };
        let mismatch = match self.selected {
            Selected::Exact(count) => n.parse::<u64>() != Ok(count),
            Selected::Interval(a, b) => !n.parse::<u64>().is_ok_and(|n| n >= a && n <= b),
            Selected::Unknown => {
                self.unchecked.get_or_insert("unknown selected count");
                false
            }
        };
        if mismatch {
            push(&mut self.units, Mark::Expectation)?
        }
        Ok(())
    }
}
fn optional<'a>(v: &'a Value, key: &'static str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}
fn layer(v: &Value) -> Result<Layer> {
    Layer::decode(v.get("layer").unwrap_or(v))
}
fn count(n: usize) -> Selected {
    Selected::Exact(n as u64)
}
#[derive(Clone, Copy)]
struct Context<'a> {
    cells: &'a [Cell<'a>],
    trace: &'a Trace,
    scene: &'a Scene,
    net: &'a Connectivity,
    rules: &'a Rules,
    dbu: &'a Num,
    evidence: &'a CheckEvidence,
    replay: &'a offline::Replay,
    top_view: Option<&'a Value>,
    bindings: Option<&'a dyn BindingSource>,
    at: usize,
}
impl<'a> Context<'a> {
    fn entry(&self) -> &'a Entry {
        &self.trace.entries[self.at]
    }
    fn cell(&self, id: usize) -> &'a Cell<'a> {
        &self.cells[self.trace.entries[id].cell]
    }
    fn inside(&self, id: usize) -> bool {
        (self.at..self.entry().end).contains(&id)
    }
    fn rename(&self, c: &mut GeomContext, id: usize, name: &str) -> Result<String> {
        let mut path = Vec::new();
        let mut n = Some(id as u64);
        while let Some(i) = n {
            c.work(1)?;
            let i = index(i)?;
            push(&mut path, i)?;
            n = self.scene.occurrences[i].parent
        }
        path.reverse();
        walk::resolve(
            c,
            self.cells,
            path.len(),
            |k| {
                let i = path[k];
                let e = &self.trace.entries[i];
                (e.cell, e.ordinal, self.scene.occurrences[i].element)
            },
            name,
        )
    }
    fn local(&self, c: &mut GeomContext, id: usize, v: &Value) -> Result<Region> {
        let v = v.get("region").unwrap_or(v);
        if arr(v)?.is_empty() {
            return Ok(Region::default());
        }
        let local = region(c, v)?;
        self.trace.entries[id].effect.region(c, &local, self.dbu, &mut false)
    }
    fn located(
        &self,
        c: &mut GeomContext,
        root: &str,
        a: &Value,
        mut d: Box<Diagnostic>,
    ) -> Result<Error> {
        use laylark_diag::{LineCol, Loc, PlacementStep, RootId, Span, TextLoc, VPath};
        let roots = arr(field(
            self.evidence.fields().get("source_inputs").ok_or(Invalid("inputs"))?,
            "roots",
        )?)?;
        let location = |c: &mut GeomContext, v: &Value| -> Result<Loc> {
            let pos =
                |k| u32::try_from(unsigned(field(v, k)?)?).map_err(|_| Invalid("source position"));
            let point = LineCol { line: pos("line")?, col: pos("col")? };
            let file = string(field(v, "file")?)?;
            let root_id = string(field(v, "root")?)?;
            c.work(roots.len() as u64)?;
            let ordinal = roots
                .iter()
                .position(|r| optional(r, "id") == Some(root_id))
                .ok_or(Invalid("source root"))?;
            let path = VPath::new(
                RootId(u32::try_from(ordinal).map_err(|_| Invalid("root index"))?),
                file,
            )
            .map_err(|_| Invalid("source path"))?;
            // E.3 supplies a line and column, without a source byte range.
            Ok(Loc::Text(TextLoc::new(path, Span { start: 0, end: 0 }, point, point)))
        };
        if let Some(loc) = present(a.get("loc")) {
            let site = location(c, loc)?;
            if parameters::deferred(&d) {
                *d = d.with_related(site, "triggering assert_param_match");
            } else {
                d.loc = Some(site);
            }
        }
        let mut path = Vec::new();
        let mut id = self.at;
        while let Some(parent) = self.scene.occurrences[id].parent {
            c.work(1)?;
            let occ = &self.scene.occurrences[id];
            let ordinal = self.trace.entries[id].ordinal;
            let placement = self.cell(index(parent)?).children[ordinal].placement;
            let loc = match present(placement.get("loc")) {
                Some(v) => location(c, v)?,
                None => Loc::config(text("external placement")?),
            };
            let element = match occ.element {
                Some((x, y)) => Some((
                    u32::try_from(x).map_err(|_| Invalid("column"))?,
                    u32::try_from(y).map_err(|_| Invalid("row"))?,
                )),
                None => None,
            };
            let mut name = String::new();
            let row = self.cell(id).row;
            walk::segment_name(
                c,
                &mut name,
                &bytes(row.get("logical_name").unwrap_or(field(row, "final_strname")?))?,
            )?;
            if let Some(copy) = occ.flatten_copy {
                delivery::append(&mut name, format_args!("~{copy}"))?;
            }
            push(&mut path, PlacementStep::new(loc, occ.placement, element, name))?;
            id = index(parent)?;
        }
        path.reverse();
        d.context = Some(laylark_diag::Context::placement(text(root)?, path));
        Ok(Error::Diagnostic(d))
    }
    fn run(&self, c: &mut GeomContext, cls: &str, p: &Value) -> Result<Outcome> {
        if self.entry().passthrough {
            let mut out = Outcome::unknown("pass-through occurrence");
            if p.get("actual").is_some() {
                out.selected = count(1)
            }
            if cls == "keepout" {
                out.selected = count(arr(field(p, "region")?)?.len())
            }
            return Ok(out);
        }
        let mut result = match cls {
            "param_match" => parameters::compare(c, self, p)?,
            "connected" | "isolated" => electrical::check(c, self, cls, p)?,
            "count" => self.select(c, field(p, "selection")?)?.count(c)?,
            _ => geometry::check(c, self, cls, p)?,
        };
        result.expect(cls, p)?;
        Ok(result)
    }
}

pub fn evaluate_assertions(
    req: Request<'_>,
    level: CheckLevel,
    bindings: Option<&dyn BindingSource>,
) -> Result<Assessment> {
    let tag = |e: Error| e.with_stage("extraction").with_root(req.root);
    let replay = offline::open(req.evidence).map_err(tag)?;
    prepare(&req, |c, cells, root, dbu, rules, mut uncertain| {
        let mut trace = Trace::new(c, cells, level, req.limits.occurrences).map_err(tag)?;
        let scene = walk::flatten(
            c,
            cells,
            (root, req.root),
            dbu,
            plan::interface_limit(level, req.limits.occurrences),
            &mut uncertain,
            Some(&mut trace),
        )
        .map_err(tag)?;
        trace.close(&scene).map_err(tag)?;
        let rules = rules.unwrap_or_default();
        let net = extract_scene(c, &rules, &scene).map_err(tag)?;
        let mut instances = Vec::new();
        let mut skipped = 0u64;
        for (at, e) in trace.entries.iter().enumerate() {
            let assertions = arr(field(cells[e.cell].row, "assertions")?)?;
            c.work(assertions.len() as u64 + 1)
                .map_err(|err| Error::from(err).with_stage("assertion").with_root(req.root))?;
            if at != 0 && level != CheckLevel::Full {
                skipped = skipped.checked_add(assertions.len() as u64).ok_or_else(|| {
                    Error::limit("limit:assertions").with_stage("assertion").with_root(req.root)
                })?;
                continue;
            }
            let ctx = Context {
                cells,
                trace: &trace,
                scene: &scene,
                net: &net,
                rules: &rules,
                dbu,
                bindings,
                evidence: req.evidence,
                replay: &replay,
                top_view: None,
                at,
            };
            for (i, a) in assertions.iter().enumerate() {
                push(&mut instances, ctx.instance(c, req.root, uncertain, i, a)?)?;
            }
        }
        Ok(Assessment {
            level,
            occurrences: scene.occurrences,
            instances,
            decisions: trace.decisions,
            skipped_subcell_assertions: skipped,
            envelope_uncertain: uncertain,
        })
    })
}

fn format_occurrence_step<'a>(
    occurrences: &[Occurrence],
    row_of: &impl Fn(usize) -> &'a Value,
    id: usize,
    out: &mut String,
) -> Option<()> {
    let occ = occurrences.get(id)?;
    let row = row_of(id);
    let decode = |v: &'a Value| {
        v.as_str().map(|s| Cow::Borrowed(s.as_bytes())).or_else(|| v.bytes(4096).ok())
    };
    let decoded = present(row.get("logical_name"))
        .and_then(decode)
        .or_else(|| present(row.get("final_strname")).and_then(decode));
    if let Some(raw) = decoded {
        let clipped = match std::str::from_utf8(&raw) {
            Ok(s) => &s.as_bytes()[..s.floor_char_boundary(s.len().min(64))],
            Err(_) => &raw[..raw.len().min(64)],
        };
        walk::append_escaped_name(out, clipped).ok()?;
    } else {
        delivery::append(out, format_args!("?")).ok()?;
    }
    delivery::append(out, format_args!("#{}", occ.placement)).ok()?;
    if let Some(copy) = occ.flatten_copy {
        delivery::append(out, format_args!("~{copy}")).ok()?;
    }
    if let Some((x, y)) = occ.element {
        delivery::append(out, format_args!("[{x},{y}]")).ok()?;
    }
    Some(())
}

fn build_occurrence_path<'a>(
    occurrences: &[Occurrence],
    at: usize,
    row_of: impl Fn(usize) -> &'a Value,
) -> Option<String> {
    const WINDOW: usize = 8;
    const MAX_WALK: usize = 4096;
    const MAX_BYTES: usize = 512;

    if at == 0 {
        return None;
    }
    let limit = occurrences.len().min(MAX_WALK);
    let mut leaf_ids = [0usize; WINDOW];
    let mut head_ring = [0usize; WINDOW];
    let mut total = 0usize;
    let mut reached_root = false;
    let mut id = at;
    while total < limit {
        let occ = occurrences.get(id)?;
        let Some(parent) = occ.parent else {
            reached_root = true;
            break;
        };
        if total < WINDOW {
            leaf_ids[total] = id;
        } else {
            head_ring[(total - WINDOW) % WINDOW] = id;
        }
        total += 1;
        let Ok(next) = usize::try_from(parent) else { break };
        id = next;
    }
    if total == 0 {
        return None;
    }
    if !reached_root && occurrences.get(id).is_some_and(|o| o.parent.is_none()) {
        reached_root = true;
    }
    let leaf_count = total.min(WINDOW);
    let mut tail_ordered = [0usize; WINDOW];
    for (dst, &src) in
        tail_ordered[..leaf_count].iter_mut().zip(leaf_ids[..leaf_count].iter().rev())
    {
        *dst = src;
    }
    let extra = total.saturating_sub(WINDOW);
    let head_count = extra.min(WINDOW);
    let mut head_ordered = [0usize; WINDOW];
    for i in 0..head_count {
        head_ordered[i] = head_ring[(extra - 1 - i) % WINDOW];
    }
    let depth_omitted = !reached_root || extra > WINDOW;
    if !depth_omitted {
        let mut full = String::new();
        for (idx, &step_id) in
            head_ordered[..head_count].iter().chain(&tail_ordered[..leaf_count]).enumerate()
        {
            if idx > 0 {
                delivery::append(&mut full, format_args!("/")).ok()?;
            }
            format_occurrence_step(occurrences, &row_of, step_id, &mut full)?;
        }
        if full.len() <= MAX_BYTES {
            return Some(full);
        }
    }
    // Deep or long path: always retain the leaf segment (`at`), keep as many
    // root-side and leaf-side segments as fit, and mark omitted ancestors with `...`.
    let mut tail_segs: Vec<String> = Vec::new();
    let mut tail_bytes = 0usize;
    for (k, &step_id) in tail_ordered[..leaf_count].iter().rev().enumerate() {
        let mut seg = String::new();
        format_occurrence_step(occurrences, &row_of, step_id, &mut seg)?;
        let added = seg.len() + usize::from(k > 0);
        if k > 0 && tail_bytes + added > MAX_BYTES / 2 {
            break;
        }
        if tail_segs.try_reserve(1).is_err() {
            break;
        }
        tail_bytes += added;
        tail_segs.push(seg);
    }
    let tail_start_in_ordered = leaf_count - tail_segs.len();
    let mut head_prefix = String::new();
    if reached_root {
        let candidates =
            head_ordered[..head_count].iter().chain(&tail_ordered[..tail_start_in_ordered]);
        for (idx, &step_id) in candidates.enumerate() {
            let mut seg = String::new();
            format_occurrence_step(occurrences, &row_of, step_id, &mut seg)?;
            let sep = usize::from(idx > 0);
            if head_prefix.len() + sep + seg.len() + 5 + tail_bytes > MAX_BYTES {
                break;
            }
            if idx > 0 {
                delivery::append(&mut head_prefix, format_args!("/")).ok()?;
            }
            delivery::append(&mut head_prefix, format_args!("{seg}")).ok()?;
        }
    }
    let mut out = String::new();
    if !head_prefix.is_empty() {
        delivery::append(&mut out, format_args!("{head_prefix}/...")).ok()?;
    } else {
        delivery::append(&mut out, format_args!("...")).ok()?;
    }
    for seg in tail_segs.iter().rev() {
        delivery::append(&mut out, format_args!("/{seg}")).ok()?;
    }
    Some(out)
}

impl Context<'_> {
    pub(super) fn occurrence_path(&self) -> Option<String> {
        build_occurrence_path(&self.scene.occurrences, self.at, |id| self.cell(id).row)
    }

    fn instance(
        &self,
        c: &mut GeomContext,
        root: &str,
        uncertain: bool,
        i: usize,
        a: &Value,
    ) -> Result<Instance> {
        let cls = string(field(a, "cls")?)?;
        let tag_assert = |e: Error| {
            e.with_stage("assertion").with_root(root).with_assertion(
                cls,
                optional(a, "name"),
                present(a.get("loc")),
                || self.occurrence_path(),
            )
        };
        let mut out = match self.run(c, cls, field(a, "params")?) {
            Err(Error::Diagnostic(d))
                if d.code == laylark_diag::codes::E16_2.into() || parameters::deferred(&d) =>
            {
                return Err(self.located(c, root, a, d).map_err(&tag_assert)?);
            }
            result => result.map_err(&tag_assert)?,
        };
        if uncertain {
            out.unchecked.get_or_insert("ambiguous transformed envelope");
        }
        let status = if !out.units.is_empty() {
            Status::Violation
        } else if out.unchecked.is_some() {
            Status::Unchecked
        } else {
            Status::Satisfied
        };
        Ok(Instance {
            occurrence: self.at as u64,
            assertion: i as u64,
            class: text(cls).map_err(&tag_assert)?,
            status,
            selected: out.selected,
            units: out.units,
            unchecked: out.unchecked,
            dangling: out.dangling,
            details: out.details,
        })
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    fn row(logical: Option<Value>, final_utf8: &str) -> Value {
        let mut map = laylark_evidence::Object::new();
        if let Some(v) = logical {
            map.insert("logical_name".into(), v);
        }
        map.insert(
            "final_strname".into(),
            Value::Object([("utf8".into(), Value::String(final_utf8.into()))].into()),
        );
        Value::Object(map)
    }

    fn chain(depth: usize, prefix: &str) -> (Vec<Occurrence>, Vec<Value>) {
        let mut occs = vec![Occurrence {
            logical_root_id: Some("root:0".into()),
            generation: "gen:0".into(),
            parent: None,
            placement: 0,
            flatten_copy: None,
            element: None,
        }];
        let mut rows = vec![row(None, "TOP")];
        for i in 1..=depth {
            occs.push(Occurrence {
                logical_root_id: None,
                generation: format!("gen:{i}"),
                parent: Some((i - 1) as u64),
                placement: (i % 3) as u64,
                flatten_copy: (i == depth).then_some(1),
                element: (i == depth).then_some((2, 3)),
            });
            let name = if i == depth {
                format!("{prefix}_{i:02}_leaf")
            } else {
                format!("{prefix}_{i:02}")
            };
            rows.push(row(
                Some(Value::Object([("utf8".into(), Value::String(name))].into())),
                "PHYS_CELL",
            ));
        }
        (occs, rows)
    }

    #[test]
    fn occurrence_path_handles_bytes_names_exact_window_and_deep_leaf_truncation() {
        // 1. `logical_name` `bytes` object (`utf8` & `bytes_hex`) takes priority; `Null` falls back to `final_strname`.
        let occs = [
            Occurrence {
                logical_root_id: Some("root:0".into()),
                generation: "gen:0".into(),
                parent: None,
                placement: 0,
                flatten_copy: None,
                element: None,
            },
            Occurrence {
                logical_root_id: None,
                generation: "gen:1".into(),
                parent: Some(0),
                placement: 0,
                flatten_copy: None,
                element: None,
            },
            Occurrence {
                logical_root_id: None,
                generation: "gen:2".into(),
                parent: Some(1),
                placement: 1,
                flatten_copy: None,
                element: None,
            },
            Occurrence {
                logical_root_id: None,
                generation: "gen:3".into(),
                parent: Some(2),
                placement: 2,
                flatten_copy: None,
                element: None,
            },
        ];
        let rows = [
            row(None, "TOP"),
            row(
                Some(Value::Object([("utf8".into(), Value::String("A#B".into()))].into())),
                "PHYS_A",
            ),
            row(Some(Value::Null), "PHYS_B"),
            row(
                Some(Value::Object([("bytes_hex".into(), Value::String("ff".into()))].into())),
                "PHYS_C",
            ),
        ];
        assert_eq!(build_occurrence_path(&occs, 0, |i| &rows[i]), None);
        assert_eq!(
            build_occurrence_path(&occs, 3, |i| &rows[i]).as_deref(),
            Some(r"A\#B#0/PHYS_B#1/\xFF#2")
        );

        // 2. Depth 16 fits inside the two-sided window without omission.
        let (occs16, rows16) = chain(16, "s");
        let p16 = build_occurrence_path(&occs16, 16, |i| &rows16[i]).unwrap();
        assert!(!p16.contains("..."), "{p16}");
        assert_eq!(p16.split('/').count(), 16);
        assert!(p16.starts_with("s_01#1/"), "{p16}");
        assert!(p16.ends_with("/s_16_leaf#1~1[2,3]"), "{p16}");

        // 3. Depth 24 (> 16) truncates middle levels with `...` while keeping root entry and leaf.
        let (occs24, rows24) = chain(24, "lvl");
        let p24 = build_occurrence_path(&occs24, 24, |i| &rows24[i]).unwrap();
        assert!(p24.starts_with("lvl_01#1/lvl_02#2/"), "{p24}");
        assert!(p24.contains("/.../"), "{p24}");
        assert!(p24.ends_with("/lvl_23#2/lvl_24_leaf#0~1[2,3]"), "{p24}");

        // 4. Byte-budget (> 512 bytes) truncation keeps `<= 512` bytes, `...`, root entry and leaf.
        let long_prefix = "wide_segment_identifier_padding_forty_chars";
        let (occs12, rows12) = chain(12, long_prefix);
        let p12 = build_occurrence_path(&occs12, 12, |i| &rows12[i]).unwrap();
        assert!(p12.len() <= 512, "len={}: {p12}", p12.len());
        assert!(p12.starts_with(&format!("{long_prefix}_01#1/")), "{p12}");
        assert!(p12.contains("/.../"), "{p12}");
        assert!(p12.ends_with(&format!("/{long_prefix}_12_leaf#0~1[2,3]")), "{p12}");
    }
}
