use super::*;
use laylark_syntax::TemplatePart;

impl Engine<'_, '_> {
    // Lambdas may outlive evaluation of the field where they were created.
    pub(in crate::engine) fn use_template_tree(&mut self, tree: TreeId) -> Result<()> {
        let info = self
            .resolution
            .template_fields
            .iter()
            .find(|f| f.tree == tree)
            .ok_or(EvalError::Internal("missing field scope"))?;
        let t = self
            .program
            .ast
            .info()
            .cell_templates
            .iter()
            .find(|t| t.definition == info.definition)
            .ok_or(EvalError::Internal("missing template"))?;
        let Some(TemplatePart::Field(field)) = t.parts.get(info.part as usize) else {
            return Err(EvalError::Internal("missing field"));
        };
        self.cst = &field.cst;
        self.ast = &field.ast;
        self.anchor = Some(t.anchor);
        self.tree = tree;
        Ok(())
    }

    fn template(&mut self, cell: &Cell) -> Result<String> {
        let Some(t) =
            self.program.ast.info().cell_templates.iter().find(|t| t.definition == cell.stmt)
        else {
            return Err(error(codes::E5_3, "missing cell name"));
        };
        let mut name = String::new();
        for (part, x) in t.parts.iter().enumerate() {
            match x {
                TemplatePart::Text(s) => name.push_str(s),
                TemplatePart::Field(field) => {
                    let info = self
                        .resolution
                        .template_fields
                        .iter()
                        .find(|f| f.definition == cell.stmt && f.part as u64 == part as u64)
                        .ok_or(EvalError::Internal("missing template binding"))?;
                    let mut vm = Engine::new(self.run, self.program, self.env);
                    vm.cst = &field.cst;
                    vm.ast = &field.ast;
                    vm.tree = info.tree;
                    vm.anchor = Some(t.anchor);
                    let v = vm.expr(field.root)?;
                    name.push_str(&vm.display(v, false)?);
                }
            }
        }
        Ok(name)
    }

    // The I-11 key describes relative values. A hit also reuses saved
    // observations and descendant arguments, which can name a specific input.
    fn matches_net_views(&self, saved: &[Id], current: &[Id]) -> bool {
        if saved.is_empty() {
            return true;
        }
        saved.len() == current.len()
            && saved.iter().zip(current).all(|(&a, &b)| {
                let (Data::Domain(a), Data::Domain(b)) = (self.data(a), self.data(b)) else {
                    return false;
                };
                matches!((a.as_ref(), b.as_ref()), (Domain::Net(a), Domain::Net(b)) if a.same_provenance(b))
            })
    }

    pub(in crate::engine) fn generate_cell(
        &mut self,
        f: &Closure,
        c: &Cell,
        bound: Vec<(usize, Id, Option<Ty>)>,
        explicit: Option<Id>,
        site: Option<Loc>,
    ) -> Result<Id> {
        let _generation = self.run.budget.enter()?;
        let explicit = explicit.map(|id| self.string(id).map(str::to_owned)).transpose()?;
        let mut params = Vec::new();
        let bytes = f
            .params
            .iter()
            .try_fold(0u64, |n, p| n.checked_add(32)?.checked_add(p.name.len() as u64));
        self.run.budget.reserve(bytes.ok_or_else(|| limit("memory"))?)?;
        params.try_reserve_exact(bound.len()).map_err(|_| limit("memory"))?;
        let mut bound_types = Vec::new();
        for (formal, (slot, id, ty)) in f.params.iter().zip(bound) {
            if let Some(t) = ty {
                bound_types.push((slot, t));
            }
            params.push((formal.name.clone(), id));
        }
        let mut key = Vec::new();
        let mut nets = Vec::new();
        // A cached body must never bypass the caller's placement restrictions.
        let cache = self.run.job.options.cache
            && self.run.job.defaults == 0
            && self.run.job.read_only_before.is_none()
            && self.run.job.naming.is_none();
        let mut slots = BTreeMap::new();
        let mut net_views = self.snapshot(&mut params, &mut key, &mut nets, cache, &mut slots)?;
        let bound_tech = self.run.job.bound.ok_or_else(bad_tech_call)?;
        self.check_cell_tech(c, bound_tech)?;
        if c.owner.is_some() && params.first().is_none_or(|p| p.1 != bound_tech) {
            let actual = match params.first() {
                Some((_, id)) => match self.data(*id) {
                    Data::Class(_) => self.class_description(*id),
                    other => format!("value of type '{}'", other.kind()),
                },
                None => "no receiver argument".into(),
            };
            return Err(error(
                codes::E18_4,
                format!(
                    "Cell {} ({}, {}) requires its receiver to be the bound implementation {}, got {}",
                    c.source.definition,
                    c.source.root.0,
                    c.source.module,
                    self.class_description(bound_tech),
                    actual
                ),
            ));
        }
        let site = site.unwrap_or_else(|| c.site.clone());
        let depth = self.run.budget.depth.get();
        let pre_key = if cache {
            Some(PreCellKey {
                definition: c.identity,
                source: c.source.clone(),
                check_flatten: c.flat,
                explicit_name: explicit.clone(),
                dependencies: self.run.dependencies.clone(),
                arguments: key.clone(),
                nets: nets.clone(),
            })
        } else {
            None
        };
        if let Some(pk) = &pre_key
            && let Some(hit) = self.run.job.pre_cache.get(pk)
            && depth <= hit.depth
            && self.matches_net_views(&hit.net_views, &net_views)
            && hit.routes.iter().all(|r| r.matches(&self.run.dependencies))
            && let Some(total) = self.run.budget.usage.steps.checked_add(hit.total_work)
            && total <= self.run.budget.limits.steps
        {
            let geom_work = hit.total_geometry_work;
            let hit_name = hit.name.clone();
            let hit_marks = hit.marks.clone();
            let children = hit.children.clone();
            let cell = hit.cell.clone();
            let warnings = hit.warnings.clone();
            let owners = hit.warning_owners.clone();
            let prefix = hit.prefix;
            let routes = hit.routes.clone();
            let relaxations = hit.relaxations.clone();
            if self.run.job.geom.work(geom_work).is_ok() {
                let hit_res = (|| {
                    self.run.budget.reserve(hit_name.len() as u64)?;
                    self.run.job.trials.push((hit_name, site.clone()));
                    self.run.job.routes.extend(routes);
                    self.run.job.trace.relaxations.extend(relaxations);
                    self.run.budget.usage.steps = total;
                    self.run.job.hits += 1;
                    let body_warnings = self.run.warnings.len();
                    if !warnings.is_empty() {
                        self.run.job.frames.push(Frame::new(&c.source.definition, Some(site.clone())));
                        let replay_res: Result<()> = (|| {
                            for mut warning in warnings {
                                self.run.budget.reserve(256)?;
                                if let Some(Context::Generation(frames)) = &mut warning.context {
                                    let tail = frames.split_off(prefix.min(frames.len()));
                                    frames.clone_from(&self.run.job.frames);
                                    frames.extend(tail);
                                }
                                let index = self.run.warnings.len();
                                self.run.warnings.push(warning);
                                self.run.emit(crate::Event::Warning(index))
                            }
                            Ok(())
                        })();
                        self.run.job.frames.pop();
                        replay_res?;
                    }
                    if !owners.is_empty() {
                        let offset = self
                            .run
                            .job
                            .next
                            .checked_add(1)
                            .and_then(|n| n.checked_sub(children.start))
                            .ok_or_else(|| limit("steps"))?;
                        for (i, id) in owners {
                            self.run.job.trace.warning_owners.insert(
                                body_warnings + i,
                                id.checked_add(offset).ok_or_else(|| limit("steps"))?,
                            );
                        }
                    }
                    self.replay_calls(children)?;
                    self.register(cell, hit_marks, site.clone(), params)
                })();
                return hit_res.map_err(|mut e| {
                    if let EvalError::Diagnostic(d) = &mut e
                        && d.context.is_none()
                    {
                        self.run.job.frames.push(Frame::new(&c.source.definition, Some(site.clone())));
                        d.context = Some(Context::Generation(self.run.job.frames.clone()));
                        self.run.job.frames.pop();
                    }
                    e
                });
            }
        }
        // Cold miss (or budget fallback): materialize the lexical cell Env and run template + body.
        let env = self.child(f.scope, f.parent)?;
        self.env = env;
        {
            let frame = &mut self.run.envs[env];
            for (formal, (_, id)) in f.params.iter().zip(&params) {
                frame.slots[formal.slot] = Some(*id);
            }
            for (slot, ty) in bound_types {
                frame.set_type(&mut self.run.budget, slot, ty)?;
            }
        }
        self.run.job.frames.push(Frame::new(&c.source.definition, Some(site.clone())));
        let capture = if let Some(q) = self.run.job.query.as_mut() { q.begin()? } else { false };
        self.run.job.active.push(Active {
            builder: None,
            tech: c.tech.clone(),
            devices: BTreeSet::new(),
            sites: delivery::SiteList::default(),
            rendering: false,
            retained_net_reference: Default::default(),
            marks: delivery::Marks {
                owner: Some(c.source.clone()),
                slots,
                capture,
                frame_start: self.run.job.frames.len(),
                ..Default::default()
            },
        });
        // A template runs in this generation, before the body cache lookup.
        // Its child calls, work and warnings belong to the same cold interval.
        let before_template = self.run.job.next;
        let generation_start = self.run.budget.usage.steps;
        let template_geom_start = self.run.job.geom.usage().work;
        let events_before = self.run.events.len();
        let relaxations_before = self.run.job.trace.relaxations.len();
        let routes_before = self.run.job.routes.len();
        let extra = self.run.job.query.as_ref().map_or(0, |q| q.steps);
        let warning_start = self.run.warnings.len();
        let naming = self.run.job.naming.take();
        let result = (|| {
            let has_explicit_name = explicit.is_some();
            let name = if let Some(name) = explicit {
                name
            } else {
                self.run.job.naming = Some((c.source.clone(), params.clone()));
                let name = self.template(c)?;
                self.run.job.naming = None;
                if c.owner.is_none() {
                    names::apply(&self.run.config.roots[&c.source.root.0].gds_names, name)?
                } else {
                    name
                }
            };
            self.run.job.trials.push((name.clone(), site.clone()));
            self.run.budget.reserve(name.len() as u64)?;
            let mut key_name = String::new();
            key_name.try_reserve_exact(name.len()).map_err(|_| limit("memory"))?;
            key_name.push_str(&name);
            let cached_name = name.clone();
            let key = CellKey {
                definition: c.identity,
                source: c.source.clone(),
                check_flatten: c.flat,
                explicit: has_explicit_name,
                name: key_name,
                dependencies: self.run.dependencies.clone(),
                arguments: key,
                nets,
            };
            // Avoid substituting a body whose saved reads refer to a previous
            // template's producers. A template is always evaluated exactly once.
            let cache =
                cache && self.run.job.active.last().is_some_and(|a| a.marks.reads.is_empty());
            let template_pure = cache
                && pre_key.is_some()
                && self.run.events.len() == events_before
                && self.run.warnings.len() == warning_start
                && self.run.job.next == before_template
                && self.run.job.trace.relaxations.len() == relaxations_before
                && self.run.job.routes.len() == routes_before;
            if cache
                && let Some(hit) = self.run.job.cache.get(&key)
                && depth <= hit.depth
                && self.matches_net_views(&hit.net_views, &net_views)
                && hit.routes.iter().all(|r| r.matches(&self.run.dependencies))
                && let Some(total) = self.run.budget.usage.steps.checked_add(hit.work)
                && total <= self.run.budget.limits.steps
            {
                self.run.job.geom.work(hit.geometry_work)?;
                let hit_marks = hit.marks.clone();
                let children = hit.children.clone();
                let cell = hit.cell.clone();
                let warnings = hit.warnings.clone();
                self.run.job.routes.extend_from_slice(&hit.routes);
                self.run.job.trace.relaxations.extend_from_slice(&hit.relaxations);
                let prefix = hit.prefix;
                self.run.budget.usage.steps = total;
                self.run.job.hits += 1;
                let body_warnings = self.run.warnings.len();
                let owners = hit.warning_owners.clone();
                for mut warning in warnings {
                    self.run.budget.reserve(256)?;
                    if let Some(Context::Generation(frames)) = &mut warning.context {
                        let tail = frames.split_off(prefix.min(frames.len()));
                        frames.clone_from(&self.run.job.frames);
                        frames.extend(tail);
                    }
                    let index = self.run.warnings.len();
                    self.run.warnings.push(warning);
                    self.run.emit(crate::Event::Warning(index))
                }
                let offset = self
                    .run
                    .job
                    .next
                    .checked_add(1)
                    .and_then(|n| n.checked_sub(children.start))
                    .ok_or_else(|| limit("steps"))?;
                for (i, id) in owners {
                    self.run.job.trace.warning_owners.insert(
                        body_warnings + i,
                        id.checked_add(offset).ok_or_else(|| limit("steps"))?,
                    );
                }
                self.replay_calls(children)?;
                let result = self.register(cell, hit_marks, site, params)?;
                for i in warning_start..body_warnings {
                    self.run.job.trace.warning_owners.entry(i).or_insert(self.run.job.next);
                }
                return Ok(result);
            }
            let first_child = self.run.job.next.checked_add(1).ok_or_else(|| limit("steps"))?;
            let start = self.run.budget.usage.steps;
            let geometry_start = self.run.job.geom.usage().work;
            let warnings = self.run.warnings.len();
            let first_route = self.run.job.routes.len();
            let observed = self.run.job.trace.relaxations.len();
            self.begin_cell(c, name, site.clone())?;
            let Stmt::Def(def) = &self.ast.statement(c.stmt).kind else { return Err(invalid()) };
            self.observe_sites(&def.body)?;
            self.block(&def.body)?;
            let cell = self.seal_cell()?;
            let active = self.run.job.active.last_mut().ok_or_else(phase)?;
            active.marks.sites = std::mem::take(&mut active.sites);
            if self.run.job.recording {
                active.marks.descendants =
                    self.run.job.next.checked_sub(before_template).ok_or_else(invalid)?;
                active.marks.explicit = has_explicit_name;
                active.marks.work = (self.run.budget.usage.steps - generation_start)
                    .checked_sub(self.run.job.query.as_ref().map_or(0, |q| q.steps) - extra)
                    .ok_or_else(invalid)?;
                active.marks.definition = Some(c.site.clone());
                let span = self.ast.statement(c.stmt).head.span;
                if let Loc::Text(t) = self.location(span) {
                    self.run.job.active.last_mut().ok_or_else(phase)?.marks.lines =
                        u64::from(t.end.line.saturating_sub(t.start.line)) + 1;
                }
            }
            let active = self.run.job.active.last_mut().ok_or_else(phase)?;
            let retained_net_reference = active.retained_net_reference.get();
            let marks = Arc::new(std::mem::take(&mut active.marks));
            let result = self.register(cell.clone(), marks.clone(), site, params)?;
            let job = &mut self.run.job;
            for index in warning_start..self.run.warnings.len() {
                job.trace.warning_owners.entry(index).or_insert(job.next);
            }
            if cache {
                // Keep provenance views for pre-template caching whenever a template
                // evaluated over netlist views (whose name could depend on provenance).
                let pre_net_views = if !has_explicit_name && !net_views.is_empty() {
                    net_views.clone()
                } else {
                    Vec::new()
                };
                // register replaces this call's arguments on every hit.
                // A leaf without bound observations can therefore still share
                // its body across equivalent relative views. Rounding needs
                // the guard even when the first call produced no events.
                if job.options.netlist_rounding.is_none()
                    && first_child == job.next
                    && !retained_net_reference
                {
                    net_views = Vec::new();
                }
                let warning_owners: Vec<(usize, u64)> = job
                    .trace
                    .warning_owners
                    .range(warnings..)
                    .map(|(&i, &id)| (i - warnings, id))
                    .collect();
                let work = self.run.budget.usage.steps - start;
                let total_work = self.run.budget.usage.steps - generation_start;
                let geometry_work = self.run.job.geom.usage().work - geometry_start;
                let total_geometry_work = self.run.job.geom.usage().work - template_geom_start;
                let warning_list = self.run.warnings[warnings..].to_vec();
                let routes = self.run.job.routes[first_route..].to_vec();
                let relaxations = self.run.job.trace.relaxations[observed..].to_vec();
                let children = first_child..self.run.job.next;
                let prefix = self.run.job.frames.len();
                if template_pure && let Some(pk) = pre_key {
                    let pre_views = if !pre_net_views.is_empty() {
                        pre_net_views
                    } else {
                        net_views.clone()
                    };
                    self.run.job.pre_cache.insert(
                        pk,
                        CachedPre {
                            name: cached_name,
                            net_views: pre_views,
                            children: children.clone(),
                            marks: marks.clone(),
                            cell: cell.clone(),
                            total_work,
                            total_geometry_work,
                            depth,
                            prefix,
                            warnings: warning_list.clone(),
                            warning_owners: warning_owners.clone(),
                            routes: routes.clone(),
                            relaxations: relaxations.clone(),
                        },
                    );
                }
                self.run.job.cache.insert(
                    key,
                    Cached {
                        net_views,
                        children,
                        marks,
                        cell,
                        work,
                        geometry_work,
                        depth,
                        prefix,
                        warnings: warning_list,
                        warning_owners,
                        routes,
                        relaxations,
                    },
                );
            }
            Ok(result)
        })();
        self.run.job.naming = naming;
        let result = result.map_err(|mut e| {
            if let EvalError::Diagnostic(d) = &mut e
                && d.context.is_none()
            {
                d.context = Some(self.run.job.context())
            }
            e
        });
        if let Some(ac) = self.run.job.active.pop()
            && result.is_err()
            && let Some(loc) = self.run.job.frames.last().and_then(|f| f.loc.as_ref())
            && (!ac.marks.candidates.is_empty() || ac.marks.boxes.len() > 1)
        {
            self.run.job.trace.aborted.push((loc.clone(), ac.marks));
        }
        self.run.job.frames.pop();
        result
    }
    fn begin_cell(&mut self, c: &Cell, name: String, site: Loc) -> Result<()> {
        let info =
            layout::CellInfo { name, cell_source: Some(c.source.clone()), check_flatten: c.flat };
        let grid = self.run.job.grid.clone().ok_or_else(phase)?;
        let limit = self.run.budget.limits.memory_bytes;
        let limits =
            layout::Limits { placements: limit / 96, elements: limit / 64, points: limit / 16 };
        let shared = self.run.budget.shared.clone();
        let trace = &mut self.run.job.trace;
        let token = trace.assembly_sites.len();
        trace.assembly_sites.try_reserve(1).map_err(|_| crate::limit("memory"))?;
        trace.assembly_sites.push(site);
        self.run.job.active.last_mut().ok_or_else(phase)?.marks.assembly_site = token;
        let builder = layout::CellBuilder::with_budget(info, grid, limits, move |charge| {
            use layout::Charge;
            let amount = match charge {
                Charge::RawBytes(n) => n,
                Charge::Element { points } => points.saturating_mul(8).saturating_add(16),
                Charge::Seal { events } => events.saturating_mul(32),
                Charge::Copy => 512,
                _ => 48,
            };
            shared.charge(amount, limit)
        })?
        .at(Loc::config(format!("assembly:{token}")));
        self.run.job.active.last_mut().ok_or_else(phase)?.builder = Some(Box::new(builder));

        Ok(())
    }
    fn seal_cell(&mut self) -> Result<Arc<layout::FrozenCell>> {
        let job = &mut self.run.job;
        let ac = job.active.last_mut().ok_or_else(phase)?;
        let builder = ac.builder.take().ok_or_else(phase)?;
        let pages = &job.pages;
        let blobs = &job.blobs;
        let mut load = |h| load_page(pages, blobs, h);
        let mut read = layout::ReadContext::new(&mut job.geom, &mut load);
        let mut budget_err = None;
        let cell = builder
            .freeze_with_loader(&mut read, |h, b| {
                let charge = if pages.is_spilled() { 64 } else { b.len() as u64 };
                if let Err(err) = self.run.budget.reserve(charge) {
                    budget_err = Some(err);
                    return Err(RecordError::Limit);
                }
                pages.insert(h, b)?;
                Ok(())
            })
            .map_err(|err| {
                let mut err = budget_err.unwrap_or_else(|| EvalError::from(err));
                if let EvalError::Diagnostic(d) = &mut err
                    && d.loc.is_none()
                {
                    d.loc = d.extra.iter().rev().find_map(|(key, value)| match value {
                        laylark_diag::Value::Exact(n) if key == "place_seq" => {
                            ac.sites.get(n.text.parse::<usize>().ok()?).cloned()
                        }
                        _ => None,
                    });
                }
                err
            })?;
        // A flattened event and its donor can each have many copies with
        // the same place_seq. Join only by the complete sealed placement ID.
        for item in cell.full_items() {
            if let Some(copy) = item.donor
                && item.special.is_none()
                && let Some((id, t)) = ac.marks.donors.get(&item.place_seq)
                && let Some(g) = job.trace.calls.get(id)
                && let Some(s) = g.marks.shapes.get(&copy.source)
                && matches!(
                    s,
                    layout::Shape::Polygon(_) | layout::Shape::Path(_) | layout::Shape::Record(_)
                )
            {
                self.run.budget.reserve(256)?;
                ac.marks.shapes.insert(item.id(), s.transformed(&mut job.geom, t)?);
            }
        }
        let cell = Arc::new(cell);
        for event in cell.cut_warnings() {
            if let Some(code) = event.warning_code() {
                self.cut_warning(code, event.place_seq)?
            }
        }

        Ok(cell)
    }
}
fn bad_tech_call() -> EvalError {
    error(codes::E18_4, "incompatible technology receiver")
}
