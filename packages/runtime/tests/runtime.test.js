import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { once } from "node:events";
import { createHash } from "node:crypto";
import { Worker } from "node:worker_threads";
import { createRuntime, createWorkerRuntime, RuntimeError } from "@laylark/runtime";
import { Binding, workspace } from "../abi.js";

const path = process.env.LAYLARK_WASM ?? new URL(
  "../../../impl/target/wasm32-unknown-unknown/wasm/laylark_wasm.wasm", import.meta.url);
const { module, instance } = await WebAssembly.instantiate(await readFile(path), {});
const source = `from __future__ import laylark_0_2
A = layer(1,0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="unit", tech=T)
def unit():
    for i in range(3):
        place(box((0,0),(1,1)), x=i*2, layer=A)
    assert_width(A,1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(unit())
`;
const project = { entryFile: "main.lyk", files: { "main.lyk": source }, cache: true };
const text = b => new TextDecoder().decode(b);
const json = b => JSON.parse(text(b));

// Keep requests independent of the RPC envelope and larger than 2^53.
function queries() {
  let serial = 9007199254740992n;
  const ticket = () => ({ revision: "2", view: "1", request: String(++serial), group: 0 });
  const pick = { op: "pick", root: 1, layers: [[1, 0]], max_depth: 16, limit: 4,
    work: "100000", path_scratch: "1048576" };
  const search = { op: "search", file: "workspace/main.lyk", tier: "default", offset: "0", limit: 4 };
  return [
    { ...ticket(), ...pick, mode: "level", window: ["0", "0", "0", "0"] },
    { ...ticket(), ...pick, mode: "through", window: ["-1", "0", "3000", "500"] },
    ...["resident", "default", "complete"].map(tier => ({
      ...ticket(), op: "source", tier, node: 1, cold: "1", ordinal: "1",
    })),
    { ...ticket(), ...search, lines: [9, 10] },
    { ...ticket(), ...search, lines: [10, 11] },
    { ...ticket(), ...search, lines: [1, 2] },
    { ...ticket(), op: "exact", node: 1, ordinal: "1" },
    { ...ticket(), op: "exact", node: 1, ordinal: "1", work: "1" },
  ];
}

test("direct and Worker queries preserve the exact ticket, result and stamp", async t => {
  const direct = await createRuntime(module);
  t.after(() => direct.close());
  const worker = await createWorkerRuntime(module);
  t.after(() => worker.close());
  const replies = [];
  for (const r of [direct, worker]) {
    await r.record(project);
    const before = await r.state();
    const [first] = queries();
    for (const patch of [{ revision: "1" }, { view: "2" }]) {
      await assert.rejects(async () => r.pick({ ...first, ...patch }), { code: 5 });
    }
    const rows = [];
    for (const { op, ...fields } of queries()) {
      const row = await r[op](fields);
      assert.equal(row.request, fields.request);
      assert.equal(row.revision, before.revision);
      assert.equal(row.view, before.view);
      rows.push(row);
    }
    await assert.rejects(async () => r.request(first), { code: 5 });
    assert.equal((await r.state()).revision, before.revision);
    assert.equal((await r.state()).view, before.view);
    replies.push(rows);
  }
  assert.deepEqual(replies[0], replies[1]);
  const [point, box, resident, origin, complete, hit, empty, unused, measure, refused] = replies[0];
  assert.equal(point.stage, "exact");
  assert.equal(point.hits[0].ordinal, "0");
  assert.equal(box.hits.length, 2);
  assert.equal(resident.definition.root, "workspace");
  assert.equal(origin.trace[0].source.line, 9);
  assert.equal(complete.complete.loops[0].iteration, "1");
  assert.deepEqual([hit.status, empty.status, unused.status], ["hit", "empty_emitted", "unexecuted"]);
  assert.equal(measure.element.area, "1000000");
  assert.equal(measure.element.dimensions.width, "1000");
  assert.equal(measure.args.version, 1);
  assert.equal(refused.status, "unavailable");
  assert.ok(!("element" in refused));
});

test("the runtime rejects a late query reply without changing state", async t => {
  const r = await createRuntime(module);
  t.after(() => r.close());
  await r.record(project);
  const before = r.state();
  const [first] = queries();
  t.mock.method(Binding.prototype, "request", () => ({
    control: { ...first, op: "reply", view: "3" }, binary: new Uint8Array(),
  }));
  assert.throws(() => r.pick(first), { code: 5 });
  assert.deepEqual(r.state(), before);
});

const cli = process.env.LAYLARK_CLI ?? fileURLToPath(new URL(
  "../../../impl/target/debug/laylark" + (process.platform === "win32" ? ".exe" : ""), import.meta.url));
test("native /control and Wasm emit identical query JSON", {
  skip: !process.env.LAYLARK_CLI && !existsSync(cli) && "build laylark-cli or set LAYLARK_CLI",
  timeout: 30000,
}, async t => {
  const dir = await mkdtemp(join(tmpdir(), "laylark-queries-"));
  await writeFile(join(dir, "main.lyk"), source);
  const child = spawn(cli, ["serve", "main.lyk"], { cwd: dir, stdio: ["ignore", "pipe", "inherit"] });
  const done = once(child, "exit");
  t.after(async () => {
    if (child.exitCode === null) child.kill();
    await done;
    await rm(dir, { recursive: true, force: true });
  });
  const lines = createInterface({ input: child.stdout });
  const [line] = await Promise.race([once(lines, "line"), done.then(() => { throw Error("No launch URL"); })]);
  const { origin, hash } = new URL(line);
  let token = hash.slice(1);
  async function post(route, fields) {
    const response = await fetch(origin + route, {
      method: "POST", body: JSON.stringify(fields), headers: { origin, authorization: "Bearer " + token },
    });
    assert.equal(response.status, 200, route);
    return response.text();
  }
  token = JSON.parse(await post("/exchange")).key;
  const unit = { num: "1", den: 1 };
  const open = { op: "open", request: "1", lldb_version: 1, vectors: 15, planes: 511,
    filter_groups: true, electrical: { connectivity: false, assertions: false, check_full: false },
    viewport: { op: "view", device_box: ["0", "0", "1024", "768"], credit: "16777216",
      grid: { center: [unit, unit], dbu_per_pixel: unit, dpr: unit, offset: [0, 0], cross_width: 1, halo: false } } };
  await post("/control", open);
  await post("/control", { op: "invalidate" }); // Align with the first Wasm record.
  const x = new WebAssembly.Instance(module).exports;
  const id = x.ll_session_new(0);
  t.after(() => x.ll_session_drop(id));
  function raw(control, binary = new Uint8Array()) {
    const bytes = new TextEncoder().encode(JSON.stringify(control));
    const p = x.ll_alloc(bytes.length), q = binary.length ? x.ll_alloc(binary.length) : 0;
    new Uint8Array(x.memory.buffer, p, bytes.length).set(bytes);
    new Uint8Array(x.memory.buffer, q, binary.length).set(binary);
    assert.equal(x.ll_request(id, p, bytes.length, q, binary.length), 0);
    const reply = text(new Uint8Array(x.memory.buffer, x.ll_result_ptr(), x.ll_result_len()));
    x.ll_dealloc(p, bytes.length);
    if (q) x.ll_dealloc(q, binary.length);
    return reply;
  }
  raw(open);
  const { fields, binary } = workspace(project);
  assert.equal(JSON.parse(raw({ op: "record", revision: "1", ...fields }, binary)).kind, "record");
  const direct = await createRuntime(module);
  const worker = await createWorkerRuntime(module);
  t.after(() => direct.close());
  t.after(() => worker.close());
  direct.record(project);
  await worker.record(project);
  for (const query of queries()) {
    const native = await post("/control", query);
    assert.equal(raw(query), native);
    assert.deepEqual(direct[query.op](query), JSON.parse(native));
    assert.deepEqual(await worker[query.op](query), JSON.parse(native));
  }
  await post("/shutdown");
  assert.equal((await done)[0], 0);
});

const marker = "from __future__ import laylark_0_2\n";
const redirect = {
  caller_root: "design", caller_file: "main.lyk", from_path: "@lib/main.lyk",
  from_symbol: "unit", to_root: "fix", to_path: "main.lyk", to_symbol: "patched",
};
const library = name => marker + `@cell(tech=BaseTech, name="${name}")
def ${name}():
    A = layer(1,0)
    for i in range(3):
        place(box((0,0),(1,1)), x=i*2, layer=A)
    assert_width(A,1)
`;
const mapped = {
  entryFile: "main.lyk", entryRoot: "design", entryName: "main",
  roots: {
    design: { path: "top", mounts: { lib: "lib" } },
    lib: { path: "./vendor", label: "unpatched" },
    fix: { path: "./fix", label: "ECO", gds_names: [{ pattern: "*", template: "FIX_{name}" }] },
  },
  files: {
    "top/main.lyk": marker + 'load("@lib/main.lyk", "unit")\n' +
      source.slice(source.indexOf("class T"), source.indexOf("@cell")) + source.slice(source.indexOf("@entry")),
    "vendor/main.lyk": library("unit"),
    "fix/main.lyk": library("patched"),
  },
};

test("routing fields and E.5 preflight diagnostics are strict", async () => {
  const r = await createRuntime(module);
  try {
    const bad = (p, code, pointer) => assert.throws(() => r.record(p),
      e => e.code === code && e.diagnostic.context.json_pointer === pointer);
    bad({ ...mapped, loadOverrides: null }, "E4-10", "/load_overrides");
    bad({ ...mapped, loadOverrides: [redirect, redirect] }, "E4-10", "/load_overrides/1");
    bad({ ...mapped, loadOverrides: [{ ...redirect, other: 1 }] }, "E4-10", "/load_overrides/0/other");
    bad({ ...mapped, netlistMap: null }, "E14-1", "/netlist_map");
    // Module initialization errors precede malformed external rows (step 6).
    assert.throws(() => r.record({ ...project, files: { "main.lyk": marker + "x=1/0\n" },
      netlistMap: { unused: { path: "x", unknown: true } } }), { code: "E2-1" });
    bad({ ...mapped, netlistMap: { unused: { path: "x", format: "bad" } } },
      "E14-1", "/netlist_map/unused/format");
    const root = extra => ({ ...mapped, roots: { ...mapped.roots, fix: { path: "fix", ...extra } } });
    bad(root({ mounts: { ghost: "absent" } }), "E4-10", "/roots/fix/mounts/ghost");
    bad(root({ path: "../outside" }), "E4-10", "/roots/fix/path");
    bad(root({ version: "1" }), "E4-10", "/roots/fix/version");
    bad(root({ gds_names: [{ pattern: "*", template: "{broken}" }] }), "E11-5",
      "/roots/fix/gds_names/0/template");
    assert.throws(() => workspace({ ...project, packageMap: [] }), { code: 3 });
    for (const gdsPaths of [null, "dir", [1], [""], ["../dir"], Array(65).fill("dir")]) {
      assert.throws(() => r.load({ ...project, gdsPaths }), { code: "E4-10" });
    }
    assert.equal(r.state().revision, "1");
  } finally { r.close(); }
});

test("invalidate advances revision and accepts a nondecreasing view", async t => {
  const r = await createRuntime(module);
  try {
    let control = { op: "invalidate", revision: "3", view: "3" };
    t.mock.method(Binding.prototype, "poll", () => ({ control, binary: new Uint8Array() }));
    const before = r.state();
    r.poll();
    assert.deepEqual(r.state(), { ...before, revision: "3", view: "3" });
    control = { op: "invalidate", revision: "9007199254740993", view: "3" };
    r.poll();
    control = { op: "invalidate", revision: "9007199254740992", view: "4" };
    assert.throws(() => r.poll(), { code: 3 });
    assert.deepEqual(r.state(), { ...before, revision: "9007199254740993", view: "3" });
    control = Object.assign(Object.create({ view: "5" }), {
      op: "invalidate", revision: "18446744073709551615",
    });
    assert.throws(() => r.poll(), e => e instanceof RuntimeError && e.code === 3);
    assert.deepEqual(r.state(), { ...before, revision: "9007199254740993", view: "3" });
    control = { op: "invalidate", revision: "18446744073709551615", view: "3" };
    r.poll();
    assert.deepEqual(r.state(), { ...before, revision: "18446744073709551615", view: "3" });
  } finally { r.close(); }
});

test("invalid stamps leave both counters and the next replay revision intact", async t => {
  const r = await createRuntime(module);
  try {
    r.record(project);
    const info = r.record(project);
    let control = Object.assign(Object.create({ revision: "99" }), { op: "reply", view: "3" });
    t.mock.method(Binding.prototype, "poll", () => ({ control, binary: new Uint8Array() }));
    r.poll();
    const before = r.state();
    assert.equal(before.revision, "3");
    assert.equal(before.view, "3");
    const reject = c => {
      control = c;
      assert.throws(() => r.poll(), e => e instanceof RuntimeError && e.code === 3);
      assert.deepEqual(r.state(), before);
    };
    for (const op of ["invalidate", "reply", "product"]) {
      for (const bad of [undefined, null, 4, "04", "18446744073709551616", "-1", "+4", "",
        " ", "4\n", "4.0", "2"]) {
        reject({ op, revision: bad, view: "4" });
        reject({ op, revision: "4", view: bad });
      }
    }
    reject({ op: "invalidate", revision: "3", view: "4" });
    reject({ op: "invalidate" });
    reject({ op: "invalidate", view: "4" });
    reject({ op: "invalidate", revision: "4" });
    reject(Object.assign(Object.create({ revision: "4" }), { op: "invalidate", view: "4" }));
    for (const op of ["reply", "product"]) {
      for (const fields of [{}, { revision: "3" }, { view: "3" }]) {
        control = { op, ...fields };
        r.poll();
        assert.deepEqual(r.state(), before);
      }
    }
    const request = t.mock.method(Binding.prototype, "request");
    assert.deepEqual(r.replay(), info);
    assert.deepEqual(request.mock.calls[0].arguments[0], { op: "replay", revision: "3" });
    control = { op: "invalidate", revision: "4", view: "3" };
    r.poll();
    assert.equal(r.state().revision, "4");
    assert.equal(r.state().view, "3");
  } finally { r.close(); }
});

test("GDS search paths resolve a mount during generation and replay", async () => {
  const r = await createRuntime(module);
  try {
    r.record(project);
    const mount = { ...project, files: {
      "main.lyk": source.slice(0, source.indexOf("@cell")) +
        '@entry(tech=T,dbu=nm,grid=nm)\ndef main(): place(gds_file("unit.gds",layers={(1,0):A}))\n',
      "assets/unit.gds": r.artifact("gds"),
    } };
    assert.throws(() => r.record(mount), { code: "E12-1" });
    const gdsPaths = ["missing", "assets"];
    const info = r.record({ ...mount, gdsPaths });
    assert.deepEqual(json(r.artifact("report")).inputs.gds_search_paths, ["gds_0", "gds_1"]);
    assert.deepEqual(r.replay(), info);
  } finally { r.close(); }
});

test("worker rejects malformed and replayed envelopes before dispatch", { timeout: 10000 }, async () => {
  const worker = new Worker(new URL("../worker.js", import.meta.url), { execArgv: [] });
  async function send(message) {
    const response = once(worker, "message");
    worker.postMessage(message);
    return (await response)[0];
  }
  try {
    assert.equal((await send({ id: 1, method: "start", args: [module] })).error, undefined);
    const record = { id: 3, method: "record", args: [project] };
    const snapshot = (await send(record)).value;
    assert.ok(snapshot.content);
    assert.equal((await send(record)).error.code, 5);
    const invalidate = { method: "request", args: [{ op: "invalidate" }] };
    assert.equal((await send({ ...invalidate, id: 2 })).error.code, 5);
    for (const bad of [null, 123, [], new Date(0), invalidate,
      { id: 4, method: "request", args: {} }, { id: 4, method: "unknown", args: [] }]) {
      assert.equal((await send(bad)).error.code, 3);
    }
    for (const id of [undefined, null, 0, -1, 4.5, "4", NaN, Infinity, 2 ** 53]) {
      assert.equal((await send({ ...invalidate, id })).error.code, 3);
    }
    const state = await send({ id: 4, method: "state", args: [] });
    assert.equal(state.value.revision, "2");
    assert.deepEqual((await send({ id: 5, method: "replay", args: [] })).value, snapshot);
  } finally { await worker.terminate(); }
});

test("concurrent worker close calls share a single release", async () => {
  const client = await createWorkerRuntime(module);
  const first = client.close();
  const second = client.close();
  await Promise.all([first, second]);
  assert.equal(first, second);
  assert.equal(client.close(), first);
  await assert.rejects(client.state(), { code: 1 });
});

test("invalid initial viewport drops the newly allocated session", async t => {
  const close = t.mock.method(Binding.prototype, "close");
  await assert.rejects(createRuntime(module, { viewport: { op: "view" } }), { code: 3 });
  assert.equal(close.mock.callCount(), 1);
  assert.equal(close.mock.calls[0].error, undefined);
});

test("standalone module, address validation and session generations", () => {
  assert.deepEqual(WebAssembly.Module.imports(module), []);
  const x = instance.exports;
  assert.equal(x.ll_abi_version(), 1);
  const id = x.ll_session_new(0);
  const addr = x.ll_alloc(16);
  assert.ok(addr > 0);
  assert.equal(addr % 8, 0);
  for (const [p,n] of [[addr + 8,8], [addr,17], [addr+1,16], [0,1], [-8,16]]) {
    assert.equal(x.ll_request(id,p,n,0,0), 2);
    assert.equal(x.ll_dealloc(p,n), 2);
  }
  assert.equal(x.ll_dealloc(addr,16),0);
  assert.equal(x.ll_dealloc(addr,16),2);
  assert.equal(x.ll_session_drop(id),0);
  assert.equal(x.ll_poll(id),1);
});

for (const factory of [createRuntime, createWorkerRuntime]) {
  test(factory.name + " invalidates using a loaded module with extra navigation fields", async () => {
    const r = await factory(module);
    try {
      const loaded = await r.load(mapped);
      assert.equal(loaded.modules[0].path, "vendor/main.lyk");
      assert.ok(loaded.modules[0].exports.length > 0);
      await r.record(mapped);
      const { revision, view } = await r.state();
      const { control } = await r.request({ op: "invalidate", revision, files: [loaded.modules[0]] });
      assert.deepEqual(control, { op: "invalidate", revision: "3", view });
      await assert.rejects(async () => r.replay(), { code: 5 });
    } finally { await r.close(); }
  });

  test(factory.name + " keeps lexical roots for imported helpers even with directory aliases", async () => {
    const r = await factory(module);
    const roots = { app: { path: ".", mounts: { lib: "cells" } }, cells: { path: "." }, zzz: { path: "." } };
    const app = source.replace(marker, marker + 'load("@lib/util.lyk", "helper")\nvalue = helper()\n');
    const input = expr => ({ ...project, entryRoot: "app", roots,
      files: { "main.lyk": app, "util.lyk": marker + `def helper(): return ${expr}\n` } });
    try {
      for (const op of ["load", "record"]) {
        const [warning] = (await r[op](input("int(4/2)"))).warnings;
        assert.equal(warning.code, "warning:int-from-num");
        assert.equal(warning.loc.root, "cells");
        assert.equal(warning.loc.file, "util.lyk");
        await assert.rejects(async () => r[op](input("1/0")), e =>
          e.code === "E2-1" && e.diagnostic.loc.root === "cells" && e.diagnostic.loc.file === "util.lyk");
      }
    } finally { await r.close(); }
  });

  test(factory.name + " matches native E.5 preflight errors without replacing a good record", async () => {
    const r = await factory(module);
    const nm = { num: "1", den: "1000", text: "0.001" };
    const single = { root: "app", file: "main.lyk", cell: "unit", dbu: nm, grid: nm,
      tech: { root: "app", file: "main.lyk", class: "T" } };
    const base = { files: project.files, roots: { app: { path: "." } } };
    const invalid = (p, code, pointer) => assert.rejects(async () => r.record(p),
      e => e.code === code && e.diagnostic?.context?.json_pointer === pointer);
    try {
      const info = await r.record(project);
      await invalid({ ...project, mode: "conservative", lenient: { sqrt_floor_to: nm } },
        "E4-10", "/lenient");
      await invalid({ ...project, lenient: {} }, "E4-10", "/lenient");
      await invalid({ ...base, singleCell: { ...single, dbu: null,
        tech: { ...single.tech, file: "missing.lyk" } } }, "E4-10", "/single_cell/tech/file");
      for (const arg of [{ tuple: [3, 2] }, { dict: [["a", 3]] }]) {
        await invalid({ ...base, singleCell: { ...single, pos_args: [arg] } },
          "E4-10", "/single_cell/pos_args/0");
        await invalid({ ...base, singleCell: { ...single, args: { v: arg } } },
          "E4-10", "/single_cell/args/v");
      }
      const entries = { entries: [["a", 3]] };
      for (const args of [{ pos_args: [entries] }, { args: { v: entries } }]) {
        await invalid({ ...base, singleCell: { ...single, ...args } }, "E5-1", "/single_cell/args");
      }
      await invalid({ files: { "eval-config.json": '{"roots":{"app":{"path":".","path":"."}}}' },
        evalConfig: "eval-config.json" }, "E4-10", "/roots/app/path");
      assert.deepEqual(await r.replay(), info);
      await r.record({ ...project, mode: "lenient", lenient: { sqrt_floor_to: nm } });
      assert.equal(json(await r.artifact("evidence")).eval_mode, "lenient");
    } finally { await r.close(); }
  });

  test(factory.name + " routes @slot loads and watches logical files across roots", async () => {
    const r = await factory(module);
    try {
      const input = Object.assign(Object.create({ loadOverrides: [redirect], gdsPaths: ["assets"] }), mapped);
      const before = await r.load(input);
      assert.deepEqual(before.modules.map(m => [m.root, m.file, m.path]),
        [["lib", "main.lyk", "vendor/main.lyk"], ["design", "main.lyk", "top/main.lyk"]]);
      const base = await r.record(input);
      assert.deepEqual(json(await r.artifact("report")).inputs.gds_search_paths, []);
      Object.assign(input, { loadOverrides: [redirect], gdsPaths: ["assets"] });
      const loaded = await r.load(input);
      assert.deepEqual(loaded.modules[0].exports.map(s => s.name), ["patched"]);
      assert.equal(loaded.modules[0].root, "fix");
      const info = await r.record(input);
      assert.notEqual(base.content, info.content);
      assert.deepEqual(info.sources.map(s => s.root).sort(), ["design", "fix"]);
      const report = json(await r.artifact("report"));
      assert.deepEqual(report.load_overrides, [redirect]);
      assert.deepEqual(report.inputs.gds_search_paths, ["gds_0"]);
      assert.equal(report.inputs.roots.find(m => m.id === "fix").label, "ECO");
      assert.match(text(await r.artifact("gds")), /FIX_patched/);
      const full = json(await r.checkAll("full"));
      assert.equal(full.tops[0].instances[0].loc.root, "fix");
      assert.equal(full.tops[0].instances[0].loc.file, "main.lyk");
      assert.deepEqual(await r.replay(), info);
      const node = info.nodes.find(n => n.node === info.roots[0]);
      const cold = info.occurrences.find(o => o.node === node.node).cold;
      assert.ok((await r.replayInterval({ ...node, cold, start: "1", end: "2" })).length);
      const { revision, view } = await r.state();
      await assert.rejects(async () => r.request({ op: "replay", revision, load_overrides: [] }),
        { code: 5 });
      const change = (root, rev = revision) => r.request({ op: "invalidate", revision: rev,
        files: [{ root, file: "main.lyk" }] });
      await assert.rejects(async () => change("fix", "1"), { code: 5 });
      await assert.rejects(async () => change("ghost"), { code: 3 });
      assert.deepEqual((await change("lib")).control, { op: "reply", revision, view });
      assert.deepEqual(await r.replay(), info);
      assert.deepEqual((await change("fix")).control, { op: "invalidate", revision: "4", view });
      await assert.rejects(async () => r.replay(), { code: 5 });
    } finally { await r.close(); }
  });

  test(factory.name + " rejects the old language marker with the defining root", async () => {
    const r = await factory(module);
    try {
      const info = await r.record(mapped);
      const old = { ...mapped, files: { ...mapped.files,
        "vendor/main.lyk": library("unit").replace("laylark_0_2", "laylark_0_1") } };
      for (const method of ["load", "record"]) {
        await assert.rejects(async () => r[method](old), e => e.code === "E1-1" &&
          e.diagnostic.loc.root === "lib" && e.diagnostic.loc.file === "main.lyk");
      }
      assert.deepEqual(await r.replay(), info);
    } finally { await r.close(); }
  });

  test(factory.name + " reads an E.5 single_cell configuration and verifies the recording", async () => {
    const r = await factory(module);
    try {
      const nm = { num: "1", den: "1000", text: "0.001" };
      const cell = { root: "lib", file: "main.lyk", cell: "unit",
        tech: { root: "fab", file: "tech.lyk", class: "T" }, name: "sample", dbu: nm, grid: nm,
        pos_args: [{ kind: "int", value: 3 }], args: { w: { kind: "num", value: "1" } } };
      const config = { schema: "laylark.eval_config", schema_version: "0.2",
        roots: { lib: { path: "../vendor" }, fab: { path: "." } }, single_cell: cell,
        check_level: "full", check_tops: ["root:0"] };
      const files = { "cfg/eval-config.json": JSON.stringify(config),
        "cfg/tech.lyk": source.slice(0,source.indexOf("@cell")),
        "vendor/main.lyk": library("unit").replace("unit()", "unit(n:int,w:num)")
          .replace("range(3)", "range(n)").replace("(1,1)", "(1,w)") };
      const configured = { files, evalConfig: "cfg/eval-config.json" };
      const info = await r.record(configured);
      const evidence = json(await r.artifact("evidence"));
      assert.equal(evidence.bound_tech_impl.source, "run_config");
      assert.equal(evidence.bound_tech_impl.root, "fab");
      assert.equal(json(await r.artifact("report")).entry.kind, "single_cell");
      const checked = json(await r.check());
      assert.equal(checked.check_level, "full");
      assert.equal(checked.tops[0].check_top.selection_mode, "config_selected");
      assert.equal(checked.tops[0].instances[0].status, "satisfied");
      assert.deepEqual(await r.replay(), info);
      const roots = { lib: { path: "vendor" }, fab: { path: "cfg" } };
      assert.deepEqual(await r.record({ files, roots, singleCell: cell }), info);
      assert.deepEqual(await r.record({ files, evalConfig: { ...config, roots } }), info);
      for (const [field, value, code] of [["dbu", { ...nm, text: "1" }, "E5-4"],
        ["grid", null, "E5-4"], ["name", null, "E2-2"]]) {
        await assert.rejects(async () => r.record({ files, roots, singleCell: { ...cell, [field]: value } }),
          { code });
      }
      await assert.rejects(async () => r.record({ files, roots, singleCell: cell, entryFile: "main.lyk" }),
        { code: "E4-10" });
      await assert.rejects(async () => r.record({ ...configured, files: { ...files,
        "cfg/eval-config.json": '{"roots":{},"roots":{}}' } }), { code: "E4-10" });
      assert.deepEqual(await r.replay(), info);
    } finally { await r.close(); }
  });

  test(factory.name + " preserves deferred netlist aborts and successful artifacts", async () => {
    const r = await factory(module);
    try {
      const design = `from __future__ import laylark_0_2
A = layer(1,0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="unit", tech=T)
def unit():
    b=box((0,0),(1,1))
    place(b,layer=A)
    device("q","mos",region=b,params={"w":1})
    assert_width(A,1)
    assert_param_match("q","w")
@cell(name="ok",tech=T)
def ok():
    place(box((0,0),(1,1)),layer=A)
    assert_width(A,1)
@entry(tech=T, dbu=nm, grid=nm,netlists={"sch":"not-there.sp"})
def main():
    sub=netlist("sch").subckts["top"]
    place(unit(),subckt=sub, devmap={"q":sub.devices["m1"]})
    place(ok())
`;
      const files = { "main.lyk": design, "bench/main.sp":
        ".subckt top d g s b\nM1 d g s b nmos w=missing\n.ends\n" };
      const netlistMap = { sch: { path: "main.sp", format: "spice", roots: ["bench"] } };
      const info = await r.record({ entryFile: "main.lyk", files, netlistMap, checkTops: ["root:1"] });
      const report = await r.artifact("report");
      assert.equal(json(report).status, "ok");
      assert.deepEqual(json(report).netlist_map.sch.roots, ["root_0"]);
      const evidence = await r.artifact("evidence");
      assert.equal(json(evidence).netlist_snapshots.length, 1);
      const all = await r.checkAll("full");
      const [, healthy] = json(all).tops;
      assert.equal(healthy.completed, true);
      assert.equal(healthy.summary.state_counts.satisfied, 1);
      const selected = json(await r.check());
      assert.equal(selected.completed, true);
      assert.deepEqual(selected.tops.map(t => t.check_top.logical_root_id), ["root:1"]);
      for (const data of [all, await r.checkWith("root:0", "full")]) {
        const check = json(data);
        assert.equal(check.schema_version, "0.2");
        assert.equal(check.completed, false);
        const [top] = check.tops;
        assert.equal(top.inputs_md5.check_evidence, createHash("md5").update(evidence).digest("hex"));
        assert.equal(top.completed, false);
        assert.equal(top.summary.unvisited_instances, 2);
        assert.equal(top.summary.completed_instances, 0);
        assert.deepEqual(top.summary.state_counts, { satisfied: 0, violation: 0, unchecked: 0, waived: 0 });
        const [d] = top.diagnostics;
        assert.equal(d.code, "E14-6");
        assert.equal(d.laylark_loc.root, "workspace");
        assert.equal(d.extra.file, "main.sp");
        assert.equal(d.param, "w");
      }
      assert.deepEqual(await r.artifact("evidence"), evidence);
      assert.deepEqual(await r.artifact("report"), report);
      assert.deepEqual(await r.replay(), info);

      const nm = { num: "1", den: "1000", text: "0.001" };
      const singleCell = {
        root: "workspace", file: "main.lyk", cell: "unit",
        tech: { root: "workspace", file: "main.lyk", class: "T" }, dbu: nm, grid: nm,
        netlists: { sch: "unused.sp" },
        netlist_binding: { netlist: "sch", subckt: "top", devmap: { q: "m1" } },
      };
      const bound = await r.record({ files, singleCell, netlistMap });
      assert.equal(json(await r.check()).tops[0].diagnostics[0].code, "E14-6");
      const broken = { ...singleCell, netlist_binding: { netlist: "sch", subckt: "missing" } };
      await assert.rejects(async () => r.record({ files, netlistMap, singleCell: broken }), { code: "E14-4" });
      assert.deepEqual(await r.replay(), bound);

      // Undeclared dialect. CDL's MEGA directive changes the value of 1M.
      files["bench/main.sp"] = "*.MEGA\n.subckt top d g s b\nm1 d g s b nmos w=1M\n.ends\n";
      delete netlistMap.sch.format;
      await r.record({ entryFile: "main.lyk", files, netlistMap });
      const [conflict, good] = json(await r.checkAll("full")).tops;
      assert.equal(conflict.completed, false);
      assert.equal(conflict.diagnostics[0].code, "E14-7");
      assert.equal(good.completed, true);
    } finally { await r.close(); }
  });

  test(factory.name + " loads, records, verifies, checks and releases", async () => {
    const r = await factory(module);
    try {
      const loaded = await r.load({ ...project, files: {
        "main.lyk": source.slice(0, source.indexOf("@entry")) } });
      assert.equal(loaded.modules[loaded.entry].exports.find(x => x.name === "unit").kind, "cell");
      const info = await r.record(project);
      const state = await r.state();
      assert.equal(state.revision, "2");
      const node = info.nodes.find(n => n.node === info.roots[0]);
      const cold = info.occurrences.find(o => o.node === node.node).cold;
      const range = { node: node.node, cold, start: "1", end: "2",
        segment: node.segment, default_provenance: node.default_provenance };
      assert.ok((await r.replayInterval(range)).length > 0);
      for (const field of ["segment", "default_provenance"]) {
        await assert.rejects(async () => r.replayInterval({ ...range, [field]: "0".repeat(64) }),
          { code: 5 });
      }
      const evidence = json(await r.artifact("evidence"));
      assert.equal(evidence.schema_version, "0.2");
      assert.equal(json(await r.artifact("report")).schema_version, "0.2");
      assert.equal(json(await r.artifact("manifest")).schema_version, "0.2");
      const root = evidence.logical_roots[0].logical_root_id;
      const full = json(await r.checkAll("full"));
      assert.equal(full.completed, true);
      assert.equal(full.tops[0].instances[0].status, "satisfied");
      assert.equal(json(await r.checkWith(root, { depth: "1" })).tops.length, 1);
      await assert.rejects(async () => r.checkWith("absent"), { code: 3 });
      await assert.rejects(async () => r.record({ ...project, files: { "main.lyk": "bad !" } }),
        err => err instanceof RuntimeError && Boolean(err.diagnostic?.loc));
      await assert.rejects(async () => r.record({ ...project, steps: "1" }),
        err => err.code === "limit:steps" && err.diagnostic?.kind === "resource_abort");
      assert.deepEqual(await r.replay(), info);
      assert.equal((await r.state()).revision, state.revision);
      await r.request({ op: "invalidate" });
      assert.equal((await r.state()).revision, "3");
      await assert.rejects(async () => r.replay(), { code: 5 });
      const { control } = await r.request({ op: "stats" });
      for (const k of ["pinned","decoded","scratch","transfer","display"]) assert.equal(control[k],"0");
    } finally { await r.close(); }
  });
}

test("chunked products and cold page rendering use owned, disjoint buffers", async () => {
  const r = await createRuntime(module);
  try {
    const comment = "# " + "abcdefg".repeat(12000) + "\n";
    const info = r.record({ ...project, files: { "main.lyk": source + comment } });
    const sidecar = r.artifact("sidecar");
    assert.ok(sidecar.length > 65536);
    const node = info.nodes[0];
    const data = { segment: r.artifact("segment", node.node), origins: r.artifact("origins", node.node),
      page: r.artifact("page", node.node, 0) };
    const { revision, view } = r.state();
    let message = r.request({
      op: "render", content: info.content, work: "20000000", bitmap: true, tile: [32,32],
      begin: { op: "tx_begin", revision, view, request: "1", tx_id: "1", expected: null,
        target: "vectors", kinds: 15, layer: [1,0], group: 0, step: 1,
        covered_box: ["496","368","528","400"] },
      pages: [{ node: node.node, page: 0, offset: ["0","0"], segment_hash: node.segment,
        origins: node.default_provenance, page_hash: node.pages[0] }]
    });
    const frames = [];
    for (let i=0; i<80; i++) {
      const { control: c, binary } = message;
      if (c.op === "need") {
        message = r.feed(c.ticket, data[c.kind]);
        assert.throws(() => r.feed(c.ticket, data[c.kind]), { code: 5 });
      } else {
        if (c.op === "frame") {
          assert.equal(c.sequence, String(frames.length));
          frames.push(binary);
        }
        if (c.op === "tx_commit") break;
        message = r.poll();
      }
    }
    assert.equal(message.control.op,"tx_commit");
    assert.equal(message.control.count,String(frames.length));
    assert.ok(frames.length > 0);
    for (const frame of frames) assert.equal(text(frame.slice(0,4)),"LLDB");
    assert.deepEqual(r.artifact("sidecar"),sidecar);
  } finally { r.close(); }
});

test("screening preserves skipped child assertions until full checking", async () => {
  const r = await createRuntime(module);
  const nested = source
    .replace("assert_width(A,1)", "assert_width(A,2)")
    .replace("@entry", '@cell(name="top",tech=T)\ndef top():\n    place(unit())\n@entry')
    .replace("def main():\n    place(unit())", "def main():\n    place(top())");
  try {
    r.record({ ...project, files: { "main.lyk": nested } });
    for (const level of ["auto", { depth: "0" }]) {
      const top = json(r.checkAll(level)).tops[0];
      assert.equal(top.summary.skipped_subcell_assertions, 1);
      assert.equal(top.instances.length, 0);
    }
    const full = json(r.checkWith("root:0", "full")).tops[0];
    assert.equal(full.summary.skipped_subcell_assertions, 0);
    assert.equal(full.summary.state_counts.violation, 1);
  } finally { r.close(); }
});

for (const factory of [createRuntime, createWorkerRuntime]) {
  test(factory.name + " records standalone GDS bytes with inventory, queries and memory-limit guard", async () => {
    const r = await factory(module);
    try {
      await r.record(project);
      const gdsBytes = await r.artifact("gds");
      const info = await r.recordGds(gdsBytes, { name: "unit.gds" });
      assert.equal(info.readonly_gds, true);
      assert.equal(info.gds_bytes, gdsBytes.byteLength);
      assert.ok(info.roots.length >= 1);
      assert.equal(info.sources.length, 0);
      assert.equal(info.warnings.length, 0);

      const manifest = json(await r.artifact("manifest"));
      assert.equal(manifest.source_kind, "external_gds");
      assert.equal(manifest.gds_file, "unit.gds");
      const evidence = json(await r.artifact("evidence"));
      assert.equal(evidence.eval_mode, "external_gds");
      const inv = json(await r.artifact("inventory"));
      assert.equal(inv.roots.length, info.roots.length);
      assert.ok(inv.structs.length >= 1);

      const { revision, view } = await r.state();
      const pick = await r.pick({
        revision, view, request: "1", group: 0, root: info.roots[0],
        window: ["-100000", "-100000", "100000", "100000"],
        layers: [[1, 0]], mode: "through", limit: 8, max_depth: 16,
        work: "1000000", path_scratch: "1048576",
      });
      assert.equal(pick.stage, "exact");
      assert.ok(pick.hits.length >= 1);
      const hit = pick.hits[0];
      const exact = await r.exact({ revision, view, request: "2", group: 0, node: hit.node, ordinal: hit.ordinal });
      assert.equal(exact.status, "ok");

      const src = await r.source({ revision, view, request: "3", group: 0, node: hit.node, ordinal: hit.ordinal, tier: "default" });
      assert.equal(src.status, "unavailable");

      await assert.rejects(async () => r.checkAll("full"), { code: 9 });
      await assert.rejects(async () => r.recordGds(new Uint8Array(32 * 1024 * 1024 + 1), { name: "huge.gds" }),
        e => e.code === "limit:memory" && e.diagnostic?.memory_limit === true && e.diagnostic?.suggest_desktop === true);
    } finally { await r.close(); }
  });
}

function gdsRec(kind, type, payload = new Uint8Array(0)) {
  const len = 4 + payload.byteLength;
  const out = new Uint8Array(len);
  out[0] = (len >>> 8) & 0xff;
  out[1] = len & 0xff;
  out[2] = kind;
  out[3] = type;
  out.set(payload, 4);
  return out;
}
function gdsU16(v) { return new Uint8Array([(v >>> 8) & 0xff, v & 0xff]); }
function gdsXy(coords) {
  const buf = new ArrayBuffer(coords.length * 4);
  const view = new DataView(buf);
  for (let i = 0; i < coords.length; i++) view.setInt32(i * 4, coords[i], false);
  return gdsRec(16, 3, new Uint8Array(buf));
}
function concatBytes(parts) {
  const total = parts.reduce((n, p) => n + p.byteLength, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) { out.set(p, off); off += p.byteLength; }
  return out;
}
function buildExternalBlobGds() {
  const ascii = s => new TextEncoder().encode(s);
  const propPayload = new Uint8Array(60000).fill(65);
  const bigPoly = [
    gdsRec(8, 0), gdsRec(13, 2, gdsU16(2)), gdsRec(14, 2, gdsU16(0)),
    gdsXy([10, 10, 70, 10, 70, 60, 10, 60, 10, 10]),
  ];
  // 5 * 60 KiB PROPATTR/PROPVALUE (> 256 KiB PAGE_SIZE) forces an external blob in the sidecar.
  for (let prop = 1; prop <= 5; prop++) {
    bigPoly.push(gdsRec(43, 2, gdsU16(prop)), gdsRec(44, 6, propPayload));
  }
  bigPoly.push(gdsRec(17, 0));

  const l1Rect = concatBytes([
    gdsRec(8, 0), gdsRec(13, 2, gdsU16(1)), gdsRec(14, 2, gdsU16(0)),
    gdsXy([0, 0, 120, 0, 120, 384, 0, 384, 0, 0]), gdsRec(17, 0),
  ]);
  const topText = concatBytes([
    gdsRec(12, 0), gdsRec(13, 2, gdsU16(1)), gdsRec(22, 2, gdsU16(0)),
    gdsRec(23, 1, gdsU16(5)),
    gdsRec(26, 1, gdsU16(0x8000)),
    gdsRec(27, 5, new Uint8Array([0x41, 0x20, 0, 0, 0, 0, 0, 0])), // 2.0 um
    gdsRec(28, 5, new Uint8Array([0x42, 0x5a, 0, 0, 0, 0, 0, 0])), // 90 deg
    gdsXy([30, 30]), gdsRec(25, 6, ascii("TOP_LBL\0")), gdsRec(17, 0),
  ]);
  const subCell = concatBytes([
    gdsRec(5, 2, new Uint8Array(24)), gdsRec(6, 6, ascii("SUB\0")),
    gdsRec(8, 0), gdsRec(13, 2, gdsU16(3)), gdsRec(14, 2, gdsU16(0)),
    gdsXy([0, 0, 16, 0, 16, 16, 0, 16, 0, 0]), gdsRec(17, 0),
    gdsRec(12, 0), gdsRec(13, 2, gdsU16(3)), gdsRec(22, 2, gdsU16(0)),
    gdsXy([4, 4]), gdsRec(25, 6, ascii("SUB_LBL\0")), gdsRec(17, 0),
    gdsRec(7, 0),
  ]);
  const arefSub = concatBytes([
    gdsRec(11, 0), gdsRec(18, 6, ascii("SUB\0")),
    gdsRec(19, 2, new Uint8Array([0, 2, 0, 1])),
    gdsXy([80, 20, 120, 20, 80, 40]), gdsRec(17, 0),
  ]);
  const topCell = concatBytes([
    gdsRec(5, 2, new Uint8Array(24)), gdsRec(6, 6, ascii("TOP\0")),
    l1Rect, ...bigPoly, topText, arefSub, gdsRec(7, 0),
  ]);
  return concatBytes([
    gdsRec(0, 2, gdsU16(600)), gdsRec(1, 2, new Uint8Array(24)), gdsRec(2, 6, ascii("EXT\0")),
    gdsRec(3, 5, new Uint8Array([
      0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0,
      0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b, 0x5a, 0x53,
    ])),
    subCell, topCell, gdsRec(4, 0),
  ]);
}

const rgbaLykSource = `from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = um
    grid = um
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=p.layer)
@cell(name="child", tech=T)
def child():
    place(box((0, 0), (20, 20)), layer=M1)
    place(pin("IN", layer=M1, shape=box((4, 4), (10, 10)), label_pos=(7, 7)))
    place(text((12, 12), "CHILD_TXT"), layer=M2)
@cell(name="top", tech=T)
def top():
    place(box((0, 0), (60, 192)), layer=M1)
    place(box((10, 10), (50, 50)), layer=M2)
    place(child(), x=80, y=10)
@entry(tech=T, dbu=um, grid=um)
def main():
    place(top())
`;

for (const factory of [createRuntime, createWorkerRuntime]) {
  test(factory.name + " streams unified renderRgba, filters, external GDS blobs, viewportTexts and cancelRgba", async () => {
    const r = await factory(module);
    try {
      // 1. .lyk workspace multi-layer RGBA composition + Display Filter + cell frames + viewportTexts
      await r.record({ entryFile: "main.lyk", files: { "main.lyk": rgbaLykSource } });
      const lykBands = [];
      const lykImg = new Uint8Array(128 * 192 * 4);
      const lykReq = {
        root: null, maxDepth: null, generation: "lyk-1", token: 1, attempt: 1,
        dbuPerPx: [1, 1], anchorDbu: [0, 0], anchorWorldPx: ["0", "0"],
        rectRelPx: [0, 0, 128, 192], ks: 1, precisionPx: 0,
        engineMode: "direct", stage: "center", styleRevision: 1,
        background: [10, 20, 30],
        passes: [
          { layers: [[1, 0]], fill: [200, 0, 0], frame: null, cross: null, text: null,
            pattern: [], dash: "", dashScale: false, width: 1, opacity: 1.0 },
          { layers: [[2, 0]], fill: [0, 200, 0], frame: null, cross: null, text: null,
            pattern: [], dash: "", dashScale: false, width: 1, opacity: 0.5 },
        ],
      };
      const lykSummary = await r.renderRgba(lykReq, patch => {
        assert.equal(patch.kind, "final");
        assert.equal(patch.codec, 0);
        assert.equal(patch.attempt, 1);
        const [x0, y0, x1, y1] = patch.rect;
        assert.equal(x0, 0);
        assert.equal(x1, 128);
        assert.equal(patch.data.byteLength, 128 * (y1 - y0) * 4);
        lykBands.push([y0, y1]);
        lykImg.set(patch.data, y0 * 128 * 4);
      });
      assert.deepEqual(lykBands, [[64, 128], [0, 64], [128, 192]]);
      assert.equal(lykSummary.cancelled, false);
      assert.equal(lykSummary.unsupported, false);
      assert.equal(lykSummary.activeEngine, "direct");
      assert.deepEqual(lykSummary.degradedLayers, []);
      assert.ok(lykSummary.elapsedMs >= 0);
      const px = (buf, w, x, y) => Array.from(buf.slice((y * w + x) * 4, (y * w + x) * 4 + 4));
      assert.deepEqual(px(lykImg, 128, 120, 180), [10, 20, 30, 128]); // untouched bg alpha=128
      assert.deepEqual(px(lykImg, 128, 5, 5), [200, 0, 0, 255]);     // M1 solid
      assert.deepEqual(px(lykImg, 128, 25, 25), [100, 100, 0, 255]); // M2 50% over M1
      assert.deepEqual(px(lykImg, 128, 86, 16), [200, 0, 0, 255]);   // child pin+shape

      // Display Filter: cells="frame" + cellFrames replaces child interior with frame stroke
      const frameImg = new Uint8Array(128 * 64 * 4);
      await r.renderRgba({
        ...lykReq, token: 2, rectRelPx: [0, 0, 128, 64],
        objectFilter: { shapes: true, text: true, pins: true, cells: "frame", externalGds: "full" },
        cellFrames: { cellStroke: [9, 222, 44], extStroke: [180, 83, 9], visibleLayers: [[1, 0]] },
      }, patch => { frameImg.set(patch.data, patch.rect[1] * 128 * 4); });
      assert.deepEqual(px(frameImg, 128, 86, 16), [10, 20, 30, 128]);
      assert.deepEqual(px(frameImg, 128, 80, 10), [9, 222, 44, 255]);

      // viewportTexts on .lyk: pins=false filters out pin label "IN", keeping "CHILD_TXT"
      const lykTextsAll = await r.viewportTexts({
        root: null, maxDepth: null, window: ["-10", "-10", "200", "200"],
        layers: [[1, 0], [2, 0]], limit: 100,
      });
      assert.equal(lykTextsAll.truncated, false);
      assert.ok(lykTextsAll.items.some(it => it.text === "IN"));
      assert.ok(lykTextsAll.items.some(it => it.text === "CHILD_TXT"));
      const lykTextsNoPins = await r.viewportTexts({
        root: null, maxDepth: null, window: ["-10", "-10", "200", "200"],
        layers: [[1, 0], [2, 0]],
        objectFilter: { shapes: true, text: true, pins: false, cells: "full", externalGds: "full" },
        limit: 100,
      });
      assert.ok(!lykTextsNoPins.items.some(it => it.text === "IN"));
      assert.ok(lykTextsNoPins.items.some(it => it.text === "CHILD_TXT"));

      // 2. Standalone GDS with external blob >= 128 KiB + styled TEXT + AREF + mid-frame cancel
      const gdsBytes = buildExternalBlobGds();
      assert.ok(gdsBytes.byteLength > 130_000);
      await r.recordGds(gdsBytes, { name: "blob.gds" });
      const gdsImg = new Uint8Array(140 * 384 * 4);
      const gdsReq = {
        root: null, maxDepth: null, generation: "gds-1", token: 10, attempt: 1,
        dbuPerPx: [1, 1], anchorDbu: [0, 0], anchorWorldPx: ["0", "0"],
        rectRelPx: [0, 0, 140, 384], ks: 1, precisionPx: 0,
        engineMode: "direct", stage: "center", styleRevision: 1,
        background: [15, 25, 35],
        passes: [
          { layers: [[1, 0]], fill: [180, 0, 0], frame: null, cross: null, text: null,
            pattern: [], dash: "", dashScale: false, width: 1, opacity: 1.0 },
          { layers: [[2, 0]], fill: [0, 180, 0], frame: null, cross: null, text: null,
            pattern: [], dash: "", dashScale: false, width: 1, opacity: 0.5 },
          { layers: [[3, 0]], fill: [0, 0, 210], frame: null, cross: null, text: null,
            pattern: [], dash: "", dashScale: false, width: 1, opacity: 1.0 },
        ],
      };
      const gdsSummary = await r.renderRgba(gdsReq, patch => {
        gdsImg.set(patch.data, patch.rect[1] * 140 * 4);
      });
      assert.equal(gdsSummary.cancelled, false);
      assert.deepEqual(px(gdsImg, 140, 40, 30), [90, 90, 0, 255]); // external blob >= 128 KiB rendered!
      assert.deepEqual(px(gdsImg, 140, 88, 28), [0, 0, 210, 255]); // AREF child rendered!

      // viewportTexts Desktop schema check on standalone GDS
      const gdsTexts = await r.viewportTexts({
        root: null, maxDepth: null, window: ["-10", "-10", "200", "200"],
        layers: [[1, 0], [3, 0]], limit: 100,
      });
      assert.equal(gdsTexts.truncated, false);
      assert.equal(gdsTexts.items.length, 3); // TOP_LBL + 2x1 AREF SUB_LBL
      const topLbl = gdsTexts.items.find(it => it.text === "TOP_LBL");
      assert.ok(topLbl && Array.isArray(topLbl.m) && topLbl.m.length === 6);
      assert.equal(topLbl.attrs.reflect, true);
      assert.equal(topLbl.attrs.presentation, 5);
      assert.equal(topLbl.attrs.angle, 90);
      assert.equal(topLbl.attrs.mag, 2);
      const arefLbl = gdsTexts.items.find(it => it.path.length === 1 && it.path[0].col === 1);
      assert.equal(arefLbl.path[0].kind, "AREF");
      assert.equal(arefLbl.path[0].place_seq, null);
      assert.equal(arefLbl.path[0].flatten_copy, null);
      assert.equal(arefLbl.path[0].row, 0);

      // 3. Mid-frame cancellation (6 bands of 64 rows = 384px)
      let cancelPatches = 0;
      const cancelSummary = factory === createWorkerRuntime
        ? await r.renderRgba({ ...gdsReq, token: 77 }, () => {
            cancelPatches++;
            if (cancelPatches === 1) r.cancelRgba(77);
          })
        : r.renderRgba({ ...gdsReq, token: 77 }, () => { cancelPatches++; }, () => cancelPatches >= 1);
      assert.equal(cancelSummary.cancelled, true);
      assert.ok(cancelPatches >= 1 && cancelPatches < 6, `expected early abort, got ${cancelPatches}/6 bands`);

      // Follow-up render after cancel completes cleanly
      let afterPatches = 0;
      const afterSummary = await r.renderRgba({ ...gdsReq, token: 78, rectRelPx: [0, 0, 140, 128] }, () => {
        afterPatches++;
      });
      assert.equal(afterSummary.cancelled, false);
      assert.equal(afterPatches, 2);

      // Invalidate releases cached scene + all budget charges
      await r.request({ op: "invalidate" });
      const { control: stats } = await r.request({ op: "stats" });
      for (const k of ["pinned", "decoded", "scratch", "transfer", "display"]) {
        assert.equal(stats[k], "0");
      }
    } finally { await r.close(); }
  });
}

test("allowMissingNetlists tolerates missing netlists in viewer preview while guarding GDS export and preserving strict default", async t => {
  const nlSource = `from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="ota", tech=T)
def ota():
    place(box((0, 0), (4, 4)), layer=M1)
    assert_width(M1, 2)
@entry(tech=T, dbu=nm, grid=nm, netlists={"sch": "ota.sp"})
def main():
    place(ota(), subckt=netlist("sch").subckts["ota"])
`;
  const r = await createRuntime(module);
  t.after(() => r.close());
  // Default (strict) rejects missing netlist with E14-1.
  assert.throws(
    () => r.record({ entryFile: "main.lyk", files: { "main.lyk": nlSource } }),
    e => e.code === "E14-1"
  );
  // Viewer-mode tolerance renders geometry, reports missing_netlists, runs check(), and refuses GDS export.
  const info = r.record({
    entryFile: "main.lyk",
    files: { "main.lyk": nlSource },
    allowMissingNetlists: true,
  });
  assert.deepEqual(info.missing_netlists, [{ name: "sch", declared_path: "ota.sp" }]);
  assert.throws(() => r.artifact("gds"), e => e.code === "E14-1");
  const report = json(r.check());
  assert.equal(report.completed, true);
  assert.equal(report.tops[0].summary.state_counts.violation, 0);
  assert.equal(report.tops[0].summary.state_counts.satisfied, 1);
});
