# Laylark toolchain (`impl/`)

The Rust implementation of the Laylark toolchain: one Cargo workspace. The specification, the
Python reference prototype, the conformance suite and the design documents live elsewhere in
this repository and are read by relative path: `../docs/spec/`, `../prototype/`,
`../conformance/`, `../docs/design/` (in particular `toolchain.md`, `work-breakdown.md`,
`eval-record.md`).

## Workspace layout

```text
impl/
  Cargo.toml, Cargo.lock     the workspace: members, shared dependencies, lints
  clippy.toml, rustfmt.toml  lint bans and formatting for every crate
  deny.toml                  license allow list, banned crates, allowed sources (cargo-deny)
  .cargo/config.toml         the `cargo xtask` alias
  crates/laylark-*/          the crates, one directory each
  bindings/laylark-wasm/     the WebAssembly binding
  interfaces/                the interface documents I-00 ... (index in interfaces/README.md)
  xtask/                     the CI command and wasi-run.mjs, the Node runner for wasm32-wasip1
```

The root files belong to work package W01; every crate directory belongs to one work package
(`docs/design/work-breakdown.md` section 1). A package that needs a third-party crate adds its
one line to `[workspace.dependencies]` in its own PR; `Cargo.lock` is regenerated after a
rebase, never merged by hand.

## Crates

| Layer | Crate | Role | Package | Interface |
| --- | --- | --- | --- | --- |
| L0 diagnostics | `laylark-diag` | diagnostics model, error code registry, text and JSON rendering | W01 | I-00 |
| L1 host interface | `laylark-host` | the host interface every input comes through; in-memory and overlay hosts | W01 | I-01 |
| L2 base | `laylark-num` | exact numbers: `i64` fast path, big integers, reduced rationals | W02 | I-02 |
| | `laylark-geom` | exact geometry kernel | W03 | I-04 |
| | `laylark-gds` | GDS record model, streaming reader, per-structure writer | W04 | I-03 |
| | `laylark-compare` | the one GDS comparator: record, geometry and flat equivalence | W06 | |
| | `laylark-syntax` | lossless front end: lexer, CST, AST, chapter 1 whitelist, name resolution | W14 | I-09 |
| | `laylark-evidence` | appendix E JSON formats and the E.1 encoding helpers | W05 | I-05 |
| | `laylark-record` | evaluation record: segments, content-addressed store, generation graph | W25 | I-06 |
| L3 layout model | `laylark-layout` | layout model independent of language values | W11 | I-08 |
| L4 language | `laylark-eval` | the interpreter | W15 | I-10a, I-10 |
| | `laylark-check` | the checker: connectivity, assertions, waivers, check report | W21 | I-13 |
| | `laylark-netlist` | SPICE/CDL and Spectre adapters, the netlist view | W12 | I-11 |
| L5 tools | `laylark-fmt` | formatter | W18 | |
| | `laylark-edit` | write-back: edits as minimal text changes | W18 | |
| | `laylark-view` | queries over an evaluation record, display block decoding | W16 | |
| | `laylark-import` | import: GDS in, Laylark source package out | W24 | I-12 |
| | `laylark-raster` | bit-plane rasterization, pixel for pixel with the JS reference | W26 | |
| | `laylark-conformance` | runner of the conformance suite in `../conformance/` | W07 | |
| L6 applications | `laylark-cli` | the `laylark` command; registers the tools' subcommands | W13 | I-14 |
| | `laylark-lsp` | language server | W19 | |
| | [`laylark-render`](crates/laylark-render/README.md) | headless PNG and SVG image export | | I-14 |
| | `laylark-serve` | local service behind `laylark view` (loopback only) | W20 | |
| | `laylark-host-fs` | the host interface on the native file system | W13 | |
| | `laylark-wasm` (`bindings/`) | WebAssembly binding: `extern "C"` functions, JSON in and out | W17 | |
| development | `laylark-testkit` | test helpers (dev-dependency only), see below | W01 | |
| | `xtask` | the CI command | W01 | |

Every crate is an empty skeleton until its package fills it. Each package keeps the spec
issues it finds in `crates/<name>/ISSUES.md` and reports them to the project manager; nobody
edits `../docs/spec/` from here.

## Layers and dependency rules

Dependencies only go down (`toolchain.md` 2.1). `cargo xtask ci` checks these on the graph of
normal and build dependencies for every target; dev-dependencies are free.

1. A crate depends on crates of its own layer or below.
2. `laylark-check` depends on L0 to L2 and `laylark-netlist` only, never on the interpreter or
   the layout model: it is an independent checker (spec 17.5.1).
3. `laylark-host-fs` is for the applications (L6) only.
4. `laylark-testkit` and `xtask` are never a normal or build dependency.
5. The **pure** crates (L0 to L5 except `laylark-conformance`, and the WebAssembly binding)
   build for `wasm32-unknown-unknown` and run their tests on 32 bits. They read nothing but
   what the host interface hands them: no files, clocks, environment, threads, processes,
   network or standard streams (clippy bans the calls), and their dependency trees hold no
   HTTP or TLS crate, no async runtime or thread pool, no clock or randomness crate, and no
   `wasm-bindgen`/`js-sys`/`web-sys` (list in `xtask/src/deps.rs`). Parallelism lives in the
   applications, which run independent generations side by side.
6. The **base and language** crates (L0 to L4) are the strict ones: `#![forbid(unsafe_code)]`
   in `lib.rs`, no `clippy.toml` of their own, and no `allow`/`expect` of the float, type,
   method or macro bans or of `unsafe_code`. One exception: a build script (`build.rs`) runs on
   the build machine, not in the core, and may allow `disallowed_methods` and
   `disallowed_macros` to read its inputs and write to `OUT_DIR` (`laylark-diag` generates its
   code registry this way).

The layer of each crate is recorded in `xtask/src/crates.rs`, which must agree with the
`members` of `Cargo.toml`.

## CI: `cargo xtask ci`

CI is one local command, run from `impl/`; there is no hosted workflow yet. It runs every check
below, keeps going after a failure (`--fail-fast` stops at the first), prints a summary, and
exits 0 only when every check passed. All cargo calls use `--locked`.

```sh
cargo xtask ci                      # everything
cargo xtask ci --only lint,test     # some checks
cargo xtask ci --skip doc
cargo xtask test32                  # one check
```

| Check | What it does |
| --- | --- |
| `fmt` | `cargo fmt --all --check` |
| `rules` | crate rules clippy cannot see (see "Layers" rule 6); lists the crates that lift the float ban |
| `deps` | the layer rules and the bans of the pure crates, on `cargo tree` |
| `licenses` | `cargo deny check licenses bans sources`: the license allow list, no HTTP client or TLS anywhere, crates.io only |
| `lint` | `cargo clippy --workspace --all-targets -- -D warnings` with the bans of `clippy.toml` |
| `test` | native tests of the whole workspace, recording bytes for `equality` |
| `wasm` | the pure crates build for `wasm32-unknown-unknown` |
| `test32` | the pure crates' tests on `wasm32-wasip1` under Node, recording bytes for `equality` |
| `equality` | the bytes recorded by `test` and `test32` are the same, file by file |
| `doc` | `cargo doc --workspace --no-deps` with warnings as errors |

What it needs besides the toolchain: `cargo install --locked cargo-deny` (0.22.3 when this was
written) and Node 22 or later, tested with 24 (only its built-in `node:wasi`; no npm package).
The advisories check of cargo-deny is not run, because it downloads the advisory database.

## Toolchain

Every check runs on Rust **1.97.1**, the constant `RUST` in `xtask/src/cmd.rs`; the crates
declare `rust-version = "1.97"` and edition 2024. xtask runs every tool with
`RUSTUP_TOOLCHAIN=1.97.1-<host>`, where `<host>` is the host of the toolchain that started it,
and refuses another Rust version. There is deliberately no `rust-toolchain.toml`: rustup
completes a bare version with its *default host*, and on a Windows machine whose default host
is MSVC but which works with the GNU toolchain (no MSVC linker installed) that names a toolchain
that cannot link. xtask never lets rustup download anything (`RUSTUP_AUTO_INSTALL=0`). When the
toolchain, a component or a target is missing, or the toolchain is not Rust 1.97.1, it stops
and prints the command that installs the right one:

```sh
rustup toolchain install 1.97.1-<host> --profile minimal --component rustfmt,clippy --target wasm32-unknown-unknown,wasm32-wasip1
```

**`cargo xtask ci` is the reference.** Without a `rust-toolchain.toml`, a plain `cargo build`,
`cargo test` or `cargo clippy` in `impl/` runs on rustup's default toolchain, usually the
latest stable, not 1.97.1. That is fine for a quick try, but a result that disagrees with
`cargo xtask ci` does not count. To run one cargo command on the pinned toolchain, name it:
`cargo +1.97.1-<host> test -p laylark-host`.

## 32-bit tests and the native/WebAssembly comparison

The toolchain promises the same bytes from the native and the WebAssembly builds
(`toolchain.md` 1, 11), and `usize` is 32 bits on `wasm32`. Both are tested without a 32-bit
native linker:

- **32-bit tests.** `cargo xtask test32` builds the tests of the pure crates for
  `wasm32-wasip1` and runs each test binary under Node's built-in WASI (`xtask/wasi-run.mjs`,
  set as the target's runner, so `cargo test --target wasm32-wasip1` works unchanged).
  `wasm32-unknown-unknown` cannot run libtest, which reads the clock. The runner opens the
  repository root to the program as `/repo` and passes on only `LAYLARK_*` and `RUST_*`
  environment variables.
- **The comparison.** A test records the bytes it wants compared with
  `laylark_testkit::record_equal!("case/name", &bytes)?`. With `LAYLARK_EQ_DIR` set, the bytes go
  to `<dir>/<crate>/<case>`; unset, nothing happens. `test` records natively into
  `target/equality/native/`, `test32` on wasm32 into `target/equality/wasm32-wasip1/`, and
  `equality` requires the two trees to hold the same files with the same bytes. The corpus is
  whatever the packages' own tests record; good candidates are canonical outputs (number text,
  canonical outlines, encoded GDS, rendered diagnostics) on varied inputs.
- **Files of the repository in tests.** The pure crates may not touch files even in their tests,
  so they read through `laylark-testkit`: `read_text("docs/spec/20-errors.md")` (CRLF turned
  into LF), `read_bytes(...)`, and `files_under("conformance", ".lyk")` for a sorted list of
  repository-relative paths. They give the same files natively and under the runner
  (`repo_path` gives the path itself). Node's WASI cannot list directories on Windows, so
  `test32` first writes every file of the repository to `target/wasi/repo-files.txt` and
  `files_under` reads that list under wasm (`LAYLARK_REPO_FILES`).
- **No `#[should_panic]` in the pure crates.** On wasm a panic aborts the whole test binary, so
  the remaining tests of that binary do not run. Write functions that return `Result` and test
  the error. Where a panic test is really needed, mark it
  `#[cfg_attr(target_family = "wasm", ignore = "panic = abort on wasm")]`. A failing assertion on
  wasm prints its message (the runner passes `--nocapture`) and ends that binary with exit 101.

The comparison between the `laylark` command and the browser binding (`wasm32-unknown-unknown`,
RNL's `equality.mjs` approach) belongs to the binding's package, W17.

## Conventions

- **Exact.** Coordinates, areas, rule values and every number of the language are integers or
  exact rationals (`laylark-num`). `clippy.toml` bans the types `f32` and `f64`, and the
  workspace lints deny float arithmetic and comparisons, everywhere. In the base and language
  crates this cannot be lifted. A tool or application crate whose *display* code needs floats
  (packing coordinates for the screen, for example) lifts the ban for itself only: its own
  `clippy.toml` without `f32`/`f64` (a pure crate keeps the method and macro bans in it), a
  crate-level `allow` of the float lints in `lib.rs`, and a note in its README saying where
  floats are used. Float results never flow back into evaluation. `cargo xtask ci` lists the
  crates that lift the ban, and each PR that adds one says so for review.
- **Deterministic.** `std::collections::HashMap` and `HashSet` are banned everywhere: their
  iteration order depends on a random seed, and even with a fixed hasher it differs between 32
  and 64 bits. Use `BTreeMap`/`BTreeSet` or insertion-ordered vectors. If a hot path needs a
  hash table, ask W01 for a deterministic wrapper that does not expose iteration (or iterates in
  sorted order) rather than allowing the lint.
- **32-bit clean.** `usize` is for indexing memory only; counts, sizes and offsets that reach an
  output or a limit are `u64` (or `u32` where the format says so). Casts that may cut or wrap are
  linted.
- **Errors, not panics.** A missing piece returns a "not implemented" error (exit code 3 at the
  command line, `toolchain.md` 3.3); `todo!` and `unimplemented!` are denied. Limits are counted,
  never timed.
- **Tests cite the spec.** A test names the section it checks, e.g. `// spec 8.2.5`.
- **Dependencies.** Few and stable. Each new crate goes on one line of `[workspace.dependencies]`,
  and its PR lists name, version, license and purpose. Licenses must be on the allow list of
  `deny.toml` (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`,
  `Zlib`; one term of an `OR` suffices). Sources are crates.io only. No HTTP client, ever.
- **Commits.** A commit that changes `impl/` changes nothing outside it, so the directory can be
  split out with its history (`git subtree split --prefix=impl`). Code, comments, commit
  messages and PR text are in English; design notes may be in Chinese.
- **Confidentiality.** No data of any real (NDA-bound) PDK, in code, tests or corpora.

## Interfaces

Interfaces between packages are written up in `interfaces/` (`work-breakdown.md` section 3);
`interfaces/README.md` is the index with each one's provider, users and status. Once frozen an
interface only grows by backward-compatible additions.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT license](LICENSE-MIT), at your option. Parts adapted from starlark-rust, if any, are
Apache-2.0 only and keep that project's notices.
