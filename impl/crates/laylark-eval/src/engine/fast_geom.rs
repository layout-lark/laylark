//! Isolated hot-path specialization for high-frequency geometry construction
//! (`place(box(...), layer=...)` and `box(...)`) and single-key interface lookup
//! (`inst.pins[key]` / `inst.anchors[key]`).
//!
//! Every fast path is strictly pure before committing any observable step or
//! mutation; any unsupported syntax, shadowing, type error, division by zero,
//! overflow, or limit violation falls back cleanly to standard evaluation so
//! semantics, `usage.steps`, diagnostics, spans, and GDS output remain identical.

use super::*;
use laylark_geom::{Box2, Point, RecordFields};
use laylark_layout::{LayerKind, Shape};
use laylark_num::Num;
use laylark_record::graph::ReadKind;
use laylark_syntax::Reference;

#[cfg(test)]
std::thread_local! {
    static FAST_GEOM_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
pub(crate) fn set_fast_geom_enabled(enabled: bool) {
    FAST_GEOM_ENABLED.with(|cell| cell.set(enabled));
}

#[inline]
fn fast_geom_enabled() -> bool {
    #[cfg(test)]
    {
        FAST_GEOM_ENABLED.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        true
    }
}

impl Engine<'_, '_> {
    fn is_predeclared_name(&self, id: ExprId, expected: &str) -> bool {
        let Expr::Name(ref name) = self.ast.expression(id).kind else {
            return false;
        };
        name.text(self.cst) == expected
            && matches!(
                self.resolution.tree(self.tree).reference(id),
                Some(Reference::Predeclared(_))
            )
    }

    fn pure_resolve_var(&self, id: ExprId, name: &str) -> Option<Id> {
        match self.resolution.tree(self.tree).reference(id) {
            Some(Reference::Local(slot)) if self.tree == TreeId::MODULE => {
                self.run.envs[self.env].slots[slot.index()]
            }
            Some(Reference::Module(slot)) => {
                let module_env = self.run.envs[self.env].module_env;
                self.run.envs[module_env].slots[slot.index()]
            }
            Some(Reference::Captured(cap)) if self.tree == TreeId::MODULE => {
                self.lookup_captured(cap, name).ok()
            }
            _ => None,
        }
    }

    fn eval_fast_num(&mut self, id: ExprId) -> Option<Num> {
        let _depth = self.run.budget.enter().ok()?;
        let bits = self.run.budget.limits.number_bits;
        let node = self.ast.expression(id);
        match &node.kind {
            Expr::Group(inner) => {
                let inner = *inner;
                self.eval_fast_num(inner)
            }
            Expr::Number(n) => {
                let n = *n;
                let first_token = node.head.first_token;
                let cache_slot = if self.tree == TreeId::MODULE {
                    self.program.lit_slot(first_token)
                } else {
                    None
                };
                if let Some(slot) = cache_slot
                    && let Some((_, value)) = &self.run.lit_cache[self.program.module_id][slot]
                {
                    return (value.bit_size() <= bits).then(|| value.clone());
                }
                let value = n.value(self.cst, bits).ok()?;
                if value.bit_size() > bits {
                    return None;
                }
                if let Some(slot) = cache_slot {
                    let is_int = n.is_int_literal(self.cst);
                    self.run.lit_cache[self.program.module_id][slot] =
                        Some((is_int, value.clone()));
                }
                Some(value)
            }
            Expr::Name(tok) => {
                let name = tok.text(self.cst);
                if let Some(val_id) = self.pure_resolve_var(id, name) {
                    return self.data(val_id).number().cloned();
                }
                if matches!(
                    self.resolution.tree(self.tree).reference(id),
                    Some(Reference::Predeclared(_))
                ) {
                    let val = match name {
                        "um" => Some(Num::ONE),
                        "nm" => Num::ratio(1, 1000).ok(),
                        "mm" => Some(Num::from(1000)),
                        "DBU" | "GRID" if self.run.job.grid.is_some() => self.unit(name).ok(),
                        _ => None,
                    };
                    return val.filter(|v| v.bit_size() <= bits);
                }
                None
            }
            Expr::Unary(op, inner) => {
                let op = *op;
                let inner = *inner;
                match op {
                    "+" => self.eval_fast_num(inner),
                    "-" => {
                        let v = self.eval_fast_num(inner)?.neg();
                        (v.bit_size() <= bits).then_some(v)
                    }
                    _ => None,
                }
            }
            Expr::Binary(op, a, b) => {
                let op = *op;
                if !matches!(op, "+" | "-" | "*" | "/" | "//" | "%") {
                    return None;
                }
                let (a, b) = (*a, *b);
                let l = self.eval_fast_num(a)?;
                let r = self.eval_fast_num(b)?;
                let res = match op {
                    "+" => l.add(&r),
                    "-" => l.sub(&r),
                    "*" => l.mul(&r),
                    "/" => l.div(&r).ok()?,
                    "//" => l.floor_div(&r).ok()?,
                    "%" => l.rem(&r).ok()?,
                    _ => unreachable!(),
                };
                (res.bit_size() <= bits).then_some(res)
            }
            _ => None,
        }
    }

    fn eval_fast_point(&mut self, id: ExprId) -> Option<Point> {
        let _depth = self.run.budget.enter().ok()?;
        match &self.ast.expression(id).kind {
            Expr::Group(inner) => {
                let inner = *inner;
                self.eval_fast_point(inner)
            }
            Expr::Tuple(items) if items.len() == 2 => {
                let (a, b) = (items[0], items[1]);
                Some(Point::new(self.eval_fast_num(a)?, self.eval_fast_num(b)?))
            }
            Expr::Name(tok) => {
                let val_id = self.pure_resolve_var(id, tok.text(self.cst))?;
                let &[x, y] = self.data(val_id).seq_slice()? else {
                    return None;
                };
                Some(Point::new(self.data(x).number()?.clone(), self.data(y).number()?.clone()))
            }
            _ => None,
        }
    }

    fn eval_fast_box_args(&mut self, args: &[Argument]) -> Option<Box2> {
        let [Argument::Positional(p0), Argument::Positional(p1)] = args else {
            return None;
        };
        let p0 = self.eval_fast_point(*p0)?;
        let p1 = self.eval_fast_point(*p1)?;
        Box2::new(&mut self.run.job.geom, p0, p1).ok()
    }

    pub(super) fn try_fast_call(
        &mut self,
        function: ExprId,
        args: &[Argument],
        span: Span,
        discard: bool,
    ) -> Result<Option<Id>> {
        if !fast_geom_enabled()
            || self.tree != TreeId::MODULE
            || self.in_data_root
            || !self.run.job.enabled
        {
            return Ok(None);
        }
        // Fast path 1: standalone unshadowed `box(p0, p1)` without intermediate Num/Pair arena churn.
        if args.len() == 2 && self.is_predeclared_name(function, "box") {
            let Ok(d_fn) = self.run.budget.enter() else {
                return Ok(None);
            };
            drop(d_fn);
            let Some(b) = self.eval_fast_box_args(args) else {
                return Ok(None);
            };
            self.run.budget.step()?;
            return self.shape_value(Shape::Box(b)).map(Some);
        }
        // Fast path 2: unshadowed `place(box(p0, p1), layer=L)` directly into active CellBuilder.
        if !self.run.job.enabled
            || self.run.job.grid.is_none()
            || self.run.job.defaults != 0
            || self.run.job.read_only_before.is_some()
            || self.run.job.naming.is_some()
            || self.run.job.active.is_empty()
            || self.run.job.query.is_some()
        {
            return Ok(None);
        }
        let [Argument::Positional(box_expr), Argument::Named(kw_name, layer_expr)] = args else {
            return Ok(None);
        };
        if kw_name.text(self.cst) != "layer" || !self.is_predeclared_name(function, "place") {
            return Ok(None);
        }
        let box_node = self.ast.expression(*box_expr);
        let Expr::Call { function: box_fn, args: box_args } = &box_node.kind else {
            return Ok(None);
        };
        if box_args.len() != 2 || !self.is_predeclared_name(*box_fn, "box") {
            return Ok(None);
        }
        let box_span = box_node.head.span;
        // Exact depth parity for `place` callee + `box(...)` call + `box` callee + point args.
        let Ok(d_place_fn) = self.run.budget.enter() else {
            return Ok(None);
        };
        drop(d_place_fn);
        let b = {
            let Ok(_d_box) = self.run.budget.enter() else {
                return Ok(None);
            };
            let Ok(d_box_fn) = self.run.budget.enter() else {
                return Ok(None);
            };
            drop(d_box_fn);
            let Some(b) = self.eval_fast_box_args(box_args) else {
                return Ok(None);
            };
            b
        };
        // Commit `box(...)` step before evaluating `layer=` (exact left-to-right semantics).
        self.run.budget.step().map_err(|e| e.at(|| self.location(box_span)))?;
        // Fast layer resolution for local/module/captured ordinary layer variables.
        let layer_node = self.ast.expression(*layer_expr);
        if let Expr::Name(ref tok) = layer_node.kind
            && let Some(layer_id) = self.pure_resolve_var(*layer_expr, tok.text(self.cst))
            && let Data::Domain(dom) = self.data(layer_id)
            && let Domain::Layer(layer) = dom.as_ref()
            && layer.kind() == LayerKind::Ordinary
        {
            let _d_layer = self
                .run
                .budget
                .enter()
                .map_err(|e| e.at(|| self.location(layer_node.head.span)))?;
            drop(_d_layer);
            let layer = layer.clone();
            self.run.budget.step()?;
            self.record_place_site(span)?;
            let (cell, ctx) = self.active_builder()?;
            cell.place_with_fields(ctx, layer, Shape::Box(b), None, RecordFields::default())?;
            return self.alloc(Data::None).map(Some);
        }
        // General `layer=` expression (e.g. `T.m1`, `tech().m1`, `T.m1.neg`, etc.).
        let layer_id = self.expr(*layer_expr)?;
        self.run.budget.step()?;
        if let Data::Domain(dom) = self.data(layer_id)
            && let Domain::Layer(layer) = dom.as_ref()
            && layer.kind() == LayerKind::Ordinary
        {
            let layer = layer.clone();
            self.record_place_site(span)?;
            let (cell, ctx) = self.active_builder()?;
            cell.place_with_fields(ctx, layer, Shape::Box(b), None, RecordFields::default())?;
            return self.alloc(Data::None).map(Some);
        }
        self.with_roots(|vm| {
            vm.root_temp(layer_id);
            let shape_id = vm.shape_value(Shape::Box(b))?;
            vm.root_temp(shape_id);
            let kw = [(Cow::Borrowed("layer"), layer_id)];
            vm.place(shape_id, &kw, span, discard).map(Some)
        })
    }

    /// Single-key `owner.pins[key]` / `owner.anchors[key]` lookup without allocating
    /// the full frozen interface dictionary on `Structure` / non-array `Placement`.
    pub(super) fn try_fast_interface_subscript(
        &mut self,
        base: ExprId,
        key: ExprId,
    ) -> Result<Option<Id>> {
        if !fast_geom_enabled() || matches!(self.ast.expression(key).kind, Expr::Slice(..)) {
            return Ok(None);
        }
        let base_node = self.ast.expression(base);
        let Expr::Attribute(owner_expr, ref attr_tok) = base_node.kind else {
            return Ok(None);
        };
        let attr = attr_tok.text(self.cst);
        if !matches!(attr, "pins" | "anchors") {
            return Ok(None);
        }
        let pins = attr == "pins";
        let base_span = base_node.head.span;
        self.with_roots(|vm| {
            let base_depth = vm.run.budget.enter().map_err(|e| e.at(|| vm.location(base_span)))?;
            let outer_span = std::mem::replace(&mut vm.current, base_span);
            let owner_res = vm.expr(owner_expr);
            let owner_id = match owner_res {
                Ok(id) => id,
                Err(e) => {
                    vm.current = outer_span;
                    return Err(e.at(|| vm.location(base_span)));
                }
            };
            vm.root_temp(owner_id);
            let domain = match vm.data(owner_id) {
                Data::Domain(d)
                    if matches!(d.as_ref(), Domain::Placement(_) | Domain::Structure(..)) =>
                {
                    Some(d.clone())
                }
                _ => None,
            };
            let Some(d) = domain else {
                let base_val = vm.get_attr(owner_id, attr);
                vm.current = outer_span;
                drop(base_depth);
                let base_val = base_val.map_err(|e| e.at(|| vm.location(base_span)))?;
                vm.root_temp(base_val);
                let key_id = vm.expr(key)?;
                vm.root_temp(key_id);
                return vm.read(base_val, key_id).map(Some);
            };
            let read_kind = if pins { ReadKind::Pins } else { ReadKind::Anchors };
            if let Err(e) = vm.track_read(&d, read_kind) {
                vm.current = outer_span;
                return Err(e.at(|| vm.location(base_span)));
            }
            if let Domain::Placement(p) = d.as_ref()
                && p.reference().array.is_some()
            {
                vm.current = outer_span;
                return Err(
                    error(codes::E13_5, "select an array element").at(|| vm.location(base_span))
                );
            }
            vm.current = outer_span;
            drop(base_depth);
            let key_id = vm.expr(key)?;
            vm.root_temp(key_id);
            vm.hashable(key_id)?;
            let target = match d.as_ref() {
                Domain::Placement(p) => p.target(),
                Domain::Structure(s, _) => s.as_ref(),
                _ => unreachable!(),
            };
            let needle = match &vm.run.objects[key_id].data {
                Data::Str(s) => Some(s.as_str()),
                _ => None,
            };
            let mut matched = false;
            if pins {
                for name in target.pin_names() {
                    vm.run.budget.step()?;
                    if needle == Some(name) {
                        matched = true;
                        break;
                    }
                }
            } else {
                for (name, _) in target.anchors() {
                    vm.run.budget.step()?;
                    if needle == Some(name.as_str()) {
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                return Err(bounds());
            }
            let key_name = needle.expect("matched string").to_owned();
            vm.with_pin_fence(|vm| {
                let data = vm.materialize_interface_entry(&d, &key_name, pins)?;
                let out = match data {
                    Data::Domain(dom) => vm.domain_arc(dom)?,
                    other => vm.alloc(other)?,
                };
                vm.run.objects[out].frozen = true;
                Ok(Some(out))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::set_fast_geom_enabled;
    use crate::{Config, EvalError, GenerateOptions, Limits, deliver};
    use laylark_host::{MemHost, RootKind, VPath};

    fn run_mode(
        src: &str,
        fast: bool,
        limits: Limits,
    ) -> std::result::Result<(Vec<u8>, u64, Vec<String>), String> {
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let mut cfg = Config::new(entry);
        cfg.limits = limits;
        let opts = GenerateOptions::default();
        set_fast_geom_enabled(fast);
        let res = deliver(&host, &cfg, &opts);
        set_fast_geom_enabled(true);
        let d = res.unwrap();
        match d.outcome {
            Ok(g) => {
                let warns = g.evaluation.warnings.iter().map(|w| w.message.clone()).collect();
                Ok((g.gds, g.evaluation.usage.steps, warns))
            }
            Err(EvalError::Diagnostic(diag)) => {
                Err(format!("{}:{:?}", diag.code.as_str(), diag.loc))
            }
            Err(other) => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn fast_geom_matches_slow_path_across_success_and_edge_cases() {
        let ok_src = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)
    m2 = layer(2, 0)

M1_LOCAL = T.m1

@cell(name="SUB", tech=T)
def sub():
    for i in range(6):
        # Local ordinary layer + arithmetic + unary + units + DBU/GRID
        place(box((i * 2, 0), (i * 2 + 1, 2 + (i % 2))), layer=M1_LOCAL)
        # Class attribute ordinary layer
        place(box((i * 2, 4), (i * 2 + 1, 5)), layer=T.m2)
        # tech().m1 ordinary layer
        place(box((i * 2, 6), (i * 2 + 1, 7)), layer=tech().m1)
    # Negative layer cut via place(box(...), layer=T.m1.neg)
    place(box((0, 0), (1, 1)), layer=T.m1.neg)
    # Degenerate zero-width box + standalone box() fast path + tuple variable points
    place(box((1, 1), (1, 2)), layer=T.m1)
    p0 = (10, 10)
    p1 = (12, 13)
    b = box(p0, p1)
    place(b, layer=T.m2, x=1, y=2, orient="R90", net="n1")
    # Multiple pins & anchors to verify exact step counts on single-key lookup
    place(pin("A", layer=T.m1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))
    place(pin("B", layer=T.m2, shape=box((2, 0), (3, 1)), label_pos=(2, 0)))
    place(pin("C", layer=T.m1, shape=box((4, 0), (5, 1)), label_pos=(4, 0)))
    anchor("p0", (0, 0))
    anchor("p1", (2, 0))
    anchor("box_a", box((0, 0), (4, 4)))

def shadowed_helper():
    def box(a, b):
        return (a, b)
    def place(x, layer=None):
        return (x, layer)
    return place(box((1, 2), (3, 4)), layer=M1_LOCAL)

@cell(name="TOP", tech=T)
def top():
    _ = shadowed_helper()
    c = sub()
    inst = place(c, x=20, y=30)
    # Single-key .pins[k] and .anchors[k] on both Structure and Placement
    pa = c.pins["A"]
    pc = inst.pins["C"]
    ap1 = inst.anchors["p1"]
    abox = c.anchors["box_a"]
    place(box(ap1, (ap1[0] + 1, ap1[1] + 1)), layer=T.m1)
    place(pa[0].shape, layer=T.m2)
    place(pc[0].shape, layer=T.m2)
    place(abox, layer=T.m1)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
        let off = run_mode(ok_src, false, Limits::default()).unwrap();
        let on = run_mode(ok_src, true, Limits::default()).unwrap();
        assert_eq!(on.0, off.0, "GDS bytes must be identical between fast_geom ON and OFF");
        assert_eq!(on.1, off.1, "usage.steps must be identical between fast_geom ON and OFF");
        assert_eq!(on.2, off.2, "warnings must be identical between fast_geom ON and OFF");
    }

    #[test]
    fn fast_geom_matches_slow_path_on_errors_and_limits() {
        let base = "from __future__ import laylark_0_2\nclass T(BaseTech):\n    dbu = nm\n    grid = nm\n    m1 = layer(1, 0)\n@cell(name='S', tech=T)\ndef s():\n    place(pin('A', layer=T.m1, shape=box((0, 0), (1, 1))))\n    anchor('o', (0, 0))\n";
        let cases = [
            // Invalid coordinate type inside box() (must keep inner box span)
            ("place(box(('bad', 1), (2, 2)), layer=T.m1)", Limits::default()),
            // Invalid layer type after fast box succeeds
            ("place(box((1, 1), (2, 2)), layer=123)", Limits::default()),
            // Division by zero inside fast_num
            ("place(box((1 / 0, 0), (2, 2)), layer=T.m1)", Limits::default()),
            // Missing pin key -> E2-7
            ("c = s()\n    _ = c.pins['MISSING']", Limits::default()),
            // Non-str hashable key -> E2-7
            ("c = s()\n    _ = c.pins[0]", Limits::default()),
            // Unhashable key -> E2-5
            ("c = s()\n    _ = c.anchors[[1]]", Limits::default()),
            // Array placement .pins -> E13-5
            (
                "arr = place(s(), cols=2, rows=1, col_step=(4, 0), row_step=(0, 4))\n    _ = arr.pins['A']",
                Limits::default(),
            ),
            // Number size limit inside fast_num
            (
                "x = 1 << 60\n    place(box((x * x, 0), (x * x + 1, 1)), layer=T.m1)",
                Limits { number_bits: 64, ..Limits::default() },
            ),
            // Unit constant exceeding number_bits inside fast_num (`nm = 1/1000` needs 10 bits)
            (
                "place(box((nm / nm, 0), (2, 2)), layer=T.m1)",
                Limits { number_bits: 8, ..Limits::default() },
            ),
            (
                "place(box((mm - mm, 0), (2, 2)), layer=T.m1)",
                Limits { number_bits: 8, ..Limits::default() },
            ),
            // Step limit inside `try_fast_call` preserves exact error & span
            ("place(box((0, 0), (2, 2)), layer=T.m1)", Limits { steps: 50, ..Limits::default() }),
            // Depth limit inside nested fast_num
            (
                "place(box(((((((((((((((((((((1)))))))))))))))))))), 0), (2, 2)), layer=T.m1)",
                Limits { depth: 16, ..Limits::default() },
            ),
        ];
        for (body, limits) in cases {
            let src = format!(
                "{base}@cell(name='TOP', tech=T)\ndef top():\n    {body}\n@entry(tech=T, dbu=nm, grid=nm)\ndef main():\n    place(top())\n"
            );
            let off = run_mode(&src, false, limits).unwrap_err();
            let on = run_mode(&src, true, limits).unwrap_err();
            assert_eq!(on, off, "error & span mismatch for body: {body}");
        }
    }

    #[test]
    fn fast_geom_evaluate_mode_matches_slow_path_on_box() {
        let src = "from __future__ import laylark_0_2\nb = box((0, 0), (1, 1))\n";
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let cfg = Config::new(entry);

        set_fast_geom_enabled(false);
        let off = crate::evaluate(&host, &cfg).unwrap_err();
        set_fast_geom_enabled(true);
        let on = crate::evaluate(&host, &cfg).unwrap_err();
        assert_eq!(format!("{on:?}"), format!("{off:?}"));
        assert!(matches!(on, EvalError::NotImplemented("domain builtin")));
    }
}
