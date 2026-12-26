//! E.2–E.4. All product digests bind the canonical I-05 encoding including LF.
use super::*;
use laylark_diag::{Context, Diagnostic, Kind};
use laylark_evidence::{CheckEvidence, EvalReport, Limits, SchemaError, StructureManifest};
use rows::Rows;
pub(crate) enum EncodedSidecar {
    Inline(Vec<u8>),
    Spilled(crate::SpillStore),
}

#[derive(Default)]
pub(crate) struct Documents {
    pub(crate) recording: bool,
    pub(crate) spill: Option<crate::SpillConfig>,
    pub(crate) overrides: Option<V>,
    pub(crate) policy: Option<laylark_evidence::Md5Digest>,
    pub(crate) logical_roots: BTreeMap<u32, u32>,
    pub(crate) extra_builtins: bool,
    pub(crate) origins: crate::Origins,
    pub(crate) query: Option<Box<Query>>,
    pub(crate) record: Option<EncodedSidecar>,
    pub(crate) manifest: Option<StructureManifest>,
    pub(crate) evidence: Option<CheckEvidence>,
    pub(crate) report: Option<EvalReport>,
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
                && let Some((name, index)) = usize::try_from(seq)
                    .ok()
                    .and_then(|i| g.cell.events().get(i))
                    .and_then(|p| p.access.as_ref())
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
        for group in row.get("special_layer_shapes").and_then(V::as_array).into_iter().flatten() {
            if let Some(V::Integer(n)) = group.get("layer")
                && let Some(d) = group.get("datatype").and_then(V::as_u64)
            {
                let (total, items) = all.entry((n.clone(), d)).or_default();
                let count = group.get("shapes").and_then(V::as_array).map_or(0, |v| v.len() as u64);
                *total += count;
                items.push(obj([
                    ("gen_id", row.get("gen_id").cloned().unwrap_or(V::Null)),
                    ("strname", row.get("final_strname").cloned().map_or(V::Null, report_bytes)),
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
    let mut trace = std::mem::take(&mut run.job.trace);
    let ready = !run.entry_root.is_empty();
    let roots = arr(cfg.roots.iter().filter(|_| ready).map(|(id, root)| {
        let label = root.label.as_deref().filter(|s| !host_absolute(s));
        let mut row = object([
            ("id", text(id)),
            ("label", label.map_or(V::Null, text)),
            ("mounts", V::Object(root.mounts.iter().map(|(s, t)| (s.clone(), text(t))).collect())),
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
    let dialects = arr(trace.net_inputs.iter().map(|v| {
        let f = |k| v.get(k).cloned().unwrap_or(V::Null);
        obj([
            ("logical_name", f("logical_name")),
            ("declared", f("dialect")),
            ("participating", f("participating_dialects")),
            ("excluded", f("excluded_dialects")),
        ])
    }));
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
    let mut tech = unavailable();
    let mut conn = V::Null;
    let mut args = BTreeMap::new();
    let single = opts.single_cell.is_some();
    let mut rows = Rows::default();
    let mut summary = pending();
    let mut outputs = object([
        ("gds_md5", pending()),
        ("structure_manifest_md5", pending()),
        ("check_evidence_md5", pending()),
    ]);
    let (mut dbu, mut grid, mut raw) = (unavailable(), unavailable(), pending());
    let mode =
        if opts.lenient || opts.measurement_default.is_some() || opts.netlist_rounding.is_some() {
            "lenient"
        } else {
            "conservative"
        };
    let mut rounding = Object::new();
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
            let mut vm = Engine::new(run, &p, 0);
            let member = vm.class_type_member(id, "connectivity")?;
            if let Ok(d) = vm.dv(member)
                && let Domain::Rule("connectivity", rules) = d.as_ref()
            {
                charge(&mut vm.run.budget, rules)?;
                conn = rules.clone();
            }
            for (&id, g) in &trace.calls {
                let mut fields = Object::new();
                for (n, i) in &g.args {
                    fields.insert(n.clone(), vm.structural(*i, false)?);
                }
                args.insert(id, V::Object(fields));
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
            rows = Rows::build(run, &trace, &args)?;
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
            }
            docs.query = run.job.query.take();
            let gds = text(hex(&out.gds_md5)?);
            let count = int(rows.master.len());
            let merges = int(rows.generations.len() - rows.master.len());
            summary = obj([
                ("master_count", count.clone()),
                ("merge_count", merges.clone()),
                ("output_roots", copy_rows(&mut run.budget, &rows.roots)?),
            ]);
            let manifest = StructureManifest::from_fields(
                object([
                    ("gds_md5", gds.clone()),
                    ("master_count", count),
                    ("total_merge_count", merges),
                    ("logical_roots", copy_rows(&mut run.budget, &rows.roots)?),
                    ("output_roots", copy_rows(&mut run.budget, &rows.roots)?),
                    ("masters", arr(std::mem::take(&mut rows.master))),
                    ("generations", arr(std::mem::take(&mut rows.generations))),
                    ("hcell", arr(std::mem::take(&mut rows.hcell))),
                ]),
                limits,
            )?;
            let (conn_source, conn_hash) = if conn == V::Null {
                (V::Null, V::Null)
            } else {
                (
                    text("tech().connectivity"),
                    text(domain::digest(format!("{conn:?}\n").as_bytes())?),
                )
            };
            skipped_layers = skipped(&rows);
            for value in source_inputs.values() {
                charge(&mut run.budget, value)?;
            }
            let evidence = CheckEvidence::from_fields(
                object([
                    ("gds_md5", gds.clone()),
                    ("effective_dbu_um", dbu.clone()),
                    ("effective_grid_um", grid.clone()),
                    ("eval_mode", text(mode)),
                    (
                        "lenient_netlist_rounding",
                        if mode == "lenient" { V::Object(rounding.clone()) } else { V::Null },
                    ),
                    ("bound_tech_impl", tech.clone()),
                    ("source_inputs", V::Object(source_inputs.clone())),
                    ("connectivity_rules", conn),
                    ("connectivity_md5", conn_hash),
                    ("connectivity_source", conn_source),
                    ("logical_roots", copy_rows(&mut run.budget, &rows.roots)?),
                    ("generations", arr(std::mem::take(&mut rows.checks))),
                    ("external_gds_provenance", arr(std::mem::take(&mut rows.provenance))),
                    ("netlist_snapshots", arr(std::mem::take(&mut trace.snapshots))),
                    ("unexecuted_assertions", arr(std::mem::take(&mut rows.unexecuted))),
                ]),
                limits,
            )?;
            outputs = object([
                ("gds_md5", gds),
                ("structure_manifest_md5", text(hex(&manifest.md5()?.bytes())?)),
                ("check_evidence_md5", text(hex(&evidence.md5()?.bytes())?)),
            ]);
            docs.manifest = Some(manifest);
            docs.evidence = Some(evidence);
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
