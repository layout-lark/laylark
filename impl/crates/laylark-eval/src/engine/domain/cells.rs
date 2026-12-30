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
        let arguments: Arc<[u8]> = key.into();
        let nets_key: Option<Arc<[Keys]>> = (!nets.is_empty()).then(|| nets.into());
        let explicit_arc: Option<Arc<str>> = explicit.as_deref().map(Arc::from);
        let pre_key = if cache {
            Some(PreCellKey {
                definition: c.identity,
                source: c.source.clone(),
                check_flatten: c.flat,
                explicit_name: explicit_arc.clone(),
                dependencies: self.run.dependencies.clone(),
                arguments: arguments.clone(),
                nets: nets_key.clone(),
            })
        } else {
            None
        };
        if let Some(pk) = &pre_key
            && let Some(hit) = self.run.job.pre_cache.get(pk)
            && depth <= hit.depth
            && self
                .matches_net_views(hit.extras.as_deref().map_or(&[], |e| &e.net_views), &net_views)
            && hit
                .extras
                .as_deref()
                .is_none_or(|e| e.routes.iter().all(|r| r.matches(&self.run.dependencies)))
            && let Some(total) = self.run.budget.usage.steps.checked_add(hit.total_work)
            && total <= self.run.budget.limits.steps
        {
            let geom_work = hit.total_geometry_work;
            let hit_name = hit.name.clone();
            let hit_marks = hit.marks.clone();
            let children = hit.children.clone();
            let cell = hit.cell.clone();
            let extras = hit.extras.clone();
            let prefix = hit.prefix as usize;
            if self.run.job.geom.work(geom_work).is_ok() {
                let hit_res = (|| {
                    self.run.budget.reserve(hit_name.len() as u64)?;
                    record_trial_name(&mut self.run.job.invalid_trial, &hit_name, &site);
                    if let Some(ext) = &extras {
                        self.run.job.routes.extend(ext.routes.iter().cloned());
                        self.run.job.trace.relaxations.extend(ext.relaxations.iter().cloned());
                    }
                    self.run.budget.usage.steps = total;
                    self.run.job.hits += 1;
                    let body_warnings = self.run.warnings.len();
                    if let Some(ext) = &extras
                        && !ext.warnings.is_empty()
                    {
                        self.run
                            .job
                            .frames
                            .push(Frame::new(&c.source.definition, Some(site.clone())));
                        let replay_res: Result<()> = (|| {
                            for warning in &ext.warnings {
                                let mut warning = warning.clone();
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
                    if !self.run.job.light_trace
                        && let Some(ext) = &extras
                        && !ext.warning_owners.is_empty()
                    {
                        let offset = self
                            .run
                            .job
                            .next
                            .checked_add(1)
                            .and_then(|n| n.checked_sub(children.start))
                            .ok_or_else(|| limit("steps"))?;
                        for &(i, id) in &ext.warning_owners {
                            self.run.job.trace.warning_owners.insert(
                                body_warnings + i,
                                id.checked_add(offset).ok_or_else(|| limit("steps"))?,
                            );
                        }
                    }
                    let hit_light_sites = if self.run.job.light_trace {
                        self.run.job.trace.light_sites.get(&children.end).cloned()
                    } else {
                        None
                    };
                    self.replay_calls(children)?;
                    self.register(cell, hit_marks, hit_light_sites, site.clone(), params)
                })();
                return hit_res.map_err(|mut e| {
                    if let EvalError::Diagnostic(d) = &mut e
                        && d.context.is_none()
                    {
                        self.run
                            .job
                            .frames
                            .push(Frame::new(&c.source.definition, Some(site.clone())));
                        d.context = Some(Context::Generation(self.run.job.frames.clone()));
                        self.run.job.frames.pop();
                    }
                    e
                });
            }
        }
        // Cold miss (or budget fallback): materialize the lexical cell Env and run template + body.
        let parent_env = self.env;
        let root_mark = self.run.gc_roots_temp.len();
        for &(_, id) in &params {
            self.run.gc_roots_temp.push(id);
        }
        for &id in &net_views {
            self.run.gc_roots_temp.push(id);
        }
        let env = match self.child(f.scope, f.parent) {
            Ok(e) => e,
            Err(e) => {
                self.run.gc_roots_temp.truncate(root_mark);
                return Err(e);
            }
        };
        self.env = env;
        self.run.active_envs.push(env);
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
        let light_trace = self.run.job.light_trace;
        let recording = self.run.job.recording;
        self.run.job.active.push(Active {
            builder: None,
            tech: c.tech.clone(),
            devices: BTreeSet::new(),
            assertion_names: BTreeSet::new(),
            sites: delivery::SiteList::default(),
            light_sites: Vec::new(),
            light_sites_len: 0,
            rendering: false,
            retained_net_reference: Default::default(),
            marks: delivery::Marks {
                owner: if light_trace { None } else { Some(c.source.clone()) },
                slots,
                capture,
                frame_start: if recording { self.run.job.frames.len() } else { 0 },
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
            record_trial_name(&mut self.run.job.invalid_trial, &name, &site);
            self.run.budget.reserve(name.len() as u64)?;
            let name_arc: Arc<str> =
                if let Some(ex) = explicit_arc { ex } else { Arc::from(name.as_str()) };
            let key = CellKey {
                definition: c.identity,
                source: c.source.clone(),
                check_flatten: c.flat,
                explicit: has_explicit_name,
                name: name_arc.clone(),
                dependencies: self.run.dependencies.clone(),
                arguments,
                nets: nets_key,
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
                && self.matches_net_views(
                    hit.extras.as_deref().map_or(&[], |e| &e.net_views),
                    &net_views,
                )
                && hit
                    .extras
                    .as_deref()
                    .is_none_or(|e| e.routes.iter().all(|r| r.matches(&self.run.dependencies)))
                && let Some(total) = self.run.budget.usage.steps.checked_add(hit.work)
                && total <= self.run.budget.limits.steps
            {
                self.run.job.geom.work(hit.geometry_work)?;
                let hit_marks = hit.marks.clone();
                let children = hit.children.clone();
                let cell = hit.cell.clone();
                let extras = hit.extras.clone();
                let prefix = hit.prefix as usize;
                if let Some(ext) = &extras {
                    self.run.job.routes.extend_from_slice(&ext.routes);
                    self.run.job.trace.relaxations.extend_from_slice(&ext.relaxations);
                }
                self.run.budget.usage.steps = total;
                self.run.job.hits += 1;
                let body_warnings = self.run.warnings.len();
                if let Some(ext) = &extras {
                    for warning in &ext.warnings {
                        let mut warning = warning.clone();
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
                    if !self.run.job.light_trace && !ext.warning_owners.is_empty() {
                        let offset = self
                            .run
                            .job
                            .next
                            .checked_add(1)
                            .and_then(|n| n.checked_sub(children.start))
                            .ok_or_else(|| limit("steps"))?;
                        for &(i, id) in &ext.warning_owners {
                            self.run.job.trace.warning_owners.insert(
                                body_warnings + i,
                                id.checked_add(offset).ok_or_else(|| limit("steps"))?,
                            );
                        }
                    }
                }
                let hit_light_sites = if self.run.job.light_trace {
                    self.run.job.trace.light_sites.get(&children.end).cloned()
                } else {
                    None
                };
                self.replay_calls(children)?;
                let result = self.register(cell, hit_marks, hit_light_sites, site, params)?;
                if !self.run.job.light_trace {
                    for i in warning_start..body_warnings {
                        self.run.job.trace.warning_owners.entry(i).or_insert(self.run.job.next);
                    }
                }
                return Ok(result);
            }
            let first_child = self.run.job.next.checked_add(1).ok_or_else(|| limit("steps"))?;
            let start = self.run.budget.usage.steps;
            let geometry_start = self.run.job.geom.usage().work;
            let warnings = self.run.warnings.len();
            let first_route = self.run.job.routes.len();
            let observed = self.run.job.trace.relaxations.len();
            self.begin_cell(c, name)?;
            let Stmt::Def(def) = &self.ast.statement(c.stmt).kind else { return Err(invalid()) };
            self.observe_sites(&def.body)?;
            self.block(&def.body)?;
            let cell = self.seal_cell()?;
            let mut light_sites: Option<delivery::LightSites> = None;
            if !self.run.job.light_trace {
                let active = self.run.job.active.last_mut().ok_or_else(phase)?;
                active.marks.sites = std::mem::take(&mut active.sites);
            } else if self
                .run
                .job
                .covered_connectivity
                .as_ref()
                .is_some_and(|cov| cell_has_unmodeled_connectivity(&cell, cov))
            {
                self.materialize_active_light_sites()?;
            } else if cell.instances().next().is_some() {
                light_sites = self.extract_instance_light_sites(&cell)?;
            }
            if self.run.job.recording {
                let active = self.run.job.active.last_mut().ok_or_else(phase)?;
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
            let (retained_net_reference, marks) = {
                let job = &mut self.run.job;
                let active = job.active.last_mut().ok_or_else(phase)?;
                let retained = active.retained_net_reference.get();
                let marks = if active.marks.is_empty() {
                    job.empty_marks.clone()
                } else {
                    Arc::new(std::mem::take(&mut active.marks))
                };
                (retained, marks)
            };
            let result = self.register(cell.clone(), marks.clone(), light_sites, site, params)?;
            let job = &mut self.run.job;
            if !job.light_trace {
                for index in warning_start..self.run.warnings.len() {
                    job.trace.warning_owners.entry(index).or_insert(job.next);
                }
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
                let warning_owners: Vec<(usize, u64)> = if job.light_trace {
                    Vec::new()
                } else {
                    job.trace
                        .warning_owners
                        .range(warnings..)
                        .map(|(&i, &id)| (i - warnings, id))
                        .collect()
                };
                let work = self.run.budget.usage.steps - start;
                let total_work = self.run.budget.usage.steps - generation_start;
                let geometry_work = self.run.job.geom.usage().work - geometry_start;
                let total_geometry_work = self.run.job.geom.usage().work - template_geom_start;
                let warning_list = self.run.warnings[warnings..].to_vec();
                let routes = self.run.job.routes[first_route..].to_vec();
                let relaxations = self.run.job.trace.relaxations[observed..].to_vec();
                let children = first_child..self.run.job.next;
                let prefix = u32::try_from(self.run.job.frames.len()).unwrap_or(u32::MAX);
                let has_base_extras = !net_views.is_empty()
                    || !warning_list.is_empty()
                    || !routes.is_empty()
                    || !relaxations.is_empty()
                    || !warning_owners.is_empty();
                let pre_views =
                    if !pre_net_views.is_empty() { pre_net_views } else { net_views.clone() };
                let pre_differs = template_pure && pre_key.is_some() && pre_views != net_views;
                let pre_extras = if pre_differs {
                    Some(Arc::new(CachedExtras {
                        net_views: pre_views.clone(),
                        warnings: warning_list.clone(),
                        routes: routes.clone(),
                        relaxations: relaxations.clone(),
                        warning_owners: warning_owners.clone(),
                    }))
                } else {
                    None
                };
                let base_extras = has_base_extras.then(|| {
                    Arc::new(CachedExtras {
                        net_views: net_views.clone(),
                        warnings: warning_list,
                        routes,
                        relaxations,
                        warning_owners,
                    })
                });
                if template_pure && let Some(pk) = pre_key {
                    if !pre_views.is_empty() {
                        self.run.job.cache_net_roots.extend_from_slice(&pre_views);
                    }
                    self.run.job.pre_cache.insert(
                        pk,
                        CachedPre {
                            name: name_arc,
                            children: children.clone(),
                            marks: marks.clone(),
                            cell: cell.clone(),
                            total_work,
                            total_geometry_work,
                            depth,
                            prefix,
                            extras: if pre_differs { pre_extras } else { base_extras.clone() },
                        },
                    );
                }
                if !net_views.is_empty() {
                    self.run.job.cache_net_roots.extend_from_slice(&net_views);
                }
                self.run.job.cache.insert(
                    key,
                    Cached {
                        children,
                        marks,
                        cell,
                        work,
                        geometry_work,
                        depth,
                        prefix,
                        extras: base_extras,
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
            && !self.run.job.light_trace
            && result.is_err()
            && let Some(loc) = self.run.job.frames.last().and_then(|f| f.loc.as_ref())
            && (!ac.marks.candidates.is_empty() || ac.marks.boxes.len() > 1)
        {
            self.run.job.trace.aborted.push((loc.clone(), ac.marks));
        }
        self.run.job.frames.pop();
        self.run.active_envs.pop();
        self.env = parent_env;
        self.run.gc_roots_temp.truncate(root_mark);
        if let Ok(out_id) = result {
            self.run.gc_roots_temp.push(out_id);
            self.maybe_gc();
            self.run.gc_roots_temp.pop();
        }
        result
    }
    pub(in crate::engine) fn active_site_loc(&self, seq: usize) -> Option<Loc> {
        let ac = self.run.job.active.last()?;
        if let Some(loc) = ac.sites.get(seq) {
            return Some(loc.clone());
        }
        let target = u64::try_from(seq).ok()?;
        if target >= ac.light_sites_len {
            return None;
        }
        let pos = ac.light_sites.partition_point(|&(_, end)| end <= target);
        let &((module_id, eff), _) = ac.light_sites.get(pos)?;
        let program = self.run.programs.get(module_id)?;
        let source = program.cst.source();
        let text = std::str::from_utf8(source.bytes()).ok()?;
        Some(TextLoc::of(program.path().clone(), text, &program.lines, eff).into())
    }
    fn extract_instance_light_sites(
        &mut self,
        cell: &layout::FrozenCell,
    ) -> Result<Option<delivery::LightSites>> {
        let ac = self.run.job.active.last_mut().ok_or_else(phase)?;
        let runs = std::mem::take(&mut ac.light_sites);
        if runs.is_empty() {
            return Ok(None);
        }
        let mut kept: Vec<((u32, Span), u64)> = Vec::new();
        let mut ri = 0usize;
        for inst in cell.instances() {
            let seq = inst.id().place_seq;
            while ri < runs.len() && runs[ri].1 <= seq {
                ri += 1;
            }
            let Some(&((module_id, span), _)) = runs.get(ri) else {
                break;
            };
            let mod_u32 = u32::try_from(module_id).map_err(|_| limit("memory"))?;
            let key = (mod_u32, span);
            let end = seq.checked_add(1).ok_or_else(|| limit("steps"))?;
            if let Some(last) = kept.last_mut()
                && last.0 == key
            {
                last.1 = last.1.max(end);
            } else {
                kept.try_reserve(1).map_err(|_| limit("memory"))?;
                kept.push((key, end));
            }
        }
        if kept.is_empty() { Ok(None) } else { Ok(Some(Arc::from(kept))) }
    }
    fn materialize_active_light_sites(&mut self) -> Result<()> {
        let runs = {
            let ac = self.run.job.active.last_mut().ok_or_else(phase)?;
            std::mem::take(&mut ac.light_sites)
        };
        let mut prev_end = 0u64;
        let mut sites = delivery::SiteList::default();
        for ((module_id, eff), end) in runs {
            let count = end.saturating_sub(prev_end);
            prev_end = end;
            if let Some(program) = self.run.programs.get(module_id) {
                let source = program.cst.source();
                let text = std::str::from_utf8(source.bytes()).expect("checked UTF-8");
                let loc: Loc =
                    TextLoc::of(program.path().clone(), text, &program.lines, eff).into();
                if sites.push_repeated(loc, count)? {
                    self.run.budget.reserve(128)?;
                }
            }
        }
        self.run.job.active.last_mut().ok_or_else(phase)?.marks.sites = sites;
        Ok(())
    }
    fn begin_cell(&mut self, c: &Cell, name: String) -> Result<()> {
        let info =
            layout::CellInfo { name, cell_source: Some(c.source.clone()), check_flatten: c.flat };
        let grid = self.run.job.grid.clone().ok_or_else(phase)?;
        let limit = self.run.budget.limits.memory_bytes;
        let step_cap = self.run.budget.limits.steps.max(65_536);
        let limits = layout::Limits {
            placements: step_cap.saturating_mul(4).max(limit / 96),
            elements: step_cap.saturating_mul(16).max(limit / 64),
            points: step_cap.saturating_mul(64).max(limit / 16),
        };
        let shared = self.run.budget.shared.clone();
        let trace = &mut self.run.job.trace;
        let token = trace.next_assembly_token;
        trace.next_assembly_token = token.saturating_add(1);
        let mut transient_live = 0u64;
        let mut retained_live = 0u64;
        let builder = layout::CellBuilder::with_budget(info, grid, limits, move |charge| {
            use layout::Charge;
            match charge {
                Charge::Release(n) => {
                    let rel = n.min(transient_live);
                    transient_live -= rel;
                    shared.release(rel);
                    return true;
                }
                Charge::RetainTransient(n) => {
                    let moved = n.min(transient_live);
                    transient_live -= moved;
                    retained_live = retained_live.saturating_add(moved);
                    return true;
                }
                Charge::ReleaseTransient => {
                    let rel = std::mem::take(&mut transient_live);
                    shared.release(rel);
                    return true;
                }
                Charge::ReleaseAll => {
                    let rel = std::mem::take(&mut transient_live)
                        .saturating_add(std::mem::take(&mut retained_live));
                    shared.release(rel);
                    return true;
                }
                _ => {}
            }
            let (amount, retained) = match charge {
                Charge::Cell | Charge::Declaration => (48, true),
                Charge::Copy => (512, true),
                Charge::Retained(n) => (n, true),
                Charge::RawBytes(n) => (n, false),
                Charge::Element { points } => (points.saturating_mul(8).saturating_add(16), false),
                Charge::Seal { events } => (events.min(16_384).saturating_mul(32), false),
                Charge::Placement => (24, false),
                _ => (48, false),
            };
            if !shared.charge(amount, limit) {
                return false;
            }
            if retained {
                retained_live = retained_live.saturating_add(amount);
            } else {
                transient_live = transient_live.saturating_add(amount);
            }
            true
        })?
        .at_assembly_token(token);
        let spill_cfg = self.run.job.pages.config();
        let builder = if spill_cfg.is_enabled() {
            let pending_cap = (limit / 8).clamp(4 << 20, 256 << 20);
            builder.with_pending_spill(spill_cfg.clone(), pending_cap)
        } else {
            builder
        };
        self.run.job.active.last_mut().ok_or_else(phase)?.builder = Some(Box::new(builder));

        Ok(())
    }
    fn seal_cell(&mut self) -> Result<Arc<layout::FrozenCell>> {
        let cell = {
            let job = &mut self.run.job;
            let ac = job.active.last_mut().ok_or_else(phase)?;
            let builder = ac.builder.take().ok_or_else(phase)?;
            let pages = &job.pages;
            let blobs = &job.blobs;
            let mut load = |h| load_page(pages, blobs, h);
            let mut read = layout::ReadContext::new(&mut job.geom, &mut load);
            let mut budget_err = None;
            builder
                .freeze_with_loader(&mut read, |h, b| {
                    save_page_budgeted(pages, &mut self.run.budget, h, b, &mut budget_err)
                })
                .map_err(|err| budget_err.unwrap_or_else(|| EvalError::from(err)))
        };
        let cell = match cell {
            Ok(cell) => cell,
            Err(mut err) => {
                if let EvalError::Diagnostic(d) = &mut err
                    && d.loc.is_none()
                {
                    let seq = d.extra.iter().rev().find_map(|(key, value)| match value {
                        laylark_diag::Value::Exact(n) if key == "place_seq" => {
                            n.text.parse::<usize>().ok()
                        }
                        _ => None,
                    });
                    if let Some(seq) = seq {
                        d.loc = self.active_site_loc(seq);
                    }
                }
                return Err(err);
            }
        };
        // A flattened event and its donor can each have many copies with
        // the same place_seq. Join only by the complete sealed placement ID.
        if !self.run.job.light_trace {
            let job = &mut self.run.job;
            let ac = job.active.last_mut().ok_or_else(phase)?;
            for item in cell.full_items() {
                if let Some(copy) = item.donor
                    && item.special.is_none()
                    && let Some((id, t)) = ac.marks.donors.get(&item.place_seq)
                    && let Some(g) = job.trace.calls.get(id)
                    && let Some(s) = g.marks.shapes.get(&copy.source)
                    && matches!(
                        s,
                        layout::Shape::Polygon(_)
                            | layout::Shape::Path(_)
                            | layout::Shape::Record(_)
                    )
                {
                    self.run.budget.reserve(256)?;
                    ac.marks.shapes.insert(item.id(), s.transformed(&mut job.geom, t)?);
                }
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
fn record_trial_name(invalid: &mut Option<Loc>, name: &str, site: &Loc) {
    if invalid.is_none()
        && (name.is_empty()
            || name.len() > 32
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    {
        *invalid = Some(site.clone());
    }
}
fn cell_has_unmodeled_connectivity(
    cell: &layout::FrozenCell,
    covered: &BTreeSet<(Num, i32)>,
) -> bool {
    for name in cell.pin_names() {
        if let Some(ps) = cell.pins(name) {
            for p in ps {
                let l = p.layer();
                if !covered.contains(&(l.number().clone(), l.datatype())) {
                    return true;
                }
            }
        }
    }
    for e in cell.full_items() {
        if e.net.is_some()
            && let Some(l) = &e.layer
            && l.datatype() >= 0
            && (!e.physical.is_empty() || e.special.is_some())
            && !covered.contains(&(l.number().clone(), l.datatype()))
        {
            return true;
        }
    }
    false
}
fn bad_tech_call() -> EvalError {
    error(codes::E18_4, "incompatible technology receiver")
}
