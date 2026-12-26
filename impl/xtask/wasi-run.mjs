// Runs a wasm32-wasip1 program, a test binary in practice, under the WASI of Node itself: no npm
// package (impl/README.md "32-bit tests"). `cargo xtask ci` makes it the runner of that target,
// so `cargo test --target wasm32-wasip1` works unchanged.
//
//   node wasi-run.mjs PROGRAM.wasm [ARGS...]
//
// The repository root is open to the program as /repo (laylark-testkit `repo_path`). The program
// sees only the environment variables whose names start with LAYLARK_ or RUST_. A trap, which is
// how a panic ends on wasm, exits with 101 like a failed native test binary.

import { readFile } from "node:fs/promises";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { WASI } from "node:wasi";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..", "..");
const [program, ...args] = process.argv.slice(2);
if (!program) {
  console.error("usage: node wasi-run.mjs PROGRAM.wasm [ARGS...]");
  process.exit(2);
}

const env = Object.fromEntries(
  Object.entries(process.env).filter(([k]) => k.startsWith("LAYLARK_") || k.startsWith("RUST_")),
);
const wasi = new WASI({
  version: "preview1",
  args: [path.basename(program), ...args],
  env,
  preopens: { "/repo": repo },
  returnOnExit: true,
});

let code;
try {
  const module = await WebAssembly.compile(await readFile(program));
  const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
  code = wasi.start(instance);
} catch (e) {
  console.error(`wasi-run: ${path.basename(program)} stopped: ${e && e.message ? e.message : e}`);
  code = 101;
}
// Not process.exit: on Windows it can end Node while writes to a piped stdout are still
// pending, which loses output and trips a libuv assertion (exit code 127).
process.exitCode = code ?? 0;
