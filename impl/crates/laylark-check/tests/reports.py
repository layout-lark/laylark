"""Compare complete canonical E.4 bytes, including the audit and all geometry.

Run complete_reports with a fresh LAYLARK_EQ_DIR. Pass the resulting
laylark-check/reports.jsonl with --rust to validate the Rust documents.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[3] / "prototype"))
from laylark.check import check_from_evidence
from laylark.check.codec import json_bytes
from laylark.errors import LaylarkError
from tests.helpers import run_files
sys.path.insert(0, str(HERE))
from assertions import frozen
import v02


def verify_registration():
    """Account for every checker program, even those with no E.3 document."""
    folder = HERE.parents[3] / "conformance/checker"
    manifest = json.loads((folder / "cases.json").read_bytes())["cases"]
    covered = {line.split("\t", 1)[0] for line in
               (HERE / "assertions.txt").read_text(encoding="utf8").splitlines()}
    assert {case["file"] for case in manifest} == {p.name for p in folder.glob("*.lyk")}
    rejected = 0
    for case in manifest:
        file = folder / case["file"]
        if file.stem in covered:
            continue
        try:
            run_files({"top.lyk": v02.v01_source(file.read_bytes())})
        except LaylarkError as err:
            assert (err.code, err.loc.line) == (case["error"], case["line"]), file
            rejected += 1
        else:
            raise AssertionError(f"missing report for {file}")
    print(len(manifest), "checker programs,", rejected, "expected registration failures")



def generate(inputs):
    for line in (HERE / "assertions.txt").read_text(encoding="utf8").splitlines():
        name, root, gds, evidence, *_ = line.split("\t")
        full = None
        for level in ("full", 0, 1, "auto"):
            doc = check_from_evidence(bytes.fromhex(gds), inputs[name],
                                      root_id=root, check_level=level)
            if level == "full":
                full = doc
            if name == "opaque-cut" and level == 0:
                # ISSUES #3. Check every field, with the uncertainty from
                # the full walk instead of the lost truncated envelope.
                assert doc["tops"][0]["instances"][0]["status"] == "satisfied"
                assert full["tops"][0]["instances"][0]["status"] == "unchecked"
                doc = copy.deepcopy(full)
                doc["check_level"] = doc["tops"][0]["summary"]["check_level"] = 0
            yield name, root, level, v02.report(doc, inputs[name])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--schema", action="store_true")
    parser.add_argument("--incomplete", type=Path,
                        help="directory with the w08 full and auto abort records from the Rust tests")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--rust", type=Path)
    mode.add_argument("--reference-only", action="store_true",
                      help="generate or verify only the reference digests, without Rust comparison")
    args = parser.parse_args()
    verify_registration()
    inputs = {case: doc for case, _, doc in frozen()}
    if args.schema:
        from jsonschema import Draft202012Validator
        schema = json.loads((HERE.parents[1] / "laylark-evidence/schemas/appendix-e.json").read_bytes())
        schema["$ref"] = "#/$defs/check_report"
        validator = Draft202012Validator(schema)
    if args.incomplete:
        def project_w08_occurrence_abort(doc):
            for idx, top in enumerate(doc["tops"]):
                d = top["diagnostics"][0]
                assert d["code"] == "resource_abort"
                if idx == 0:
                    assert d["message"] == "logical placement expansion limit reached"
                    top_root = top["check_top"]["logical_root_id"]
                    d["message"] = (
                        "logical placement expansion limit reached "
                        f"(limit:occurrences: requested 2, limit 1) [stage=extraction, root={top_root}]"
                    )
                    d["extra"] = {
                        "limit": 1,
                        "logical_root_id": top_root,
                        "requested": 2,
                        "resource": "limit:occurrences",
                        "stage": "extraction",
                    }
                else:
                    assert d["message"] == "not visited after resource abort"
                    d["extra"] = {"resource": "limit:occurrences"}
            return doc

        line = next(s for s in (HERE / "assertions.txt").read_text(encoding="utf8").splitlines()
                    if s.startswith("w08-unvisited\t"))
        _, root, gds, evidence, *_ = line.split("\t")
        for name, selected in [("w08-incomplete.json", root), ("w08-all.json", None)]:
            ref = check_from_evidence(bytes.fromhex(gds), inputs["w08-unvisited"], root_id=selected,
                                      check_level="full", max_occurrences=1)
            ref = project_w08_occurrence_abort(v02.report(ref, inputs["w08-unvisited"]))
            actual = (args.incomplete / name).read_bytes()
            assert actual == json_bytes(ref)
            assert ref["tops"][0]["diagnostics"][0]["code"] == "resource_abort"
            if args.schema:
                validator.validate(json.loads(actual))
            print(name, len(actual), "bytes identical")
        auto = json.loads((args.incomplete / "w08-auto.json").read_bytes())
        ref = check_from_evidence(bytes.fromhex(gds), inputs["w08-unvisited"], root_id=root,
                                  check_level="auto", max_occurrences=1)
        ref = project_w08_occurrence_abort(v02.report(ref, inputs["w08-unvisited"]))
        if args.schema:
            validator.validate(auto)
        assert auto["auto_policy"] == ref["auto_policy"]
        assert auto["tops"][0]["auto_expansion_summary"] == ref["tops"][0]["auto_expansion_summary"]
        # The child assertion count is unknown before traversal completes.
        # The frozen reference defaults this missing count to zero.
        assert auto["tops"][0]["summary"]["skipped_subcell_assertions"] == "unknown"
        assert ref["tops"][0]["summary"]["skipped_subcell_assertions"] == 0
        ref["tops"][0]["summary"]["skipped_subcell_assertions"] = "unknown"
        assert auto == ref
        print("w08 auto progress identical, skipped count unknown (reference defaults to 0)")
    rust = iter(args.rust.read_bytes().splitlines(keepends=True)) if args.rust else None
    hashes = []
    instances = units = waivers = aborts = differences = size = 0
    for name, root, level, doc in generate(inputs):
        top = doc["tops"][0]
        instances += len(top["instances"])
        units += sum(len(i["violations"]) for i in top["instances"])
        waivers += len(top["waivers"])
        aborts += not top["completed"]
        differences += name == "opaque-cut" and level == 0
        expected = json_bytes(doc)
        actual = next(rust) if rust is not None else expected
        assert actual == expected, (name, root, level)
        if args.schema:
            validator.validate(json.loads(actual))
        hashes.append(hashlib.md5(actual).hexdigest() + "\n")
        size += len(actual)
    assert rust is None or next(rust, None) is None
    assert differences == 1
    path = HERE / "reports.txt"
    data = "".join(hashes).encode()
    if args.write:
        path.write_bytes(data)
    assert data == path.read_bytes()
    print("Reference self-check only" if args.reference_only else "Rust differential comparison")
    print(len(hashes), "E.4 reports,", size, "bytes,", instances, "instances,", units,
          "units,", waivers, "waivers,", aborts, "aborts, 1 documented divergence")
