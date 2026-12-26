#!/usr/bin/env node
// Pack @laylark/runtime (with remapped laylark_wasm.wasm) and @laylark/viewer
// into publishable npm tarballs and smoke-test both extracted packages end-to-end.
//
// Usage:
//   node scripts/pack_npm.mjs [--wasm PATH] [--out DIR] [--version VER]

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync, gzipSync } from "node:zlib";

const USAGE = "usage: node scripts/pack_npm.mjs [--wasm PATH] [--out DIR] [--version VER]";
const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const WASM_MAGIC = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);

// Same fail-closed host path / privacy rules as site/scripts/viewer_stage.py.
const LEAK_RE =
  /[a-z]:\/(?!\/)|\/(?:users|home|repositories|[a-z0-9_-]*worktree|\.cargo)\/|(?<!\/single_cell)(?<!\/single_cell\/tech)\/root\//;

function parseArgs(argv) {
  let wasm = null;
  let out = join(REPO, "dist", "npm");
  let version = null;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      console.log(USAGE);
      process.exit(0);
    } else if (arg === "--wasm" && i + 1 < argv.length) {
      const value = argv[++i].trim();
      if (!value) {
        console.error(`--wasm requires a non-empty path\n${USAGE}`);
        process.exit(2);
      }
      wasm = resolve(value);
    } else if (arg === "--out" && i + 1 < argv.length) {
      const value = argv[++i].trim();
      if (!value) {
        console.error(`--out requires a non-empty path\n${USAGE}`);
        process.exit(2);
      }
      out = resolve(value);
    } else if (arg === "--version" && i + 1 < argv.length) {
      const value = argv[++i].trim();
      if (!value) {
        console.error(`--version requires a non-empty value\n${USAGE}`);
        process.exit(2);
      }
      version = value;
    } else {
      console.error(USAGE);
      process.exit(2);
    }
  }
  return { wasm, out, version };
}

function normalizeWasmBytes(data) {
  const out = Buffer.allocUnsafe(data.length);
  for (let i = 0; i < data.length; i++) {
    let b = data[i];
    if (b === 0x5c) {
      b = 0x2f;
    } else if (b >= 0x41 && b <= 0x5a) {
      b |= 0x20;
    }
    out[i] = b;
  }
  return out;
}

function normalizePrefixBytes(p) {
  if (!p) return null;
  const posix = p.replaceAll("\\", "/").replace(/\/+$/, "");
  if (!posix || /^[a-zA-Z]:$/.test(posix)) return null;
  return normalizeWasmBytes(Buffer.from(`${posix}/`, "utf8"));
}

function tryRealpath(p) {
  try {
    if (existsSync(p)) return realpathSync.native(p);
  } catch {
    // Ignore permission or broken-symlink errors when probing optional realpaths.
  }
  return null;
}

function expandLocalVariants(p) {
  const resolved = resolve(p);
  const variants = [resolved];
  const real = tryRealpath(resolved);
  if (real && !variants.includes(real)) variants.push(real);
  return variants;
}

function expandScanRoots(raw) {
  if (!raw) return [];
  const out = [];
  const pushUnique = (value) => {
    if (value && !out.includes(value)) out.push(value);
  };
  if (raw.startsWith("/")) {
    // Preserve rooted POSIX prefixes when inspecting cross-built Wasm on Windows.
    pushUnique(raw);
    if (process.platform !== "win32") pushUnique(tryRealpath(raw));
    return out;
  }
  if (isAbsolute(raw)) {
    pushUnique(raw);
    const resolved = resolve(raw);
    pushUnique(resolved);
    pushUnique(tryRealpath(resolved));
    return out;
  }
  for (const resolved of [resolve(raw), resolve(REPO, raw)]) {
    pushUnique(resolved);
    pushUnique(tryRealpath(resolved));
  }
  return out;
}

function buildRemappedWasm() {
  const implDir = join(REPO, "impl");
  const env = { ...process.env };
  // Never leak host linker flags (e.g. -fuse-ld=bfd) into wasm32-unknown-unknown.
  delete env.RUSTFLAGS;
  if (env.CARGO_HOME) env.CARGO_HOME = resolve(env.CARGO_HOME);
  if (env.CARGO_TARGET_DIR) env.CARGO_TARGET_DIR = resolve(env.CARGO_TARGET_DIR);
  const metaJson = execFileSync(
    "cargo",
    ["metadata", "--manifest-path", join(implDir, "Cargo.toml"), "--format-version", "1", "--no-deps"],
    { cwd: REPO, env, encoding: "utf8" },
  );
  const targetDir = resolve(JSON.parse(metaJson).target_directory);
  const home = homedir();
  const cargoHome = env.CARGO_HOME || join(home, ".cargo");
  // rustc applies --remap-path-prefix last-match-wins, so sort shorter/general prefixes first.
  const remapMap = new Map();
  for (const [root, alias] of [
    [home, "/user"],
    [cargoHome, "/cargo"],
    [REPO, "/src"],
    [targetDir, "/target"],
  ]) {
    if (!root) continue;
    for (const variant of expandLocalVariants(root)) {
      if (dirname(variant) === variant) continue;
      remapMap.set(variant, alias);
    }
  }
  const remaps = [...remapMap.entries()]
    .sort((a, b) => a[0].length - b[0].length)
    .map(([src, alias]) => `--remap-path-prefix=${src}=${alias}`);
  env.CARGO_ENCODED_RUSTFLAGS = remaps.join("\x1f");
  console.log("Building remapped laylark_wasm.wasm...");
  execFileSync(
    "cargo",
    [
      "build",
      "--manifest-path",
      join(implDir, "Cargo.toml"),
      "--locked",
      "--profile",
      "wasm",
      "--target",
      "wasm32-unknown-unknown",
      "-p",
      "laylark-wasm",
    ],
    { cwd: REPO, env, stdio: "inherit" },
  );
  return join(targetDir, "wasm32-unknown-unknown", "wasm", "laylark_wasm.wasm");
}

function readPublicWasm(wasmPath) {
  if (!existsSync(wasmPath)) {
    throw new Error(`Wasm module not found: ${wasmPath}`);
  }
  const data = readFileSync(wasmPath);
  if (data.length < WASM_MAGIC.length || !data.subarray(0, 8).equals(WASM_MAGIC)) {
    throw new Error(`Invalid Wasm module header: ${wasmPath}`);
  }
  // Normalize raw bytes in place (\ -> / and ASCII A-Z -> a-z) to match viewer_stage.py verbatim.
  const normalizedBuf = normalizeWasmBytes(data);
  const normalizedLatin1 = normalizedBuf.toString("latin1");
  const rawRoots = [
    REPO,
    homedir(),
    process.env.HOME,
    process.env.USERPROFILE,
    process.env.CARGO_HOME,
    process.env.CARGO_TARGET_DIR,
  ];
  const prefixMap = new Map();
  for (const raw of rawRoots) {
    for (const root of expandScanRoots(raw)) {
      const prefixBuf = normalizePrefixBytes(root);
      if (prefixBuf) prefixMap.set(prefixBuf.toString("latin1"), prefixBuf);
    }
  }
  const match = LEAK_RE.exec(normalizedLatin1);
  const prefixHit = [...prefixMap.values()].find((prefixBuf) => normalizedBuf.includes(prefixBuf));
  if (match || prefixHit) {
    throw new Error(
      "Wasm contains a host path or private prefix. Rebuild with --remap-path-prefix " +
        "(see site/README.md or omit --wasm to let pack_npm.mjs build a clean module).",
    );
  }
  return data;
}

function findLicenseFile() {
  for (const rel of ["LICENSE", "impl/LICENSE-MIT"]) {
    const full = join(REPO, rel);
    if (existsSync(full)) return full;
  }
  throw new Error("Could not locate MIT LICENSE file in repository");
}

function runNpmPack(cwd, outDir) {
  const execDir = dirname(process.execPath);
  const npmCliCandidates = [
    join(execDir, "node_modules", "npm", "bin", "npm-cli.js"),
    join(execDir, "..", "lib", "node_modules", "npm", "bin", "npm-cli.js"),
  ];
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.toLowerCase() === "npm_config_pack_destination") delete env[key];
  }
  env.npm_config_pack_destination = outDir;
  const npmCli = npmCliCandidates.find((p) => existsSync(p));
  if (npmCli) {
    return execFileSync(process.execPath, [npmCli, "pack"], {
      cwd,
      env,
      encoding: "utf8",
    });
  }
  return execFileSync(process.platform === "win32" ? "npm.cmd" : "npm", ["pack"], {
    cwd,
    env,
    encoding: "utf8",
    shell: process.platform === "win32",
  });
}

function stageAndPack({ name, srcDir, stageDir, outDir, licensePath, wasmBytes = null, expectedVersion }) {
  const pkgPath = join(srcDir, "package.json");
  const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
  if (pkg.name !== name) {
    throw new Error(`${pkgPath}: expected package name ${name}, got ${pkg.name}`);
  }
  if (pkg.private) {
    throw new Error(`${pkgPath}: refusing to pack private package`);
  }
  if (expectedVersion != null && pkg.version !== expectedVersion) {
    throw new Error(`${pkgPath}: version ${pkg.version} does not match --version ${expectedVersion}`);
  }

  mkdirSync(stageDir, { recursive: true });
  for (const entry of readdirSync(srcDir, { withFileTypes: true })) {
    if (!entry.isFile()) continue;
    if (entry.name.endsWith(".js") || entry.name.endsWith(".d.ts") || entry.name === "README.md" || entry.name === "package.json") {
      copyFileSync(join(srcDir, entry.name), join(stageDir, entry.name));
    }
  }
  copyFileSync(licensePath, join(stageDir, "LICENSE"));
  if (wasmBytes) {
    writeFileSync(join(stageDir, "laylark_wasm.wasm"), wasmBytes);
  }

  runNpmPack(stageDir, outDir);
  const slug = name.replace(/^@/, "").replace("/", "-");
  const tgzName = `${slug}-${pkg.version}.tgz`;
  const tgzPath = join(outDir, tgzName);
  if (!existsSync(tgzPath)) {
    throw new Error(`Expected tarball not produced: ${tgzPath}`);
  }
  return { pkg, tgzName, tgzPath };
}

function extractTarGz(tgzPath, destDir) {
  const tar = gunzipSync(readFileSync(tgzPath));
  const entries = [];
  let offset = 0;
  let paxPath = null;
  let gnuLongName = null;

  const readCString = (buf, start, len) => {
    const slice = buf.subarray(start, start + len);
    const nul = slice.indexOf(0);
    return slice.subarray(0, nul === -1 ? slice.length : nul).toString("utf8");
  };

  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((b) => b === 0)) break;
    const rawName = readCString(header, 0, 100);
    const sizeText = readCString(header, 124, 12).trim();
    const size = sizeText ? parseInt(sizeText, 8) : 0;
    const typeFlag = String.fromCharCode(header[156] || 0x30);
    const prefix = readCString(header, 345, 155);
    offset += 512;
    const body = tar.subarray(offset, offset + size);
    offset += Math.ceil(size / 512) * 512;

    if (typeFlag === "x") {
      const text = body.toString("utf8");
      for (const line of text.split("\n")) {
        const eq = line.indexOf("=");
        const sp = line.indexOf(" ");
        if (sp > 0 && eq > sp && line.slice(sp + 1, eq) === "path") {
          paxPath = line.slice(eq + 1);
        }
      }
      continue;
    }
    if (typeFlag === "L") {
      gnuLongName = body.toString("utf8").replace(/\0+$/, "");
      continue;
    }

    const fullName = (paxPath ?? gnuLongName ?? (prefix ? `${prefix}/${rawName}` : rawName)).replace(/^\.\//, "");
    paxPath = null;
    gnuLongName = null;
    if (!fullName || typeFlag === "g") continue;
    entries.push(fullName);

    const rel = fullName.replace(/^package\//, "");
    if (!rel || rel.includes("..") || rel.startsWith("/")) {
      throw new Error(`Unsafe tar entry in ${tgzPath}: ${fullName}`);
    }
    const target = join(destDir, rel);
    if (typeFlag === "5") {
      mkdirSync(target, { recursive: true });
    } else if (typeFlag === "0" || typeFlag === "\0") {
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, body);
    }
  }
  return entries;
}

function smokeTestTarballs(tmpRoot, runtimeTgz, viewerTgz, version) {
  const smokeDir = join(tmpRoot, "smoke");
  const runtimeDir = join(smokeDir, "node_modules", "@laylark", "runtime");
  const viewerDir = join(smokeDir, "node_modules", "@laylark", "viewer");
  mkdirSync(runtimeDir, { recursive: true });
  mkdirSync(viewerDir, { recursive: true });

  const runtimeEntries = extractTarGz(runtimeTgz, runtimeDir);
  const viewerEntries = extractTarGz(viewerTgz, viewerDir);

  const expectedRuntimeEntries = [
    "package/LICENSE",
    "package/README.md",
    "package/abi.js",
    "package/client.js",
    "package/index.d.ts",
    "package/index.js",
    "package/laylark_wasm.wasm",
    "package/package.json",
    "package/worker.d.ts",
    "package/worker.js",
  ];
  assert.deepEqual(
    [...runtimeEntries].sort(),
    [...expectedRuntimeEntries].sort(),
    "@laylark/runtime tarball entry list mismatch",
  );

  const expectedViewerEntries = [
    "package/LICENSE",
    "package/README.md",
    "package/embed.d.ts",
    "package/embed.js",
    "package/index.d.ts",
    "package/index.js",
    "package/package.json",
  ];
  assert.deepEqual(
    [...viewerEntries].sort(),
    [...expectedViewerEntries].sort(),
    "@laylark/viewer tarball entry list mismatch",
  );

  writeFileSync(
    join(smokeDir, "package.json"),
    JSON.stringify({ name: "laylark-npm-smoke", private: true, type: "module" }, null, 2) + "\n",
  );
  const smokeScript = join(smokeDir, "smoke.mjs");
  writeFileSync(
    smokeScript,
    `import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { createRuntime, createWorkerRuntime } from "@laylark/runtime";
import { mount, embedURL } from "@laylark/viewer";
import { mount as mountEmbed, embedURL as embedURLEmbed } from "@laylark/viewer/embed";

const req = createRequire(import.meta.url);
const runtimePkg = req("@laylark/runtime/package.json");
const viewerPkg = req("@laylark/viewer/package.json");
assert.equal(runtimePkg.version, ${JSON.stringify(version)});
assert.equal(viewerPkg.version, ${JSON.stringify(version)});

const wasmPath = req.resolve("@laylark/runtime/wasm");
const wasmBytes = readFileSync(wasmPath);
assert.ok(wasmBytes.subarray(0, 8).equals(Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00])));

const source = \`from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="box_cell", tech=T)
def box_cell():
    place(box((0, 0), (2, 1)), layer=M1)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(box_cell())
\`;

const project = { entryFile: "main.lyk", files: { "main.lyk": source } };
const runtime = await createRuntime(wasmBytes);
try {
  const loaded = runtime.load(project);
  assert.equal(loaded.warnings.length, 0);
  assert.ok(loaded.modules.length > 0);
  const recorded = runtime.record(project);
  assert.equal(recorded.warnings.length, 0);
  assert.ok(recorded.roots.length > 0);
  const gds = runtime.artifact("gds");
  assert.ok(gds instanceof Uint8Array && gds.length >= 20, "expected non-empty GDSII stream");
  // GDSII HEADER record (0x0006, 0x0002) and trailing ENDLIB record (0x0004, 0x0400).
  assert.deepEqual([...gds.subarray(0, 4)], [0x00, 0x06, 0x00, 0x02]);
  assert.deepEqual([...gds.subarray(gds.length - 4)], [0x00, 0x04, 0x04, 0x00]);
} finally {
  runtime.close();
}

const worker = await createWorkerRuntime(wasmBytes);
try {
  const loaded = await worker.load(project);
  assert.equal(loaded.warnings.length, 0);
  assert.ok(loaded.modules.length > 0);
} finally {
  await worker.close();
}

assert.equal(typeof mount, "function");
assert.equal(typeof embedURL, "function");
assert.equal(mount, mountEmbed);
assert.equal(embedURL, embedURLEmbed);
const url = embedURL("https://viewer.example.com/app?shell=native#frag", "https://host.example.com");
assert.equal(url.searchParams.get("embed"), "1");
assert.equal(url.searchParams.get("origin"), "https://host.example.com");
assert.equal(url.searchParams.get("shell"), null);
assert.equal(url.hash, "");
console.log("Smoke test passed: @laylark/runtime (sync + worker eval + valid GDS) and @laylark/viewer (mount + embedURL)");
`,
  );

  execFileSync(process.execPath, [smokeScript], { cwd: smokeDir, stdio: "inherit" });
}

function main() {
  const { wasm, out, version } = parseArgs(process.argv.slice(2));
  const runtimePkgRaw = JSON.parse(readFileSync(join(REPO, "packages", "runtime", "package.json"), "utf8"));
  const viewerPkgRaw = JSON.parse(readFileSync(join(REPO, "packages", "viewer", "package.json"), "utf8"));
  if (runtimePkgRaw.version !== viewerPkgRaw.version) {
    throw new Error(
      `Package version mismatch: runtime=${runtimePkgRaw.version}, viewer=${viewerPkgRaw.version}`,
    );
  }
  const targetVersion = version ?? runtimePkgRaw.version;
  const wasmPath = wasm ?? buildRemappedWasm();
  const wasmBytes = readPublicWasm(wasmPath);
  const licensePath = findLicenseFile();

  mkdirSync(out, { recursive: true });
  const tmpRoot = mkdtempSync(join(tmpdir(), "laylark-npm-pack-"));
  try {
    const runtime = stageAndPack({
      name: "@laylark/runtime",
      srcDir: join(REPO, "packages", "runtime"),
      stageDir: join(tmpRoot, "stage-runtime"),
      outDir: out,
      licensePath,
      wasmBytes,
      expectedVersion: targetVersion,
    });
    const viewer = stageAndPack({
      name: "@laylark/viewer",
      srcDir: join(REPO, "packages", "viewer"),
      stageDir: join(tmpRoot, "stage-viewer"),
      outDir: out,
      licensePath,
      expectedVersion: targetVersion,
    });

    smokeTestTarballs(tmpRoot, runtime.tgzPath, viewer.tgzPath, targetVersion);

    const wasmGzip = gzipSync(wasmBytes, { level: 9 }).length;
    console.log(
      `Packed ${runtime.tgzName} (${readFileSync(runtime.tgzPath).length} B; wasm ${wasmBytes.length} B / ${wasmGzip} B gzip)`,
    );
    console.log(`Packed ${viewer.tgzName} (${readFileSync(viewer.tgzPath).length} B)`);
    console.log(`Output directory: ${out}`);
  } finally {
    rmSync(tmpRoot, { recursive: true, force: true });
  }
}

main();
