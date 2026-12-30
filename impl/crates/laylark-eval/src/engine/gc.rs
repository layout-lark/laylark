//! Non-moving safepoint Mark-and-Sweep GC for the evaluation object and env arenas.
//!
//! Collects unreachable `Object`s into `Run::free_head` (`Data::Free { next }`) and
//! unreachable `Env` frames into `Run::env_free`, releasing their exact charged bytes
//! back to `Run::budget`. Uses flat `Vec<u8>` mark arrays (no `HashSet`) and iterative
//! worklists so collection is deterministic and O(live + arena_len).

use super::{Env, Role, Ty, domain::Domain};
use crate::{
    loader::Run,
    value::{Data, Id, Object},
};

/// Fixed allocation-delta safepoint threshold (4 MiB), independent of `limits.memory_bytes`
/// so large `--max-memory` builds never accumulate unbounded temporary arena garbage.
pub(crate) const DEFAULT_GC_THRESHOLD_BYTES: u64 = 4 << 20;

/// Canonical payload RAM charge for a `Data` value (excluding the 48 B `Object` slot).
pub(crate) fn data_payload_bytes(data: &Data) -> u64 {
    match data {
        Data::Num(x) | Data::Int(x) => 2 * x.bit_size().div_ceil(8),
        Data::Range(r) => {
            let bits = r.start.bit_size().max(r.stop.bit_size()).max(r.step.bit_size());
            bits.div_ceil(8) * 4
        }
        Data::Str(s) => s.len() as u64,
        Data::Method(_, s) | Data::Builtin(s) | Data::Type(s) => s.len() as u64,
        Data::Bytes(b) => b.len() as u64,
        Data::Bound(b) => b.member.len() as u64,
        Data::Tuple(v) | Data::List(v) | Data::Set(v) => (v.len() as u64).saturating_mul(8),
        Data::Dict(v) => (v.len() as u64).saturating_mul(16),
        Data::Domain(d) => match d.as_ref() {
            Domain::Shape(laylark_layout::Shape::Box(_)) => 64,
            _ => 320,
        },
        _ => 0,
    }
}

pub(crate) fn env_bytes(env: &Env) -> u64 {
    80u64
        .saturating_add((env.slots.len() as u64).saturating_mul(16))
        .saturating_add((env.types.len() as u64).saturating_mul(32))
}

struct Marker {
    obj_mark: Vec<u8>,
    env_mark: Vec<u8>,
    obj_work: Vec<Id>,
    env_work: Vec<usize>,
}

impl Marker {
    fn new(obj_len: usize, env_len: usize) -> Self {
        Self {
            obj_mark: vec![0; obj_len],
            env_mark: vec![0; env_len],
            obj_work: Vec::new(),
            env_work: Vec::new(),
        }
    }

    #[inline]
    fn mark_obj(&mut self, id: Id) {
        if let Some(slot) = self.obj_mark.get_mut(id)
            && *slot == 0
        {
            *slot = 1;
            self.obj_work.push(id);
        }
    }

    #[inline]
    fn mark_env(&mut self, env: usize) {
        if let Some(slot) = self.env_mark.get_mut(env)
            && *slot == 0
        {
            *slot = 1;
            self.env_work.push(env);
        }
    }

    fn mark_ty(&mut self, ty: &Ty) {
        let mut stack = vec![ty];
        while let Some(cur) = stack.pop() {
            match cur {
                Ty::Simple(_) => {}
                Ty::Class(id) => self.mark_obj(*id),
                Ty::Generic(_, args) | Ty::Union(args) => {
                    for arg in args.iter() {
                        stack.push(arg);
                    }
                }
                Ty::Variadic(inner) => stack.push(inner),
            }
        }
    }

    fn mark_closure(&mut self, c: &super::Closure) {
        self.mark_env(c.parent);
        for p in &c.params {
            if let Some(d) = p.default {
                self.mark_obj(d);
            }
            if let Some(ty) = &p.ty {
                self.mark_ty(ty);
            }
        }
        if let Some(ret) = &c.returns {
            self.mark_ty(ret);
        }
        match &c.role {
            Role::Plain => {}
            Role::Cell(cell) => {
                for &t in cell.tech.iter() {
                    self.mark_obj(t);
                }
                if let Some(owner) = cell.owner {
                    self.mark_obj(owner);
                }
            }
            Role::Entry(entry) => {
                self.mark_obj(entry.tech);
            }
        }
    }
}

/// Run a full non-moving mark-and-sweep cycle over `run.objects` and `run.envs`.
pub(crate) fn collect(run: &mut Run<'_>, current_env: usize) {
    let obj_len = run.objects.len();
    let env_len = run.envs.len();
    let mut m = Marker::new(obj_len, env_len);

    // 1. Active lexical environments on the Rust call stack and currently loading module.
    m.mark_env(current_env);
    for &env in &run.active_envs {
        m.mark_env(env);
    }
    if let Some(env) = run.loading {
        m.mark_env(env);
    }

    // 2. Loaded modules (env, globals, exports).
    for module in &run.modules {
        m.mark_env(module.env);
        for &id in module.globals.values() {
            m.mark_obj(id);
        }
        for &id in module.exports.values() {
            m.mark_obj(id);
        }
    }

    // 3. Intern pool & per-module predeclared caches.
    if let Some(id) = run.intern.none {
        m.mark_obj(id);
    }
    for id in run.intern.bools.into_iter().flatten() {
        m.mark_obj(id);
    }
    for id in run.intern.units.into_iter().flatten() {
        m.mark_obj(id);
    }
    for id in run.intern.small_ints.into_iter().flatten() {
        m.mark_obj(id);
    }
    for &id in run.intern.builtins.values() {
        m.mark_obj(id);
    }
    for &id in run.intern.types.values() {
        m.mark_obj(id);
    }
    for table in &run.predeclared_cache {
        for &slot in table {
            if let Some(id) = slot {
                m.mark_obj(id);
            }
        }
    }

    // 4. Classes, BaseTech, and temporary stack roots.
    for &id in &run.classes {
        m.mark_obj(id);
    }
    if let Some(id) = run.base_tech {
        m.mark_obj(id);
    }
    for &id in &run.gc_roots_temp {
        m.mark_obj(id);
    }

    // 5. Pin fence for callbacks / re-entrant operations and actively iterated containers.
    let min_fence = run.pin_fence_born.iter().copied().min();
    for (id, obj) in run.objects.iter().enumerate() {
        if matches!(obj.data, Data::Free { .. }) {
            continue;
        }
        if obj.iterators > 0 || min_fence.is_some_and(|fence| run.born[id] >= fence) {
            m.mark_obj(id);
        }
    }

    // 6. Job roots (bound tech, active cell frames, entries, cells, naming params, caches, trace args).
    let job = &run.job;
    if let Some(id) = job.bound {
        m.mark_obj(id);
    }
    for ac in &job.active {
        for &id in ac.tech.iter() {
            m.mark_obj(id);
        }
    }
    for &(env, id) in &job.entries {
        m.mark_env(env);
        m.mark_obj(id);
    }
    for cell in &job.cells {
        for &id in cell.tech.iter() {
            m.mark_obj(id);
        }
        if let Some(owner) = cell.owner {
            m.mark_obj(owner);
        }
    }
    if let Some((_, params)) = &job.naming {
        for &(_, id) in params {
            m.mark_obj(id);
        }
    }
    for &id in &job.cache_net_roots {
        m.mark_obj(id);
    }
    for &id in &job.trace.arg_roots {
        m.mark_obj(id);
    }
    if let Some(q) = &job.query {
        q.mark_roots(&mut |id| m.mark_obj(id));
    }

    // 7. Iterative fixed-point mark traversal over objects, envs, and weak-keyed gates.
    while !m.obj_work.is_empty() || !m.env_work.is_empty() {
        while let Some(env_id) = m.env_work.pop() {
            let env = &run.envs[env_id];
            if !env.live {
                continue;
            }
            m.mark_env(env.module_env);
            if let Some(parent) = env.parent {
                m.mark_env(parent);
            }
            if let Some(class_id) = env.class {
                m.mark_obj(class_id);
            }
            for &slot in &env.slots {
                if let Some(id) = slot {
                    m.mark_obj(id);
                }
            }
            for ty in env.types.iter().flatten() {
                m.mark_ty(ty);
            }
        }

        while let Some(id) = m.obj_work.pop() {
            let obj = &run.objects[id];
            if let Some(tag) = &obj.tag {
                m.mark_ty(tag);
            }
            match &obj.data {
                Data::None
                | Data::Bool(_)
                | Data::Int(_)
                | Data::Num(_)
                | Data::Str(_)
                | Data::Bytes(_)
                | Data::Range(_)
                | Data::Type(_)
                | Data::Builtin(_)
                | Data::Abstract
                | Data::EmptyLayerMap
                | Data::Free { .. } => {}
                Data::Pair([a, b]) => {
                    m.mark_obj(*a);
                    m.mark_obj(*b);
                }
                Data::Tuple(xs) | Data::List(xs) | Data::Set(xs) => {
                    for &x in xs {
                        m.mark_obj(x);
                    }
                }
                Data::Dict(entries) => {
                    for &(k, v) in entries {
                        m.mark_obj(k);
                        m.mark_obj(v);
                    }
                }
                Data::Function(f) => {
                    for &d in &f.defaults {
                        m.mark_obj(d);
                    }
                    m.mark_closure(&f.closure);
                }
                Data::Elems(target, _) | Data::Method(target, _) => {
                    m.mark_obj(*target);
                }
                Data::Constructor(ty) => {
                    m.mark_ty(ty);
                }
                Data::Class(c) => {
                    m.mark_env(c.module);
                    for &base in &c.mro {
                        m.mark_obj(base);
                    }
                    for member in c.own.values() {
                        m.mark_obj(member.raw);
                        if let Some(ty) = &member.ty {
                            m.mark_ty(ty);
                        }
                    }
                    for &eff in c.effective.values() {
                        m.mark_obj(eff);
                    }
                }
                Data::Bound(b) => {
                    m.mark_obj(b.receiver);
                    m.mark_obj(b.raw);
                    if let Some(gates) = run.job.gates.get(&id) {
                        for closure in gates {
                            m.mark_closure(closure);
                        }
                    }
                }
                Data::Domain(d) => match d.as_ref() {
                    Domain::Tech(impl_id, decls) => {
                        m.mark_obj(*impl_id);
                        for &c in decls.iter() {
                            m.mark_obj(c);
                        }
                    }
                    Domain::Access(owner, _, _) => {
                        m.mark_obj(*owner);
                    }
                    _ => {}
                },
            }
        }
    }

    // 8. Weak-key cleanup for `Job::gates`.
    run.job.gates.retain(|&id, _| m.obj_mark.get(id).copied().unwrap_or(0) != 0);

    // 9. Sweep unreachable objects into `free_head` and unreachable envs into `env_free`.
    // Release strictly the exact `run.charged[id]` ledger balance and measure live bytes
    // so the next safepoint grows geometrically (amortized O(1) across large live heaps).
    let mut freed_bytes = 0u64;
    let mut live_gc_bytes = 0u64;
    #[cfg(test)]
    let mut swept = 0u64;
    for id in 0..obj_len {
        if matches!(run.objects[id].data, Data::Free { .. }) {
            continue;
        }
        if m.obj_mark[id] == 0 {
            let rel = std::mem::take(&mut run.charged[id]);
            freed_bytes = freed_bytes.saturating_add(rel);
            run.objects[id] = Object {
                data: Data::Free { next: run.free_head },
                tag: None,
                iterators: 0,
                frozen: false,
            };
            run.born[id] = 0;
            run.free_head = Some(id);
            #[cfg(test)]
            {
                swept += 1;
            }
        } else {
            live_gc_bytes = live_gc_bytes.saturating_add(run.charged[id]);
        }
    }
    for env_id in 0..env_len {
        if !run.envs[env_id].live {
            continue;
        }
        let bytes = env_bytes(&run.envs[env_id]);
        if m.env_mark[env_id] == 0 {
            freed_bytes = freed_bytes.saturating_add(bytes);
            let env = &mut run.envs[env_id];
            env.live = false;
            env.parent = None;
            env.class = None;
            env.slots = Vec::new();
            env.types = Vec::new();
            run.env_free.push(env_id);
        } else {
            live_gc_bytes = live_gc_bytes.saturating_add(bytes);
        }
    }

    run.budget.release(freed_bytes);
    run.gc_alloc_bytes = 0;
    run.gc_threshold_bytes = crate::loader::next_gc_threshold(live_gc_bytes);
    #[cfg(test)]
    {
        run.gc_runs += 1;
        run.gc_swept_objects += swept;
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, GenerateOptions, deliver};
    use laylark_host::{MemHost, RootKind, VPath};

    fn run_with_gc(src: &str, threshold: u64, cache: bool) -> (Vec<u8>, u64, u64) {
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let cfg = Config::new(entry);
        let opts = GenerateOptions { cache, ..GenerateOptions::default() };
        crate::loader::set_test_gc_threshold(Some(threshold));
        crate::loader::reset_test_gc_stats();
        let res = deliver(&host, &cfg, &opts);
        crate::loader::set_test_gc_threshold(None);
        let (runs, swept) = crate::loader::test_gc_stats();
        let d = res.unwrap();
        let g = d.outcome.unwrap();
        (g.gds, runs, swept)
    }

    #[test]
    fn forced_gc_at_every_safepoint_matches_no_gc_byte_for_byte() {
        let src = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)
    m2 = layer(2, 0)
    def render_pin(self, p):
        # Custom render_pin with temporary loop garbage + pin shape/label_pos reads
        tmp = []
        for k in range(4):
            tmp.append((k, k + 1))
        if p.shape is not None:
            place(p.shape, layer=p.layer)
        if p.label_pos is not None:
            place(text(p.label_pos, p.name), layer=p.layer)

def make_offset(base):
    # Closure capturing outer lexical Env across GC safepoints
    def shift(i):
        acc = base
        for j in range(3):
            acc = acc + j
        return acc + i * 4
    return shift

@cell(name="LEAF_{w}", tech=T)
def leaf(w: int):
    # Cyclic containers that only GC (not refcounting) can reclaim
    cyc_a = []
    cyc_b = {"self": cyc_a}
    cyc_a.append(cyc_b)
    for i in range(6):
        b = box((i * 2, 0), (i * 2 + 1, w))
        place(b, layer=T.m1)
    p = pin("OUT", layer=T.m1, shape=box((0, 0), (1, w)), label_pos=(0, 0))
    place(p)
    anchor("org", (0, 0))
    anchor("top", box((0, 0), (2, w)))
    # Assertion argument read_only_before must reject mutating older containers, not fresh ones
    assert_width(T.m1, 1, name="w_chk")

@cell(name="TOP", tech=T)
def top():
    fn_shift = make_offset(2)
    # Build placements in loops + trigger @cell cache hits + lazy .pins/.anchors resolution
    placed = []
    for idx in range(5):
        c = leaf(2 + (idx % 2))
        inst = place(c, x=fn_shift(idx), y=idx * 10)
        placed.append(inst)
    for inst in placed:
        # Lazy .pins and .anchors resolution across GC safepoints
        ps = inst.pins["OUT"]
        org = inst.anchors["org"]
        top_box = inst.anchors["top"]
        place(box(org, (org[0] + 1, org[1] + 1)), layer=T.m2)
        place(ps[0].shape, layer=T.m2)
        place(top_box, layer=T.m2)
    # List comprehension + nested cell calls in expressions
    extra = [leaf(2) for _ in range(3)]
    for i, c in enumerate(extra):
        place(c, x=0, y=100 + i * 10)
    # Keyed sorting with user closure callback
    nums = sorted([5, 1, 4, 2, 3], key=lambda x: 10 - x)
    for i, v in enumerate(nums):
        place(box((v * 2, 200 + i * 2), (v * 2 + 1, 200 + i * 2 + 1)), layer=T.m1)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;

        for cache in [false, true] {
            let (no_gc_gds, no_gc_runs, _) = run_with_gc(src, u64::MAX, cache);
            assert_eq!(no_gc_runs, 0);
            let (force_gc_gds, force_gc_runs, force_gc_swept) = run_with_gc(src, 0, cache);
            assert!(
                force_gc_runs > 10,
                "expected many GC safepoint runs (cache={cache}), got {force_gc_runs}"
            );
            assert!(
                force_gc_swept > 50,
                "expected GC to sweep dead objects (cache={cache}), got {force_gc_swept}"
            );
            assert_eq!(
                force_gc_gds, no_gc_gds,
                "force-GC GDS must match no-GC GDS byte-for-byte (cache={cache})"
            );
        }
    }

    #[test]
    fn read_only_before_survives_gc_slot_reuse() {
        let src = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)

@cell(name="TOP", tech=T)
def top():
    # Generate garbage + sweep so free_head has low-index recycled slots
    for i in range(20):
        _tmp = [i, i + 1, i + 2]
    # Allocate container AFTER GC (may reuse low slot index!)
    keep = [1]
    def mutate_keep():
        keep.append(2)
        return 1
    assert_width(T.m1, mutate_keep(), name="w")

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let cfg = Config::new(entry);
        crate::loader::set_test_gc_threshold(Some(0));
        let res = deliver(&host, &cfg, &GenerateOptions::default()).unwrap();
        crate::loader::set_test_gc_threshold(None);
        let err = res.outcome.unwrap_err();
        assert!(
            matches!(err, crate::EvalError::Diagnostic(ref d) if d.code == laylark_diag::Code::Error(laylark_diag::codes::E16_1)),
            "expected E16-1 mutating pre-existing container even after slot reuse, got {err:?}"
        );
    }

    #[test]
    fn forced_gc_roots_assign_decorator_finish_classes_and_query_bindings() {
        use crate::{TraceRequest, record, replay_interval};
        use laylark_record::{Hash, prov::RerunIdentity, sidecar::Sidecar};

        let src = r#"
from __future__ import laylark_0_2

def churn(n):
    acc = 0
    for k in range(n):
        _g = [k + 300, k + 301, (k + 302, k + 303)]
        acc = acc + 1
    return acc

def get_grid():
    _ = churn(4)
    return nm

class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)

class InitA:
    def InitA(self):
        _ = churn(4)

class InitB:
    def InitB(self):
        _ = churn(4)

def make_dst():
    return [0, 0, 0, 0, 0]

def idx_with_gc(i):
    _ = churn(3)
    return i

@cell(name="TOP", tech=T)
def top():
    # 1. Fresh subscript base + non-interned RHS + GC in key expression
    make_dst()[idx_with_gc(0)] = 301
    # 2. Unpacking range with GC inside first subscript target before assigning second item
    dst = [0, 0]
    dst[idx_with_gc(0)], x = range(300, 302)
    place(box((dst[0], 0), (dst[0] + 1, x - 299)), layer=T.m1)
    # 3. `for` over `Data::Range` assigning into subscript target that triggers GC
    arr = [0, 0, 0, 0, 0]
    pos = 0
    for arr[idx_with_gc(pos)] in range(300, 305):
        pos = pos + 1
    place(box((arr[4], 10), (arr[4] + 1, 11)), layer=T.m1)
    # 4. Rebound loop variable retained in `Query.bindings` across forced GC during replay
    for loop_v in range(300, 303):
        base_x = loop_v
        loop_v = loop_v + 1000
        _ = churn(4)
        place(box((base_x, 20), (base_x + 1, 21)), layer=T.m1)

@entry(tech=T, dbu=nm * 1, grid=get_grid())
def main():
    place(top())
"#;

        let (no_gc_gds, _, _) = run_with_gc(src, u64::MAX, false);
        let (force_gc_gds, force_runs, force_swept) = run_with_gc(src, 0, false);
        assert!(force_runs > 20, "expected heavy forced GC runs, got {force_runs}");
        assert!(force_swept > 100, "expected swept objects, got {force_swept}");
        assert_eq!(force_gc_gds, no_gc_gds);

        // Complete-tier provenance replay (`Query.bindings`) under forced GC vs no GC.
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let cfg = Config::new(entry);
        let opts = GenerateOptions::default();

        crate::loader::set_test_gc_threshold(Some(u64::MAX));
        let recording = record(&host, &cfg, &opts).unwrap();
        let bytes = recording.sidecar.as_slice();
        let limit = bytes.len() as u64;
        let sidecar = Sidecar::open(&bytes, limit).unwrap();
        let index = sidecar.content_index(limit).unwrap().unwrap();
        let stored = sidecar.load_graph(limit).unwrap();
        let node = stored.graph().roots()[0];
        let expected = RerunIdentity {
            segment: stored.graph().node(node).unwrap().segment.unwrap(),
            default_provenance: Hash::of(
                &sidecar.block_bytes(index.provenance[&node] as usize, limit).unwrap(),
            ),
        };
        let no_gc_prov = replay_interval(
            &host,
            &cfg,
            &opts,
            &recording,
            TraceRequest { node, cold: 1, elements: 0..5, expected },
        )
        .unwrap()
        .encode()
        .unwrap();

        crate::loader::set_test_gc_threshold(Some(0));
        let force_gc_prov = replay_interval(
            &host,
            &cfg,
            &opts,
            &recording,
            TraceRequest { node, cold: 1, elements: 0..5, expected },
        )
        .unwrap()
        .encode()
        .unwrap();
        crate::loader::set_test_gc_threshold(None);
        assert_eq!(
            force_gc_prov, no_gc_prov,
            "Query.bindings under forced GC must preserve exact CompleteProvenance bytes"
        );
    }

    #[test]
    fn exact_charged_ledger_balances_varargs_resolve_entry_and_container_shrink() {
        let src_ok = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)

@cell(name="SUB", tech=T)
def sub():
    place(box((0, 0), (1, 1)), layer=T.m1)
    place(pin("OUT", layer=T.m1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))
    anchor("org", (0, 0))
    anchor("bx", box((0, 0), (2, 2)))

def take_varargs(*args):
    return len(args)

@cell(name="TOP", tech=T)
def top():
    c = sub()
    inst = place(c)
    xs = []
    d = {}
    s = set()
    total = 0
    for i in range(120):
        # *args tuple allocation + sweep
        total = total + take_varargs(i, i + 1, i + 2, i + 3, i + 4, i + 5)
        # In-place container grow/shrink/clear/swap
        xs.append(i)
        xs.insert(0, i + 1)
        _ = xs.pop()
        xs.remove(i + 1)
        xs.extend([1, 2, 3])
        xs.clear()
        d["k1"] = i
        d["k2"] = i + 1
        _ = d.pop("k1")
        _ = d.popitem()
        d.update({"a": 1, "b": 2})
        d.clear()
        s.add(i)
        s.add(i + 1)
        s.remove(i)
        _ = s.pop()
        s |= set([i, i + 1])
        s.clear()
        # Non-fast-geom lazy dict `resolve_entry` in-place mutation (`Domain::Access` -> Tuple/Pair/Shape)
        pins_map = inst.pins
        _ = pins_map["OUT"]
        anc_map = inst.anchors
        _ = anc_map["org"]
        _ = anc_map["bx"]
    place(box((0, 0), (total, 1)), layer=T.m1)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;

        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src_ok).unwrap();
        let mut cfg = Config::new(entry.clone());
        cfg.limits.memory_bytes = 256 * 1024;
        crate::loader::set_test_gc_threshold(Some(0));
        let ok_res = deliver(&host, &cfg, &GenerateOptions::default()).unwrap();
        crate::loader::set_test_gc_threshold(None);
        assert!(
            ok_res.outcome.is_ok(),
            "balanced loop must fit tight budget: {:?}",
            ok_res.outcome
        );

        // Verify dead sweeps never over-release and subsidize a genuinely oversized live list.
        let src_oom = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)

@cell(name="SUB", tech=T)
def sub():
    place(box((0, 0), (1, 1)), layer=T.m1)
    place(pin("OUT", layer=T.m1, shape=box((0, 0), (1, 1)), label_pos=(0, 0)))

def take_varargs(*args):
    return len(args)

@cell(name="TOP", tech=T)
def top():
    inst = place(sub())
    for i in range(60):
        _ = take_varargs(i, i + 1, i + 2, i + 3, i + 4)
        pm = inst.pins
        _ = pm["OUT"]
    # Now retain a genuinely huge live payload (> 256 KiB): must abort with limit:memory!
    keep = []
    for i in range(1500):
        keep.append("x" * 256)
    place(box((0, 0), (len(keep), 1)), layer=T.m1)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
        host.insert_file(&entry, src_oom).unwrap();
        crate::loader::set_test_gc_threshold(Some(0));
        let oom_res = deliver(&host, &cfg, &GenerateOptions::default()).unwrap();
        crate::loader::set_test_gc_threshold(None);
        let err = oom_res.outcome.unwrap_err();
        assert!(
            matches!(err, crate::EvalError::Diagnostic(ref d) if d.code.as_str() == "limit:memory"),
            "expected limit:memory without over-release subsidy, got {err:?}"
        );
    }

    #[test]
    fn geometric_gc_threshold_avoids_quadratic_runs_on_large_live_heap() {
        let src = r#"
from __future__ import laylark_0_2
class T(BaseTech):
    dbu = nm
    grid = nm
    m1 = layer(1, 0)

@cell(name="TOP", tech=T)
def top():
    # Build > 5 MiB of live retained strings (exceeds 4 MiB floor).
    chunk = "a" * 4096
    live = []
    for i in range(1400):
        live.append(chunk + str(i))
    # Allocate ~6 MiB of short-lived garbage across iterations: geometric threshold
    # (~5.7 MiB) should trigger at most a couple of collections, not dozens.
    for i in range(600):
        _tmp = "b" * 10000 + str(i)
    place(box((0, 0), (len(live), 1)), layer=T.m1)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
"#;
        let mut host = MemHost::new();
        let root = VPath::root_dir(host.add_root(RootKind::Workspace, ""));
        let entry = root.join("main.lyk").unwrap();
        host.insert_file(&entry, src).unwrap();
        let cfg = Config::new(entry);
        crate::loader::set_test_gc_threshold(None);
        crate::loader::reset_test_gc_stats();
        let res = deliver(&host, &cfg, &GenerateOptions::default()).unwrap();
        let (runs, _) = crate::loader::test_gc_stats();
        assert!(res.outcome.is_ok(), "{:?}", res.outcome);
        assert!(
            (1..=4).contains(&runs),
            "expected geometric threshold to keep GC runs in 1..=4, got {runs}"
        );
    }
}
