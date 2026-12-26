# Laylark 0.2 conformance suite

Suite version `2026.12-r1` targets Laylark 0.2 and Appendix E schema 0.2.
From `impl/`, run the full role with

```sh
cargo run -p laylark-conformance --example frozen -- ../conformance
```

The runner discovers `manifest.json` and `cases.json` recursively. To run only
the new 0.2 cases, use `../conformance/v02`. The Rust runner owns this suite.
The historical Python drivers in `tools/` use the frozen prototype, which
cannot evaluate 0.2 assemblies. The review notes and migration logs retain
their original context.

## Full-role results

Reproduce the checked-in ledger from `impl/` with

```sh
cargo run -p laylark-conformance --example frozen -- ../conformance --results ../conformance/results.tsv
```

The command writes UTF-8 with LF endings and a header. It takes the cohort
and default migration note from each manifest. Each case supplies its role
and may override the note. The full run supplies the verdicts. Without
`--results`, the example prints three-column diagnostics. The example
exits with 5 for failures and 3 for unsupported cases without failures.
The W13 CLI counts unsupported cases and exits with 0 when no case fails.

[results.tsv](results.tsv) lists each ID, its cohort, applicable role, verdict
and migration. The original cohort is the union of the ten manifests at
`4d9eef30bc4301ebb5ec6bb9ac1e3076bc2d2b0c`. All 1,296 IDs remain present.

| Cohort | Cases | Pass | Fail | Skip | Unsupported |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original | 1,296 | 1,294 | 0 | 2 | 0 |
| Added | 59 | 59 | 0 | 0 | 0 |
| Total | 1,355 | 1,353 | 0 | 2 | 0 |

A skip is the runner's `NotApplicable` verdict. The two viewer workflows
`hard-cases/e07-viewer-sibling-of-a-failed-cell` and
`hard-cases/e08-viewer-cancel-then-recompute` remain viewer-only. The
interpreter case `hard-cases/e02-one-statement-places-twice` compares
physical origins, source lines, placement sequence numbers and repeated
geometry through the recording API. No unexplained regressions remain.

Twelve former search-path cases now use E.5 assemblies. Their IDs preserve
the historical names for comparison. The replacement cases exercise load
aliases, explicit re-export, lexical shadowing, method receivers, callbacks
and root-specific naming. The old suite had no direct expectations for
E4-3, E4-4, E4-6, E4-7 or E4-8. The only changed expected diagnostic is
`frontend-review/f2-free-use`, now E3-1 for an unbound ordinary identifier.
The `checker/h08-special-envelope` declaration is rounded outwards to GRID
under section 17.5.1. Its layer envelopes remain independent. Appendix I.4.1 pins
the prelude MD5 to `7095291bba5ab78d7a3f0021c7bbeb1b`.

## Reading the 0.2 cases

Each row names its source in `file`. A `config` path is relative to the
manifest. A leading `./` is optional. Directory paths inside E.5 are
relative to that configuration.
Keep the duplicate members in `v02/a7-duplicate-key/eval-config.json`
intact. The old marker in `v02/old.lyk` is intentional.

* `expect.fields` and checker `fields` give exact JSON Pointer comparisons
  against the evaluation report, structure manifest, evidence and offline
  check reports. The runner also checks the schema round trips, GDS and
  cross-document digests. The `gds` arrays describe independent geometry
  references in the same format as the flatten cases.
* A1 and R2-1 run cold and cached recordings, require the specified hit
  count and reject replay from the configuration in `cache.invalidate`.
  Only the selected symbol, slot assignment or waiver-only dependency
  changes in each counterexample. Additional pairs change naming or
  netlist routing. A3 hashes each complete H2 text and checks its full
  MD5, the 12-digit name suffix and logical cell identity across roots
  and labels.
* A4 checks both resolved lexical targets and offline suppression.
  `form4-hit` requires one hit and one suppression per external waiver.
  `waiver-cell-key` changes just the waiver slot. It compares the wrapper
  node's cache key and packed waiver annotation across two cache-enabled
  recordings with identical GDS and loaded sources. Only the resolved
  target root may differ in the annotation. The evaluator scopes its
  in-memory cache to one run, so each recording must also demonstrate a
  hit on the repeated wrapper call. A whole-recording rejection alone
  cannot pass this test.
* `file-precedence` selects the file-specific override for one caller
  and the root-wide fallback for its sibling. `events-before-failure`
  requires the print and cast warning in order before E2-1.
  A5 varies nominal interface identity and abstract or concrete
  redirection. A6 and A7 check version refusal, unused overrides,
  missing slots and assembly error precedence. The dual-author fixtures
  keep both authors' source unchanged while the assembly unifies the
  PDK interface and selects different utility versions.
* The `single-*` cases distinguish binding shape, body failure and
  post-body binding semantics. The `netlist-*` cases check declaration
  shape, whole-entry replacement, duplicate hits and containment.
* The five cases in `v02/offline/cases.json` replay from GDS and serialized evidence
  at depth zero, auto and full. They check two distinct local
  `params.sp` files, exact and lenient parameter reads, missing evidence
  fields, and top-local E14-6, E14-7 and multiplier errors. The healthy
  sibling retains its counts. The separate `offline-limit` case sets
  `resource_limits.max_occurrences` to 1 and requires a completed first
  root and a resource abort on the second. Expected rejections and checker
  interruptions count as passing tests only when the specified outcomes
  match.
