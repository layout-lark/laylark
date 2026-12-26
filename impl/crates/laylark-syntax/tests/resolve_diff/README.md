# Resolver input versions

The 0.2 Rust tests adapt archived version tokens in memory and check the expected
changes to syntax and resolution. The pinned Python replay instructions below describe
the historical 0.1 checkout and require its matching fixtures and tools.

[`v2-deltas.txt`](v2-deltas.txt) lists the 213 reviewed differences from the frozen
resolver results in archive order. Each entry pins the fixture name and complete
result. The other 964 cases must match the archive, including the seven loads
whose path errors belong to execution (§4.3.3).

`resolve.bin` in the shared syntax driver contains 677 inline chapter sources
and 500 path-only V1 records. Keep its 1,177 expected results unchanged.
`v1-sources.bin` supplies the missing bytes in the same order. Both Rust and
Python check the path at each record and require complete consumption. No
checkout of historical sources or Git executable is needed by the Rust tests.
S3 embeds all its sources, including its empty input.

The companion contains only converted input files from commit
`1ffa6ce23c107905d670674e5a723cdcc48c920f`. Each path is relative to that
repository root. Its eight-byte header is `W14SRC` followed by 00 01. Every
pair of path and source uses little-endian u32 byte lengths for both fields.
SHA-256 is `af8e1bb17691ced2662bd712b2d70225368edd9455a2f09dc9bfd345b639843b`.
From the crate, run `python -I -B tools/freeze_resolve_inputs.py` to verify
against that commit. Only an explicit `--write` writes the input pack.

The converted files retain their upstream source comments. The conversions
add a Laylark marker, adapt assertions and wrap cases for entry execution.
Upstream versions and licenses for these modified test inputs:

- google/starlark-go `d911e04ae5514dc526e6f45db140f55134d9de14`
  ([BSD-3-Clause](LICENSE-starlark-go)).
- bazelbuild/starlark `c0af0ea03dc90d3bbc021394b693e6957cc15030`
  ([Apache-2.0](LICENSE-bazel-starlark)).

See the respective `conformance/third_party/<vendor>/ORIGIN.md` and manifests
at that revision for per-case provenance.

## Replaying the two versions

Run these commands with CPython 3.11.9 from `impl/`. For the Rust test, set
`LAYLARK_EQ_DIR` to a fresh absolute directory. Substitute that directory
for `EQ_DIR` below.

```text
cargo test --locked -p laylark-syntax --test resolve_diff --test s3 --test v2 --test v2_names --test v2_ready
python -I -B tools/difftest/drivers/syntax/resolve_driver.py replay
python -I -B tools/difftest/drivers/syntax/resolve_driver.py replay --active EQ_DIR
python -I -B crates/laylark-syntax/tools/replay_v2.py EQ_DIR
```

- Default replay executes the historical Python parser and resolver on all
  1,177 inputs. It checks the original expected bytes and vendor manifest paths.
  The Rust counterpart writes `resolve/chapter-and-v1-oracle`.
- Active replay executes the working tree's Python front end on the 677 inline
  chapter sources and 500 live vendor paths. It checks each record against
  `v2/resolve-active` and verifies the current manifests.
- The crate-local driver repeats the active comparison with Python pinned at
  `ccab6c9d17ed3b1f84bb5b369b285bcef7f06cd2`. It verifies the Appendix I
  prelude bytes and MD5 against `v2/prelude`. Separately it checks `v2/probes`,
  `v2/s3` and the 19 changes in `v2/resolve` on frozen inputs. For example,
  `test_ch01_syntax/114` changes from syntax error E1-6 on line 4 to success.
  The two live `string-01-n01.lyk` and `string-01-n16.lyk` cases instead changed
  their **inputs** at R2. The driver checks their SHA-256 digests against the
  versions at `11abb969d640a7d10c9ee820f49789a47566c8d0` using the original
  marker for the digest only. Both use closed lambdas
  and drop the `assert_eq` binding. Their evaluation outcomes are outside W14.

`v2_arguments.txt` pins the v1 parse code, v2 static result and frozen
Python result for each call. Columns are one-based. The driver executes
decorators that pass Python's static checks to verify the loading boundary.
The prototype skips its ordinary call-order check for decorators. In the
explicit final-`**` exceptions, Rust reports `E1-3` on the following value
while Python proceeds to resolution or loading. Three doubly invalid ordinary
calls also give parser `E1-3` before Python's `E1-5` or `E4-1`. The driver
checks both results and requires exactly [eight plus three Plan A differences](../../ISSUES.md#plan-a-argument-order).
It also checks that the shared
argument contract in both I-09 v2 documents matches exactly.

For the Laylark 0.1 pass, Rust and Python independently recognize the leading
historical marker after optional comments and a docstring. They replace only
its version token in memory, preserving body bytes, line endings and offsets.
Active replay with an older Python front end keeps the historical marker.
The normalized S3 tree uses the original marker spelling on both sides to
isolate grammar changes. The `v2_r3` tests check the actual marker, version
and diagnostics directly. Historical replay never rewrites any source.

Python since `9744290` records roots in parameter and return annotations. The
v2 adapter merges these references with ordinary reads in byte-column order
only for the comparison. In particular chapter 1 cases 126 and 140 gain
`int P` records. Assignment annotations live on the prototype's auxiliary
`lyk_annotation` field outside `ast.walk`. Probe their roots separately in
`v2/assignment-types`. The `v2/signatures` comparison checks one-based error
lines and columns without executing any function definitions. The versioned
`--active` comparison needs the matching prototype in the current checkout.
For older Python `fe50ff9` use the paired adapter and records from `52b13a3`.
The default replay remains pinned to `1ffa6ce`.

## Front-end review cases

`tests/v2_frontend_review.txt` contains the 17 marker-adapted sources from
`81b23905f0633fa68e55a345b75817effb5d8ebb` and the corrected expectations
from `71868e959ea4a1617585b0bbde34ca33d342f62f` in
`conformance/frontend-review/manifest.json` order. Prefix each original
file with a line `@@ ID CODE LINE COLUMN` using the manifest's code or
success, and zero for an omitted coordinate. The free `use` case now gives `E3-1`. The original comments may
reflect earlier predictions. Use the headers for the checks.

`cargo test --locked -p laylark-syntax --test v2_boundaries` exercises only
parsing and static resolution. Cases with call-time errors must pass those
stages. For template targets the test checks both the first forbidden name
in decoded field order and the opening quote in the original file.

The Rust tests and active replay require only the checkout and installed tools.
Default historical replay, snapshot verification and pinned Python replay
need Git with `--no-lazy-fetch` support and the respective commits, trees and
blobs locally. They fail if the objects are missing. Restore the required
history before retrying. There is no network fetch or fallback to live sources.
