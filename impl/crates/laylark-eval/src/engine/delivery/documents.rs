//! E.2–E.4. All product digests bind the canonical I-05 encoding including LF.
use super::*;
use laylark_diag::{Context, Diagnostic, Kind};
use laylark_evidence::{CheckEvidence, EvalReport, Limits, SchemaError, StructureManifest};
use rows::{CheckRow, MasterRow, PlacementRef, Rows};
use std::fmt::{self, Write as _};
pub(crate) enum EncodedSidecar {
    Inline(Vec<u8>),
    Spilled(crate::SpillStore),
}

pub(crate) struct Documents {
    pub(crate) recording: bool,
    pub(crate) artifacts: crate::ArtifactMask,
    pub(crate) skip_placements: bool,
    pub(crate) spill: Option<crate::SpillConfig>,
    pub(crate) overrides: Option<V>,
    pub(crate) policy: Option<laylark_evidence::Md5Digest>,
    pub(crate) logical_roots: BTreeMap<u32, u32>,
    pub(crate) extra_builtins: bool,
    pub(crate) origins: crate::Origins,
    pub(crate) query: Option<Box<Query>>,
    pub(crate) record: Option<EncodedSidecar>,
    pub(crate) meta: Option<crate::RecordingMeta>,
    pub(crate) manifest: Option<StructureManifest>,
    pub(crate) evidence: Option<CheckEvidence>,
    pub(crate) report: Option<EvalReport>,
}

impl Default for Documents {
    fn default() -> Self {
        Self {
            recording: false,
            artifacts: crate::ArtifactMask::ALL,
            skip_placements: false,
            spill: None,
            overrides: None,
            policy: None,
            logical_roots: BTreeMap::new(),
            extra_builtins: false,
            origins: crate::Origins::default(),
            query: None,
            record: None,
            meta: None,
            manifest: None,
            evidence: None,
            report: None,
        }
    }
}

struct CanonicalWriter<'a, 'b> {
    buf: Vec<u8>,
    max_bytes: usize,
    budget: &'a mut crate::Budget<'b>,
    charged: usize,
    err: Option<EvalError>,
}

impl<'a, 'b> CanonicalWriter<'a, 'b> {
    fn new(budget: &'a mut crate::Budget<'b>, limits: Limits) -> Self {
        Self { buf: Vec::new(), max_bytes: limits.max_bytes, budget, charged: 0, err: None }
    }

    fn take_err(&mut self) -> EvalError {
        self.err.take().unwrap_or(EvalError::Internal("Appendix E sink"))
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        if let Some(e) = self.err.take() {
            return Err(e);
        }
        self.write_str("\n").map_err(|_| self.take_err())?;
        if self.buf.len() > self.charged {
            let delta = (self.buf.len() - self.charged) as u64;
            self.budget.reserve(delta)?;
            self.charged = self.buf.len();
        }
        Ok(self.buf)
    }
}

impl fmt::Write for CanonicalWriter<'_, '_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.err.is_some() {
            return Err(fmt::Error);
        }
        let bytes = s.as_bytes();
        let next_len = match self.buf.len().checked_add(bytes.len()) {
            Some(n) if n <= self.max_bytes => n,
            _ => {
                self.err = Some(limit("memory"));
                return Err(fmt::Error);
            }
        };
        if next_len >= self.charged.saturating_add(4096) {
            let delta = (next_len - self.charged) as u64;
            if let Err(e) = self.budget.reserve(delta) {
                self.err = Some(e);
                return Err(fmt::Error);
            }
            self.charged = next_len;
        }
        if self.buf.try_reserve(bytes.len()).is_err() {
            self.err = Some(limit("memory"));
            return Err(fmt::Error);
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }
}

fn write_loc(w: &mut CanonicalWriter<'_, '_>, site: &Loc) -> fmt::Result {
    let (file, line, col) = match site {
        Loc::Text(t) => (t.path.rel(), t.start.line, t.start.col),
        Loc::File(path) if path.is_root() => (".", 0, 0),
        _ => (site.path().map_or("<config>", VPath::rel), 0, 0),
    };
    let (root, file) = file.split_once('/').unwrap_or(("workspace", file));
    write!(w, "{{\"col\":{},\"file\":", col.max(1))?;
    laylark_evidence::write_json_string(w, file)?;
    write!(w, ",\"line\":{},\"root\":", line.max(1))?;
    laylark_evidence::write_json_string(w, root)?;
    w.write_char('}')
}

fn write_point(w: &mut CanonicalWriter<'_, '_>, pt: &g::Point) -> fmt::Result {
    w.write_char('[')?;
    laylark_evidence::write_exact_canonical(w, &pt.x)?;
    w.write_char(',')?;
    laylark_evidence::write_exact_canonical(w, &pt.y)?;
    w.write_char(']')
}

fn write_placement(
    w: &mut CanonicalWriter<'_, '_>,
    rows: &Rows,
    pr: &PlacementRef,
    include_parent: bool,
    target_remap: Option<&BTreeMap<usize, usize>>,
) -> fmt::Result {
    let (cell, marks_opt) = &rows.cells[pr.parent_gen];
    let p = pr.slot.get(cell);
    let rec = p.reference();
    let pose = &rec.pose;
    let binding = marks_opt.as_deref().and_then(|m| m.bindings.get(&p.id()));
    let target_gen = target_remap
        .and_then(|map| map.get(&pr.target_gen).copied())
        .unwrap_or(pr.target_gen);
    w.write_str("{\"aref\":")?;
    if let Some(a) = &rec.array {
        write!(w, "{{\"cols\":{},\"rows\":{}}}", a.cols, a.rows)?;
    } else {
        w.write_str("null")?;
    }
    w.write_str(",\"correspondence\":")?;
    if let Some(b) = binding {
        laylark_evidence::write_value(&b.row, w)?;
    } else {
        w.write_str("null")?;
    }
    w.write_str(",\"flatten_copy\":")?;
    if let Some(fc) = p.id().flatten_copy {
        write!(w, "{fc}")?;
    } else {
        w.write_str("null")?;
    }
    w.write_str(if rec.array.is_some() {
        ",\"kind\":\"AREF\",\"loc\":"
    } else {
        ",\"kind\":\"SREF\",\"loc\":"
    })?;
    if let Some(site) = marks_opt.as_deref().and_then(|m| rows::site_ref(m, p.id().place_seq)) {
        write_loc(w, site)?;
    } else {
        w.write_str("null")?;
    }
    if include_parent {
        write!(w, ",\"parent_gen_id\":\"gen:{}\"", pr.parent_gen)?;
    }
    write!(
        w,
        ",\"place_seq\":{},\"target_gen_id\":\"gen:{}\",\"transform\":{{\"abs_angle\":{},\"abs_mag\":{},\"angle\":",
        p.id().place_seq,
        target_gen,
        if pose.abs_angle { "true" } else { "false" },
        if pose.abs_mag { "true" } else { "false" },
    )?;
    laylark_evidence::write_exact_canonical(w, pose.angle.as_ref().unwrap_or(&Num::ZERO))?;
    w.write_str(",\"mag\":")?;
    laylark_evidence::write_exact_canonical(w, pose.mag.as_ref().unwrap_or(&Num::ONE))?;
    w.write_str(",\"points\":[")?;
    if let Some(a) = &rec.array {
        let pts = a.native_points(&p.pos());
        for (i, pt) in pts.iter().enumerate() {
            if i > 0 {
                w.write_char(',')?;
            }
            write_point(w, pt)?;
        }
    } else {
        write_point(w, &p.pos())?;
    }
    w.write_str(if pose.reflect { "],\"reflect\":true}}" } else { "],\"reflect\":false}}" })
}

fn write_value_slice(w: &mut CanonicalWriter<'_, '_>, items: &[V]) -> fmt::Result {
    w.write_char('[')?;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        laylark_evidence::write_value(item, w)?;
    }
    w.write_char(']')
}

fn write_object(w: &mut CanonicalWriter<'_, '_>, map: &Object) -> fmt::Result {
    w.write_char('{')?;
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        laylark_evidence::write_json_string(w, k)?;
        w.write_char(':')?;
        laylark_evidence::write_value(v, w)?;
    }
    w.write_char('}')
}

fn write_master(w: &mut CanonicalWriter<'_, '_>, rows: &Rows, m: &MasterRow) -> fmt::Result {
    w.write_str("{\"final_strname\":")?;
    laylark_evidence::write_logical_bytes(w, &m.final_strname).map_err(|_| fmt::Error)?;
    w.write_str(",\"hcell_subckt\":")?;
    if let Some(sub) = &m.hcell_subckt {
        laylark_evidence::write_json_string(w, sub)?;
    } else {
        w.write_str("null")?;
    }
    w.write_str(",\"logical_generations\":[")?;
    for (i, &gi) in m.gen_indices.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        laylark_evidence::write_value(&rows.generations[gi], w)?;
    }
    write!(w, "],\"merge_count\":{},\"referencing_placements\":[", m.gen_indices.len())?;
    for (i, &pi) in m.ref_placements.iter().enumerate() {
        if i > 0 {
            w.write_char(',')?;
        }
        write_placement(w, rows, &rows.placements[pi], true, None)?;
    }
    w.write_str("],\"source_kind\":")?;
    laylark_evidence::write_json_string(w, m.source_kind)?;
    w.write_char('}')
}

fn write_check_row(
    w: &mut CanonicalWriter<'_, '_>,
    rows: &Rows,
    row: &CheckRow,
    target_remap: Option<&BTreeMap<usize, usize>>,
) -> fmt::Result {
    w.write_char('{')?;
    let mut first = true;
    let mut wrote_placements = false;
    for (k, v) in &row.fields {
        if !wrote_placements && k.as_str() > "placements" {
            if !first {
                w.write_char(',')?;
            }
            first = false;
            wrote_placements = true;
            w.write_str("\"placements\":[")?;
            for (i, pr) in rows.placements[row.placements.clone()].iter().enumerate() {
                if i > 0 {
                    w.write_char(',')?;
                }
                write_placement(w, rows, pr, false, target_remap)?;
            }
            w.write_char(']')?;
        }
        if !first {
            w.write_char(',')?;
        }
        first = false;
        laylark_evidence::write_json_string(w, k)?;
        w.write_char(':')?;
        laylark_evidence::write_value(v, w)?;
    }
    if !wrote_placements {
        if !first {
            w.write_char(',')?;
        }
        w.write_str("\"placements\":[")?;
        for (i, pr) in rows.placements[row.placements.clone()].iter().enumerate() {
            if i > 0 {
                w.write_char(',')?;
            }
            write_placement(w, rows, pr, false, target_remap)?;
        }
        w.write_char(']')?;
    }
    w.write_char('}')
}

fn stream_manifest(
    budget: &mut crate::Budget<'_>,
    gds_hex: &str,
    rows: &Rows,
    limits: Limits,
) -> Result<StructureManifest> {
    let mut w = CanonicalWriter::new(budget, limits);
    let write_res = (|| -> fmt::Result {
        w.write_str("{\"gds_md5\":")?;
        laylark_evidence::write_json_string(&mut w, gds_hex)?;
        w.write_str(",\"generations\":")?;
        write_value_slice(&mut w, &rows.generations)?;
        w.write_str(",\"hcell\":")?;
        write_value_slice(&mut w, &rows.hcell)?;
        w.write_str(",\"logical_roots\":")?;
        write_value_slice(&mut w, &rows.roots)?;
        write!(w, ",\"master_count\":{},\"masters\":[", rows.masters.len())?;
        for (i, m) in rows.masters.iter().enumerate() {
            if i > 0 {
                w.write_char(',')?;
            }
            write_master(&mut w, rows, m)?;
        }
        w.write_str("],\"output_roots\":")?;
        write_value_slice(&mut w, &rows.roots)?;
        write!(
            w,
            ",\"schema\":\"{}\",\"schema_version\":\"{}\",\"total_merge_count\":{}}}",
            StructureManifest::SCHEMA.name(),
            laylark_evidence::SCHEMA_VERSION,
            rows.generations.len() - rows.masters.len(),
        )
    })();
    if write_res.is_err() {
        return Err(w.take_err());
    }
    let bytes = w.finish()?;
    Ok(StructureManifest::from_canonical_json(bytes, limits)?)
}

#[expect(clippy::too_many_arguments, reason = "top-level E.3 streaming fields")]
fn stream_evidence(
    budget: &mut crate::Budget<'_>,
    gds_hex: &str,
    dbu: &V,
    grid: &V,
    mode: &str,
    rounding: &V,
    tech: &V,
    source_inputs: &Object,
    conn: &V,
    conn_hash: &V,
    conn_source: &V,
    rows: &Rows,
    snapshots: &[V],
    limits: Limits,
) -> Result<CheckEvidence> {
    let mut w = CanonicalWriter::new(budget, limits);
    let write_res = (|| -> fmt::Result {
        w.write_str("{\"bound_tech_impl\":")?;
        laylark_evidence::write_value(tech, &mut w)?;
        w.write_str(",\"connectivity_md5\":")?;
        laylark_evidence::write_value(conn_hash, &mut w)?;
        w.write_str(",\"connectivity_rules\":")?;
        laylark_evidence::write_value(conn, &mut w)?;
        w.write_str(",\"connectivity_source\":")?;
        laylark_evidence::write_value(conn_source, &mut w)?;
        w.write_str(",\"effective_dbu_um\":")?;
        laylark_evidence::write_value(dbu, &mut w)?;
        w.write_str(",\"effective_grid_um\":")?;
        laylark_evidence::write_value(grid, &mut w)?;
        w.write_str(",\"eval_mode\":")?;
        laylark_evidence::write_json_string(&mut w, mode)?;
        w.write_str(",\"external_gds_provenance\":")?;
        write_value_slice(&mut w, &rows.provenance)?;
        w.write_str(",\"gds_md5\":")?;
        laylark_evidence::write_json_string(&mut w, gds_hex)?;
        w.write_str(",\"generations\":[")?;
        let mut first_gen = true;
        for (i, row) in rows.checks.iter().enumerate() {
            if !first_gen {
                w.write_char(',')?;
            }
            first_gen = false;
            let remap = rows
                .evidence_pure_missing
                .get(i)
                .copied()
                .unwrap_or(false)
                .then_some(&rows.evidence_clone_of);
            write_check_row(&mut w, rows, row, remap)?;
        }
        for row in &rows.evidence_extra_checks {
            if !first_gen {
                w.write_char(',')?;
            }
            first_gen = false;
            write_check_row(&mut w, rows, row, Some(&rows.evidence_clone_of))?;
        }
        w.write_str("],\"lenient_netlist_rounding\":")?;
        laylark_evidence::write_value(rounding, &mut w)?;
        w.write_str(",\"logical_roots\":")?;
        write_value_slice(&mut w, rows.evidence_roots.as_deref().unwrap_or(&rows.roots))?;
        w.write_str(",\"netlist_snapshots\":")?;
        write_value_slice(&mut w, snapshots)?;
        write!(
            w,
            ",\"schema\":\"{}\",\"schema_version\":\"{}\",\"source_inputs\":",
            CheckEvidence::SCHEMA.name(),
            laylark_evidence::SCHEMA_VERSION,
        )?;
        write_object(&mut w, source_inputs)?;
        w.write_str(",\"unexecuted_assertions\":")?;
        write_value_slice(&mut w, &rows.unexecuted)?;
        w.write_char('}')
    })();
    if write_res.is_err() {
        return Err(w.take_err());
    }
    let bytes = w.finish()?;
    Ok(CheckEvidence::from_canonical_json(bytes, limits)?)
}
impl From<SchemaError> for EvalError {
    fn from(err: SchemaError) -> Self {
        match err {
            SchemaError::Limit => limit("memory"),
            SchemaError::DuplicateKey(_) => Self::Internal("duplicate delivery key"),
            SchemaError::Invalid(s) | SchemaError::At { reason: s, .. } => Self::Internal(s),
            SchemaError::Sink => Self::Internal("Appendix E sink"),
        }
    }
}
fn unavailable() -> V {
    text("not_applicable")
}
fn pending() -> V {
    text("not_generated")
}
impl Documents {
    pub(crate) fn capture_overrides(
        &mut self,
        map: &crate::assembly::Overrides,
        budget: &mut crate::Budget<'_>,
    ) -> Result<()> {
        if !map.is_empty() {
            let value = redirects(map);
            charge(budget, &value)?;
            self.overrides = Some(value);
        }
        Ok(())
    }
}
fn redirects(map: &crate::assembly::Overrides) -> V {
    arr(map.iter().map(|((root, file, path, name), ((target, to), symbol))| {
        obj([
            ("caller_root", text(root)),
            ("caller_file", file.as_ref().map_or(V::Null, text)),
            ("from_path", text(path)),
            ("from_symbol", text(name)),
            ("to_root", text(target)),
            ("to_path", text(to)),
            ("to_symbol", text(symbol)),
        ])
    }))
}
pub(in crate::engine) fn netlist_map(
    map: &BTreeMap<String, crate::NetlistOverride>,
    aliases: &BTreeMap<&str, String>,
) -> V {
    V::Object(
        map.iter()
            .map(|(name, n)| {
                let count = n.roots.as_ref().map_or(1, Vec::len);
                (
                    aliases.get(name.as_str()).unwrap_or(name).clone(),
                    obj([
                        ("path", text(&n.path)),
                        ("format", n.format.as_ref().map_or(V::Null, text)),
                        (
                            "section",
                            n.section.as_deref().map_or(V::Null, |s| text(display_name(s))),
                        ),
                        ("md5", n.md5.as_ref().map_or(V::Null, text)),
                        ("roots", arr((0..count).map(|i| text(format!("root_{i}"))))),
                    ]),
                )
            })
            .collect(),
    )
}
fn diagnostic(d: &Diagnostic, budget: &mut crate::Budget<'_>) -> Result<V> {
    let mut fields = object([
        ("code", text(d.code.as_str())),
        ("message", text(&d.message)),
        ("loc", d.loc.as_ref().map_or(V::Null, loc)),
    ]);
    // E.4 related locations require one-based text coordinates. File-only
    // notes remain on the I-00 diagnostic.
    let mut related = Vec::new();
    for site in &d.related {
        let Loc::Text(t) = &site.loc else { continue };
        budget.reserve(
            320u64.checked_add(t.path.rel().len() as u64).ok_or_else(|| limit("memory"))?,
        )?;
        related.try_reserve(1).map_err(|_| limit("memory"))?;
        related.push(loc(&site.loc));
    }
    if !related.is_empty() {
        fields.insert("related".into(), V::Array(related));
    }
    if let Some(ctx) = &d.context {
        let mut context =
            object([("kind", text(ctx.kind_str())), ("placement_path", unavailable())]);
        match ctx {
            Context::ConfigPreflight { stage, json_pointer } => {
                context.insert("stage".into(), text(stage.as_str()));
                context.insert("step".into(), int(*stage as u8));
                context.insert("json_pointer".into(), text(json_pointer));
            }
            Context::Placement { root, path, .. } => {
                context.insert("root".into(), text(display_name(root)));
                context.insert(
                    "placement_path".into(),
                    arr(path.iter().map(|p| {
                        obj([
                            ("place_seq", int(p.seq)),
                            ("loc", loc(&p.loc)),
                            ("structure", text(display_name(&p.structure))),
                        ])
                    })),
                );
            }
            Context::EntryCall(frames)
            | Context::Generation(frames)
            | Context::ModuleLoad(frames) => {
                context.insert(
                    "stack".into(),
                    arr(frames.iter().map(|f| text(display_name(&f.name)))),
                );
            }
            _ => {}
        }
        fields.insert("execution_context".into(), V::Object(context));
    }
    Ok(V::Object(fields))
}
// E.4 can still name a sealed trial whose candidate failed STRNAME validation.
// Keep the E.1 byte representation, including opaque non-UTF-8 GDS strings.
fn report_bytes(value: V) -> V {
    if value.get("utf8").and_then(V::as_str).is_some_and(host_absolute) {
        V::logical_bytes(b"[redacted]")
    } else {
        value
    }
}
fn warnings(run: &Run<'_>, trace: &Trace, rows: &Rows) -> V {
    let group = |items: Vec<V>| obj([("enabled", V::Bool(true)), ("items", arr(items))]);
    let strname = |g: &Generation| report_bytes(V::logical_bytes(g.cell.name_bytes()));
    let mut boxes = vec![];
    let mut ints = vec![];
    let mut cuts = vec![];
    let mut labels = vec![];
    for (&id, g) in &trace.calls {
        let name = strname(g);
        let gen_id = rows.ids.get(&id).map_or(V::Null, text);
        let bounds = |b: &g::Box2| arr([point(b.lower_left()), point(b.upper_right())]);
        for pair in g.cell.declarations().windows(2) {
            boxes.push(obj([
                ("loc", loc(&pair[1].1)),
                ("previous_loc", loc(&pair[0].1)),
                ("previous_bbox", bounds(&pair[0].0)),
                ("new_bbox", bounds(&pair[1].0)),
                ("gen_id", gen_id.clone()),
                ("strname", name.clone()),
            ]));
        }
        for e in g.cell.cut_warnings() {
            let (Some(cut), Some(l)) = (&e.cut_info, &e.layer) else { continue };
            let mut fields = object([
                ("gen_id", gen_id.clone()),
                ("strname", name.clone()),
                ("layer_ld", layer(l)),
                ("loc", rows::site(&g.marks, e.place_seq)),
                (
                    "negative_locs",
                    arr(cut
                        .negatives
                        .iter()
                        .map(|p| rows::site(&g.marks, p.place_seq))
                        .filter(|x| *x != V::Null)),
                ),
            ]);
            if let Some(seq) = e.pin_seq
                && let Some((name, index)) = g.cell.pin_access_at_seq(seq)
            {
                fields.insert("pin_name".into(), text(display_name(name)));
                fields.insert("place_index".into(), int(index));
            }
            match &cut.detail {
                l::CutDetail::Area { before, surviving_area, fully_cut } => {
                    fields.extend(object([
                        ("bbox_before", bounds(before)),
                        ("surviving_area", V::from(surviving_area)),
                        ("fully_cut", V::Bool(*fully_cut)),
                    ]));
                    cuts.push(V::Object(fields))
                }
                l::CutDetail::LabelDeleted { text: label, position } => {
                    fields.extend(object([
                        ("label", report_bytes(V::logical_bytes(label))),
                        ("registration_point", point(position)),
                    ]));
                    labels.push(V::Object(fields))
                }
            }
        }
    }
    for (_, marks) in &trace.aborted {
        for pair in marks.boxes.windows(2) {
            let bounds = |b: &g::Box2| arr([point(b.lower_left()), point(b.upper_right())]);
            boxes.push(obj([
                ("loc", loc(&pair[1].1)),
                ("previous_loc", loc(&pair[0].1)),
                ("previous_bbox", bounds(&pair[0].0)),
                ("new_bbox", bounds(&pair[1].0)),
                ("gen_id", V::Null),
                ("strname", V::Null),
            ]));
        }
    }
    for (index, d) in run.warnings.iter().enumerate() {
        if d.code.as_str() != "warning:int-from-num" {
            continue;
        }
        let Some(laylark_diag::Value::Exact(n)) =
            d.extra.iter().find(|(k, _)| k == "value").map(|x| &x.1)
        else {
            continue;
        };
        let phase = match d.context {
            Some(Context::Generation(_)) => "cell",
            Some(Context::EntryCall(_)) => "entry",
            _ => "module_load",
        };
        let owner = trace.warning_owners.get(&index);
        let generation = owner.and_then(|id| rows.ids.get(id)).map_or(V::Null, text);
        let name = owner.and_then(|id| trace.calls.get(id)).map_or(V::Null, strname);
        ints.push(obj([
            ("phase", text(phase)),
            ("gen_id", generation),
            ("strname", name),
            ("loc", d.loc.as_ref().map_or(V::Null, loc)),
            ("value", obj([("num", text(&n.num)), ("den", text(&n.den)), ("text", text(&n.text))])),
        ]));
    }
    obj([
        ("bbox_redefined", group(boxes)),
        ("label_deleted", group(labels)),
        ("pin_render_cut", group(cuts)),
        ("int_from_num", group(ints)),
    ])
}
fn skipped(rows: &Rows) -> V {
    let mut all = BTreeMap::<(String, u64), (u64, Vec<V>)>::new();
    for row in &rows.checks {
        for group in
            row.fields.get("special_layer_shapes").and_then(V::as_array).into_iter().flatten()
        {
            if let Some(V::Integer(n)) = group.get("layer")
                && let Some(d) = group.get("datatype").and_then(V::as_u64)
            {
                let (total, items) = all.entry((n.clone(), d)).or_default();
                let count = group.get("shapes").and_then(V::as_array).map_or(0, |v| v.len() as u64);
                *total += count;
                items.push(obj([
                    ("gen_id", row.fields.get("gen_id").cloned().unwrap_or(V::Null)),
                    (
                        "strname",
                        row.fields.get("final_strname").cloned().map_or(V::Null, report_bytes),
                    ),
                    ("shape_count", int(count)),
                ]));
            }
        }
    }
    arr(all.into_iter().map(|((n, d), (total, items))| {
        obj([
            ("layer_ld", arr([int(n), int(d)])),
            ("shape_count", int(total)),
            ("structure_count", int(items.len())),
            ("structures", arr(items)),
        ])
    }))
}
pub(crate) fn publish(
    run: &mut Run<'_>,
    cfg: &crate::Config,
    opts: &crate::GenerateOptions,
    evaluated: &Result<(usize, domain::Output)>,
    docs: &mut Documents,
) -> Result<()> {
    let need_report = docs.artifacts.contains(crate::ArtifactMask::REPORT);
    let need_report_on_err =
        need_report || docs.artifacts.contains(crate::ArtifactMask::REPORT_ON_ERROR);
    let emit_report = need_report || (evaluated.is_err() && need_report_on_err);
    let need_manifest = docs.artifacts.contains(crate::ArtifactMask::MANIFEST)
        || (need_report && evaluated.is_ok());
    let need_evidence = docs.artifacts.contains(crate::ArtifactMask::EVIDENCE)
        || (need_report && evaluated.is_ok());
    if evaluated.is_err() {
        if !emit_report {
            return Ok(());
        }
    } else if !docs.recording && !need_manifest && !need_evidence && !need_report {
        docs.query = run.job.query.take();
        return Ok(());
    }
    let mut trace = std::mem::take(&mut run.job.trace);
    let ready = !run.entry_root.is_empty();
    let need_source_inputs = need_evidence || emit_report;
    let (versions, dialects, source_inputs) = if need_source_inputs {
        let roots = arr(cfg.roots.iter().filter(|_| ready).map(|(id, root)| {
            let label = root.label.as_deref().filter(|s| !host_absolute(s));
            let mut row = object([
                ("id", text(id)),
                ("label", label.map_or(V::Null, text)),
                (
                    "mounts",
                    V::Object(root.mounts.iter().map(|(s, t)| (s.clone(), text(t))).collect()),
                ),
                ("gds_names", gds_names(root)),
            ]);
            if root.kind != crate::MountKind::Module {
                row.insert("kind".into(), text(root.kind.as_str()));
            }
            if root.maturity != crate::MountMaturity::Release {
                row.insert("maturity".into(), text(root.maturity.as_str()));
            }
            V::Object(row)
        }));
        let versions = arr(run.job.sources.iter().map(|(s, hash, version)| {
            obj([
                ("root", text(&s.root.0)),
                ("file", text(&s.module)),
                ("lang_version", version.as_ref().map_or(V::Null, text)),
                ("md5", text(hash)),
            ])
        }));
        let dialects = if emit_report {
            arr(trace.net_inputs.iter().map(|v| {
                let f = |k| v.get(k).cloned().unwrap_or(V::Null);
                obj([
                    ("logical_name", f("logical_name")),
                    ("declared", f("dialect")),
                    ("participating", f("participating_dialects")),
                    ("excluded", f("excluded_dialects")),
                ])
            }))
        } else {
            V::Null
        };
        if evaluated.is_ok() {
            for file in trace.gds_files.values() {
                charge(&mut run.budget, file)?;
            }
        }
        let source_inputs = object([
            ("roots", roots),
            ("sources", versions.clone()),
            ("external_gds", arr(trace.gds_files.values().cloned())),
            ("netlists", arr(std::mem::take(&mut trace.net_inputs))),
        ]);
        (versions, dialects, source_inputs)
    } else {
        (V::Null, V::Null, Object::new())
    };
    let mut tech = unavailable();
    let mut conn = V::Null;
    let mut has_connectivity = false;
    let mut args = BTreeMap::new();
    let single = opts.single_cell.is_some();
    let mut rows = Rows::default();
    let mut summary = pending();
    let mut outputs = if emit_report {
        object([
            ("gds_md5", pending()),
            ("structure_manifest_md5", pending()),
            ("check_evidence_md5", pending()),
        ])
    } else {
        Object::new()
    };
    let (mut dbu, mut grid, mut raw) = (unavailable(), unavailable(), pending());
    let mode =
        if opts.lenient || opts.measurement_default.is_some() || opts.netlist_rounding.is_some() {
            "lenient"
        } else {
            "conservative"
        };
    let mut rounding = Object::new();
    if need_source_inputs {
        if let Some(grid) = &opts.netlist_rounding {
            rounding.insert("sqrt_floor_to".into(), V::from(grid));
        }
        if let Some(g) = &run.job.grid {
            dbu = V::from(g.dbu());
            grid = V::from(g.step());
            if evaluated.is_ok() {
                let (u, m) = g.units().values().map_err(|_| invalid())?;
                raw = obj([
                    ("raw_hex_16b", text(hex(&g.units().bytes())?)),
                    ("user_unit_per_dbu", V::from(&u)),
                    ("meters_per_dbu", V::from(&m)),
                ]);
            }
        }
    }
    if let Some(id) = run.job.bound {
        let Data::Class(c) = &run.objects[id].data else { return Err(invalid()) };
        let p = c.program.clone();
        tech = obj([
            ("root", text(&p.source.root.0)),
            ("file", text(&p.source.module)),
            ("file_md5", text(domain::digest(p.cst.source().bytes())?)),
            ("class", text(&c.name)),
            ("source", text(if single { "run_config" } else { "entry" })),
        ]);
        if evaluated.is_ok() {
            let need_conn = need_evidence || docs.recording;
            let need_args = need_manifest || docs.recording || (need_report && single);
            if need_conn || need_args {
                let mut vm = Engine::new(run, &p, 0);
                if need_conn {
                    let member = vm.class_type_member(id, "connectivity")?;
                    if let Ok(d) = vm.dv(member)
                        && let Domain::Rule("connectivity", rules) = d.as_ref()
                    {
                        has_connectivity = true;
                        if need_evidence {
                            charge(&mut vm.run.budget, rules)?;
                            conn = rules.clone();
                        }
                    }
                }
                if need_args {
                    for (&id, g) in &trace.calls {
                        let mut fields = Object::new();
                        for (n, i) in &g.args {
                            fields.insert(n.clone(), vm.structural(*i, false)?);
                        }
                        args.insert(id, V::Object(fields));
                    }
                }
            }
        }
    }
    let limits = Limits {
        max_bytes: usize::try_from(run.budget.limits.memory_bytes).map_err(|_| limit("memory"))?,
        ..Default::default()
    };
    let mut diagnostics = vec![];
    let mut skipped_layers = pending();
    let status = match evaluated {
        Ok((_, out)) => {
            rows = Rows::build(
                run,
                &trace,
                &args,
                need_manifest,
                need_evidence,
                need_report,
                docs.recording,
            )?;
            if docs.recording {
                docs.record = Some(record::export(
                    run,
                    &trace,
                    &rows,
                    out.gds_md5,
                    out.gds_length,
                    &args,
                    &tech,
                    docs,
                )?);
                let meta_netlists = if need_source_inputs {
                    source_inputs
                        .get("netlists")
                        .and_then(V::as_array)
                        .map(<[V]>::to_vec)
                        .unwrap_or_default()
                } else {
                    std::mem::take(&mut trace.net_inputs)
                };
                docs.meta = Some(crate::RecordingMeta {
                    sources: run
                        .job
                        .sources
                        .iter()
                        .map(|(s, _, _)| (s.root.0.clone(), s.module.clone()))
                        .collect(),
                    source_md5s: run.job.sources.iter().map(|(_, hash, _)| hash.clone()).collect(),
                    external_gds: trace.gds_files.values().cloned().collect(),
                    netlists: meta_netlists,
                    gen_ids: (0..rows.gen_count as u64).collect(),
                    logical_roots: (0..run.job.roots.len()).map(|i| format!("root:{i}")).collect(),
                    entry_target: trace.entry.as_ref().map(|(n, _)| n.clone()),
                    has_connectivity,
                    missing_netlists: run.job.missing_netlists.clone(),
                });
            }
            docs.query = run.job.query.take();
            if !need_manifest && !need_evidence && !need_report {
                return Ok(());
            }
            let gds_hex = hex(&out.gds_md5)?;
            let gds = text(&gds_hex);
            let count = int(rows.master_count);
            let merges = int(rows.gen_count - rows.master_count);
            if need_report {
                summary = obj([
                    ("master_count", count),
                    ("merge_count", merges),
                    ("output_roots", copy_rows(&mut run.budget, &rows.roots)?),
                ]);
            }
            let manifest_md5 = if need_manifest {
                let manifest = stream_manifest(&mut run.budget, &gds_hex, &rows, limits)?;
                let hash = text(hex(&manifest.md5()?.bytes())?);
                docs.manifest = Some(manifest);
                hash
            } else {
                pending()
            };
            if need_report {
                skipped_layers = skipped(&rows);
            }
            let evidence_md5 = if need_evidence {
                let (conn_source, conn_hash) = if conn == V::Null {
                    (V::Null, V::Null)
                } else {
                    (
                        text("tech().connectivity"),
                        text(domain::digest(format!("{conn:?}\n").as_bytes())?),
                    )
                };
                for value in source_inputs.values() {
                    charge(&mut run.budget, value)?;
                }
                let rounding_val =
                    if mode == "lenient" { V::Object(rounding.clone()) } else { V::Null };
                let evidence = stream_evidence(
                    &mut run.budget,
                    &gds_hex,
                    &dbu,
                    &grid,
                    mode,
                    &rounding_val,
                    &tech,
                    &source_inputs,
                    &conn,
                    &conn_hash,
                    &conn_source,
                    &rows,
                    &trace.snapshots,
                    limits,
                )?;
                let hash = text(hex(&evidence.md5()?.bytes())?);
                docs.evidence = Some(evidence);
                hash
            } else {
                pending()
            };
            if !need_report {
                return Ok(());
            }
            outputs = object([
                ("gds_md5", gds),
                ("structure_manifest_md5", manifest_md5),
                ("check_evidence_md5", evidence_md5),
            ]);
            "ok"
        }
        Err(EvalError::Diagnostic(d)) => {
            diagnostics.push(diagnostic(d, &mut run.budget)?);
            if d.kind == Kind::ResourceAbort { "resource_abort" } else { "error" }
        }
        Err(_) => return Ok(()),
    };
    rows.classify_trials(&trace);
    let mut all = source_inputs;
    all.extend(object([
        (
            "gds_search_paths",
            arr(opts.gds_search_paths.iter().enumerate().map(|(i, _)| text(format!("gds_{i}")))),
        ),
        ("prelude", obj([("lang_version", text("0.2")), ("md5", text(crate::PRELUDE_MD5))])),
        ("bound_tech_impl", tech),
    ]));
    let requested = cfg
        .entry_name
        .as_ref()
        .or_else(|| opts.single_cell.as_ref().map(|s| &s.cell))
        .filter(|_| ready);
    let mut entry = object([
        ("kind", text(if single { "single_cell" } else { "entry" })),
        ("selection_mode", text(if requested.is_some() { "explicit" } else { "automatic" })),
        ("requested", requested.map_or(V::Null, text)),
        ("target", trace.entry.as_ref().map_or_else(unavailable, |(n, _)| text(n))),
        ("failed_before_load", V::Bool(run.job.sources.is_empty())),
    ]);
    if let Some((_, s)) = &trace.entry
        && matches!(s, Loc::Text(_))
    {
        entry.insert("loc".into(), loc(s));
    }
    if single {
        entry.insert(
            "args".into(),
            run.job.roots.first().and_then(|r| args.get(&r.0)).cloned().unwrap_or_else(|| arr([])),
        );
    }
    let mut modes =
        object([("eval_mode", text(mode)), ("skipped_non_output_layers", skipped_layers)]);
    let mut lenient = unavailable();
    if mode == "lenient" {
        if let Some((g, r)) = &opts.measurement_default {
            rounding.insert("grid".into(), V::from(g));
            rounding.insert("rounding".into(), text(r));
        }
        lenient = V::Object(rounding);
        let measured = trace
            .relaxations
            .iter()
            .filter(|v| v.get("kind").and_then(V::as_str) == Some("measure_global_grid"))
            .count();
        modes.insert(
            "lenient".into(),
            obj([
                ("settings", lenient.clone()),
                ("equivalence_excluded", V::Bool(true)),
                (
                    "counts",
                    obj([
                        ("measure_global_grid", int(measured)),
                        ("netlist_rounding", int(trace.relaxations.len() - measured)),
                        ("placement_rounding", int(0)),
                        ("readback_rounding", int(0)),
                        ("gds_unmapped_drop", int(0)),
                    ]),
                ),
                ("events", V::Array(std::mem::take(&mut trace.relaxations))),
            ]),
        );
    }
    let l = run.budget.limits;

    let implementation = obj([
        ("supported_lang_versions", arr([text("0.2")])),
        ("loaded_file_versions", versions),
        (
            "resource_limits",
            obj([
                ("steps", int(l.steps)),
                ("depth", int(l.depth)),
                ("memory_bytes", int(l.memory_bytes)),
                ("rational_bits", int(l.number_bits)),
            ]),
        ),
        ("boundary_split_algo", text("laylark-layout/1")),
        ("lenient_rules", lenient),
        ("netlist_dialects", dialects),
        ("adapter_diagnostic_ids", V::Object(Object::new())),
    ]);
    let source = if run.job.grid.is_none() {
        unavailable()
    } else if single {
        text("eval_config")
    } else {
        text("entry")
    };
    let units = obj([
        ("source", source),
        ("effective_dbu_um", dbu),
        ("effective_grid_um", grid),
        ("gds_units", raw),
    ]);
    let mut workspace = vec![];
    let mut summaries = BTreeMap::new();
    let executions =
        trace.calls.values().map(|g| g.marks.as_ref()).chain(trace.aborted.iter().map(|(_, m)| m));
    let executed: BTreeSet<_> = executions.flat_map(|m| m.executed.keys()).collect();
    // E.4 also observes trials and unsealed calls. E.3 remains output-only.
    let completed =
        trace.calls.iter().map(|(id, g)| (rows.ids[id].clone(), &g.site, g.marks.as_ref()));
    let aborted =
        trace.aborted.iter().enumerate().map(|(i, (site, m))| (format!("aborted:{i}"), site, m));
    for (id, site, marks) in completed.chain(aborted) {
        for (key, u) in &marks.candidates {
            if marks.executed.contains_key(key) {
                continue;
            }
            let missing = !executed.contains(key);
            if evaluated.is_ok() {
                charge(&mut run.budget, u)?;
            }
            let mut fields = u.as_object().cloned().ok_or_else(invalid)?;
            let owner = marks.owner.as_ref().ok_or_else(invalid)?;
            let lexical_root = u
                .get("loc")
                .and_then(|loc| loc.get("root"))
                .and_then(V::as_str)
                .ok_or_else(invalid)?;
            if lexical_root != run.entry_root {
                let key = lexical_root.to_owned();
                let counts = summaries.entry(key).or_insert((0u64, 0u64));
                counts.0 += 1;
                counts.1 += u64::from(missing);
            } else {
                fields.insert("cell_source".into(), rows::source(Some(owner)));
                fields.insert("gen_id".into(), text(&id));
                fields.insert("call_loc".into(), loc(site));
                fields.insert("unexecuted_in_run".into(), V::Bool(missing));
                workspace.push(V::Object(fields));
            }
        }
    }
    let missing = obj([
        ("entry_root_items", arr(workspace)),
        (
            "other_root_summaries",
            arr(summaries.into_iter().map(|(p, (count, global))| {
                obj([
                    ("root", text(p)),
                    ("unexecuted_count", int(count)),
                    ("unexecuted_in_run_count", int(global)),
                ])
            })),
        ),
    ]);
    let external = obj([
        ("source_files", arr(std::mem::take(&mut trace.gds_files).into_values())),
        ("reference_contexts", arr(std::mem::take(&mut trace.contexts))),
    ]);
    let warnings = warnings(run, &trace, &rows);
    let mut fields = object([
        ("status", text(status)),
        ("completed", V::Bool(evaluated.is_ok())),
        (
            "tool",
            obj([("name", text("laylark-eval")), ("version", text(env!("CARGO_PKG_VERSION")))]),
        ),
        ("entry", V::Object(entry)),
        ("inputs", V::Object(all)),
        ("outputs", V::Object(outputs)),
        ("implementation_defined", implementation),
        ("modes", V::Object(modes)),
        ("units", units),
        ("external_gds", external),
        ("masters_summary", summary),
        ("trial_generations", arr(rows.trials)),
        ("warnings", warnings),
        ("unexecuted_assertions", missing),
        ("diagnostics", arr(diagnostics)),
    ]);
    if !cfg.load_overrides.is_empty() {
        fields.insert("load_overrides".into(), docs.overrides.take().unwrap_or_else(unavailable));
    }
    if let Some(map) = run.job.netlist_map.take() {
        fields.insert("netlist_map".into(), map);
    }
    docs.report = Some(EvalReport::from_fields(fields, limits)?);
    Ok(())
}
