"""Read the JSONL records from a native or WASI test run, with no network access."""
import base64
import hashlib
import json
import os
import subprocess
import tempfile
from pathlib import Path
import sys

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

if not (sys.flags.isolated and sys.dont_write_bytecode):
    raise SystemExit("use python -I -B tests/schema.py [laylark-eval equality directory]")

HERE = Path(__file__).resolve().parents[1]
SCHEMAS = HERE.parent / "laylark-evidence/schemas"
ROOT = HERE.parents[2]
DEFINITIONS = json.loads((SCHEMAS / "appendix-e.json").read_bytes())
REGISTRY = Registry().with_resource("appendix-e.json", Resource.from_contents(DEFINITIONS))


def check(folder):
    count = 0
    for path in sorted(folder.glob("*.jsonl")):
        documents = {}
        for raw in path.read_bytes().splitlines(keepends=True):
            doc = json.loads(raw)
            kind = doc["schema"].split(".")[-1]
            schema = json.loads((SCHEMAS / (kind + ".json")).read_bytes())
            Draft202012Validator.check_schema(schema)
            Draft202012Validator(schema, registry=REGISTRY).validate(doc)
            if kind == "eval_report" and doc["completed"]:
                for product in ("structure_manifest", "check_evidence"):
                    assert doc["outputs"][product + "_md5"] == documents[product]
            documents[kind] = hashlib.md5(raw).hexdigest()
            count += 1
    assert count >= 37
    print(count, "documents passed Draft 2020-12 and digest checks")


def products(folder, name):
    # The frozen interpreter uses a different delivery schema. Verify the
    # actual bytes independently against the 0.2 digest and snapshot fields.
    gds = bytearray((folder / (name + ".gds")).read_bytes())
    digest = hashlib.md5(gds).hexdigest()
    i = 0
    while i < len(gds):
        size = int.from_bytes(gds[i:i + 2], "big")
        assert 4 <= size <= len(gds) - i
        if gds[i + 2] in (1, 5):
            assert gds[i + 4:i + size] == bytes.fromhex("006400010001000000000000" * 2)
            gds[i + 4:i + size] = bytes(24)
        i += size
    manifest, evidence, report = map(json.loads, (folder / (name + ".jsonl")).read_bytes().splitlines())
    assert manifest["gds_md5"] == evidence["gds_md5"] == report["outputs"]["gds_md5"] == digest
    for key, rows in evidence["source_inputs"].items():
        assert rows == report["inputs"][key]
    assert evidence["bound_tech_impl"] == report["inputs"]["bound_tech_impl"]
    for snapshot in evidence["netlist_snapshots"]:
        files = {}
        for row in snapshot["files"]:
            raw = (row["content"].encode() if row["encoding"] == "utf8"
                   else base64.b64decode(row["content"], validate=True))
            assert hashlib.md5(raw).hexdigest() == row["md5"]
            key = row["root_index"], row["rel_path"]
            assert key not in files
            files[key] = raw
        assert (snapshot["root_file_root_index"], snapshot["root_file"]) in files
        for edge in snapshot["include_map"]:
            assert (edge["from_root_index"], edge["from_file"]) in files
            assert (edge["resolved_root_index"], edge["resolved_rel_path"]) in files


def related(directory):
    sys.path.insert(0, str(ROOT / "conformance/tools"))
    from diagnostics import check_report

    expected = {}
    for group in ("open-pdk-rulings", "review-r1"):
        folder = ROOT / "conformance" / group
        for case in json.loads((folder / "manifest.json").read_bytes())["cases"]:
            if "related" in case["expect"]:
                expected[case["file"]] = (folder / case["file"], case["expect"])
    assert len(expected) == 22
    for line in (directory / "related.jsonl").read_bytes().splitlines():
        report = json.loads(line)
        name = report["diagnostics"][0]["loc"]["file"]
        path, want = expected.pop(name)
        error = check_report(report, name, want)
        assert error is None, (name, error)
    assert not expected
    print("22 primary and ordered related locations matched manifests")


def verify(directory):
    check(directory)
    for name in ("appendix-e", "flatten", "net", "mount", "shared", "keys"):
        products(directory, name)
    related(directory)


if __name__ == "__main__":
    if len(sys.argv) > 1:
        verify(Path(sys.argv[1]))
    else:
        with tempfile.TemporaryDirectory() as output:
            subprocess.run(["cargo", "test", "--locked", "-p", "laylark-eval", "--test", "delivery"],
                           cwd=HERE, env=dict(os.environ, LAYLARK_EQ_DIR=output), check=True)
            verify(Path(output) / "laylark-eval")
