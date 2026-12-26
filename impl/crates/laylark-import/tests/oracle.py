"""Validate imported and twice-formatted 0.2 modules. Run python -I -B tests/oracle.py."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

HERE = Path(__file__).resolve().parent
TMP = HERE / ".roundtrip"
ENV = dict(os.environ, LAYLARK_EQ_DIR=str(TMP))


def run(name):
    subprocess.run(["cargo", "test", "--locked", "-p", "laylark-import", "--lib",
                    name, "--", "--ignored"], cwd=HERE.parent, check=True, env=ENV)


def format_sources():
    # The pure importer has no formatter dependency. Link the native test
    # driver to the exact workspace artifacts selected by Cargo.
    build = subprocess.check_output(
        ["cargo", "build", "--locked", "-p", "laylark-fmt", "-p", "laylark-testkit",
         "--message-format=json"], cwd=HERE.parent)
    libs = {row["target"]["name"]: Path(file) for row in map(json.loads, build.splitlines())
            for file in row.get("filenames", []) if file.endswith(".rlib")}
    driver = TMP / ("format.exe" if os.name == "nt" else "format")
    args = ["rustc", "--edition=2024", "-Dwarnings", HERE / "oracle/format.rs",
            "-L", f"dependency={libs['laylark_syntax'].parent}", "-o", driver]
    for name in ("laylark_diag", "laylark_syntax", "laylark_fmt", "laylark_testkit"):
        args.extend(["--extern", f"{name}={libs[name]}"])
    subprocess.run(args, cwd=HERE.parent, check=True)
    subprocess.run([driver], cwd=HERE.parent, env=ENV, check=True)


def check_module_paths(validator, manifest):
    valid = ["./tech.lyk", "./@pdk/sub/tech.lyk", "./local/.gitkeep/a.lyk",
             "@pdk/tech.lyk", "@_fab-2/stack/v1.0/tech.lyk"]
    invalid = ["@pdk/../a.lyk", "./D:/a.lyk", "./main.txt", "@pdk/",
               "@-bad/a.lyk", "@/a.lyk", "./dir//a.lyk", "@pdk//a.lyk",
               "./.git/a.lyk", "@pdk/dir/.git/a.lyk", "./a/./b.lyk",
               "./sub/../a.lyk", "@pdk/dir/c:/a.lyk", r"./dir\a.lyk",
               "/a.lyk", "a.lyk", "./a\0b.lyk", "./a.lyk\n"]
    for module in valid + invalid:
        tech = {"module": module, "interface": "WireTech", "implementation": "Demo"}
        assert validator.is_valid(dict(manifest, technology=tech)) == (module in valid), module
    print(len(valid), "valid and", len(invalid), "invalid manifest module paths checked")


def validate():
    schema = json.loads((HERE.parent / "schemas/import-manifest.json").read_bytes())
    Draft202012Validator.check_schema(schema)
    manifest_schema = Draft202012Validator(schema)
    evidence = HERE.parents[1] / "laylark-evidence/schemas"
    definitions = json.loads((evidence / "appendix-e.json").read_bytes())
    registry = Registry().with_resource("appendix-e.json", Resource.from_contents(definitions))
    report_schema = Draft202012Validator(
        json.loads((evidence / "eval_report.json").read_bytes()), registry=registry)
    cases = sorted((TMP / "laylark-import").iterdir())
    assert cases
    for case in cases:
        manifest = json.loads((case / "import-manifest.json").read_bytes())
        manifest_schema.validate(manifest)
        if case == cases[0]:
            check_module_paths(manifest_schema, manifest)
        assert manifest["md5"] == hashlib.md5((case / "source.gds").read_bytes()).hexdigest()
        if manifest["technology"]:
            assert manifest["raw_layers"] == {"count": 0, "files": []}
        original = json.loads((case / "import-report.json").read_bytes())
        formatted = json.loads((case / "formatted.json").read_bytes())
        assert original["output_md5"] == formatted["output_md5"]
        for report, folder in [(original, case), (formatted, TMP / "formatted" / case.name)]:
            assert report["schema_version"] == "0.2"
            assert report["source_md5"] == manifest["md5"]
            evaluation = report["evaluation"]
            report_schema.validate(evaluation)
            assert evaluation["schema_version"] == "0.2"
            if case.name == "fractional":
                assert report["status"] == "evaluation_failed" and report["output_md5"] is None
                assert any(d["code"] == "E8-1" for d in evaluation["diagnostics"])
            else:
                assert report["status"] == "equivalent"
                assert report["output_md5"] == evaluation["outputs"]["gds_md5"]
            loaded = {s["file"]: s["md5"] for s in evaluation["inputs"]["sources"]
                      if s["root"] == "workspace"}
            for path in case.glob("*.lyk"):
                raw = (folder / path.name).read_bytes()
                assert raw.startswith(b"from __future__ import laylark_0_2\n")
                assert not any(term in raw for term in (b"use(", b"package(", b"\r"))
                digest = hashlib.md5(raw).hexdigest()
                assert digest == report["files_md5"][path.name] == loaded[path.name]
    print(len(cases), "manifests and original/formatted verification pairs passed")


TMP.mkdir()  # Exclusive ownership. Never reuse a directory from another run.
try:
    run("stage_oracle")
    format_sources()
    run("compare_oracle")
    validate()
finally:
    shutil.rmtree(TMP)
