# Laylark 0.2 conformance runner

Run the frozen corpus from the Rust workspace with
`cargo run -p laylark-conformance --example frozen -- ../conformance`.
The example loads a trusted fixture directory into a memory host and emits
one three-column diagnostic row per ID. A mismatch exits with 5. With no
failures, unsupported coverage makes this example exit with 3. The W13
suite command reports the unsupported count and exits with 0 in that case.

To regenerate the five-column full-role ledger, run the following from
`impl/`. The command writes UTF-8 with LF endings directly to the output
path. It takes cohort, role and migration notes from the manifests and
computes every verdict from the run. It never reads an existing TSV.

```sh
cargo run -p laylark-conformance --example frozen -- ../conformance --results ../conformance/results.tsv
```

## W13 CLI integration

Keep `laylark conformance run SUITE --role interpreter|checker|full [--json]`.
The public `run_suite(host, suite, role, emit)`, `CaseResult`, `Verdict` and
`Summary` contracts are unchanged. Preserve `not_applicable` separately from
`unsupported`. Forward the manifest's independent `suite_version` and the
`laylark_0_2/` feature strings. Diagnostic stack entries can contain logical
root IDs. A case's observation describes evaluation. An expected checker
abort can therefore have evaluation exit 0 and a passing case verdict.

Mount the suite directory (or the containing directory for a single
manifest) as the host capability. A case can select an E.5 file with
`config`, relative to its manifest. Both `run.json` and `./run.json` select
the same file. Resolve authorized directory paths relative to that E.5
file. Preserve the exact file bytes, including duplicate JSON keys. The
evaluator handles the assembly precheck and the later netlist map validation. Pass no package paths, lockfile or external binding
provider. A plain source uses its own parent as the implicit workspace.
The older numeric cell fixtures still accept `--args` and `--kwargs` inside
their manifests. A configured case supplies its entire invocation via E.5.

The differential binary's `check CONFIG < FILES` subcommand still accepts
a JSON map of relative filenames to text. The library's `check_config`
returns `evaluation` alone for a rejected evaluation, including a malformed
assembly with its redacted E.4 diagnostic. A successful evaluation adds
`manifest`, `evidence` and `checks` (one E.4 report for the selected roots).
Use the report's completion flags and diagnostics for check outcomes.
The offline checker receives serialized E.3 and GDS only. It honors
`check_level`, `check_tops` and `resource_limits.max_occurrences`. All selected
tops share this budget in evidence order.

The E.5 evaluator returns the ordered event log on success. For a failure
after source loading, the suite repeats the request with the typed event
observer and verifies the failure report before publishing the events.
When a malformed netlist map cannot be expressed by the typed API, replay
stops at the same pre-entry step and checks the loaded inputs and warnings.
The original E.5 report supplies the diagnostic and JSON pointer. Hosts
must keep input files stable for the duration of a case.
