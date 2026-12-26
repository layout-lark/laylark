"""Compare W14 review deltas to a pinned Python checkout without changing v1 data.

Run python -I -B tools/replay_v2.py EQ_DIR after recording the package tests. No workspace checkout
or fixture regeneration is needed. Only the prototype sources are unpacked.
"""
import ast
import hashlib
import importlib.util
import io
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zipfile


HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parents[2]
DRIVERS = ROOT / "impl/tools/difftest/drivers/syntax"
PIN = "ccab6c9d17ed3b1f84bb5b369b285bcef7f06cd2"
V1_HASH = "af8e1bb17691ced2662bd712b2d70225368edd9455a2f09dc9bfd345b639843b"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def field(data):
    size, = struct.unpack("<I", data.read(4))
    value = data.read(size)
    assert len(value) == size
    return value


def cases(path, magic):
    frozen = None
    if magic == b"W14RES\0\x01":
        payload = (HERE / "tests/resolve_diff/v1-sources.bin").read_bytes()
        assert hashlib.sha256(payload).hexdigest() == V1_HASH
        frozen = io.BytesIO(payload)
        if frozen.read(8) != b"W14SRC\0\x01":
            raise ValueError("unknown V1 input format")
    data = io.BytesIO(path.read_bytes())
    if data.read(len(magic)) != magic:
        raise ValueError(f"unknown format: {path}")
    while data.tell() < len(data.getbuffer()):
        name, raw, expected = field(data), field(data), field(data)
        if frozen is not None and name.startswith(b"conformance/"):
            if raw or field(frozen) != name:
                raise ValueError(f"mismatched frozen source: {name!r}")
            raw = field(frozen)
        yield name.decode(), raw, expected
    assert frozen is None or not frozen.read(1)


def review(label, magic, oracle, count):
    changes = {}
    total = 0
    for name, raw, old in cases(DRIVERS / (label + ".bin"), magic):
        total += 1
        new = oracle(raw)
        if new != old:
            changes[name] = new
    assert total == count
    print(f"{label}: {total} records, {len(changes)} changes")
    # Omitted records equal the frozen oracle on each side. Compare exact
    # ordered delta bytes and retain the original v1 result in the old fixture.
    expected = b"".join(b"@@ " + name.encode() + b"\n" + value + b"\n"
                        for name, value in changes.items())
    compare(label, expected)


def compare(label, expected):
    rust = (Path(sys.argv[1]) / "laylark-syntax/v2" / label).read_bytes()
    if rust != expected:
        import difflib
        diff = difflib.unified_diff(expected.decode().splitlines(), rust.decode().splitlines(),
                                    fromfile=PIN, tofile="Rust", n=1)
        raise AssertionError("\n".join(line[:300] for line in diff)[:4000])


def probes(resolver):
    from laylark.syntax import resolve, source, validate

    cases_text = (HERE / "tests/v2_probes.txt").read_text(encoding="utf-8")
    expected = []
    assignments = []
    kinds = {ast.Tuple: "tuple", ast.List: "list", ast.Dict: "dict", ast.ListComp: "list-comp",
             ast.DictComp: "dict-comp"}
    for case in cases_text.split("@@ ")[1:]:
        header, body = case.split("\n", 1)
        name, status = header.split(" ", 1)
        text = "from __future__ import laylark_0_1\n" + body
        raw = text.encode()
        record = resolver.oracle(raw).decode()
        assert record.splitlines()[0] == status, (name, status, record)
        expected.append(f"@@ {name}\n{record}\n")
        if status != "ok":
            continue
        sf = source.load_source("<s>", "<s>", raw)
        tree, info = validate.parse_file(sf)
        resolve.resolve(sf, tree, info)
        rows = []
        assignment_types = []

        def add(node, role):
            rows.append((node.lineno, node.col_offset, role, ast.get_source_segment(text, node)))

        for node in ast.walk(tree):
            for key in ("lyk_annotation", "annotation", "returns"):
                ty = getattr(node, key, None)
                if ty is not None:
                    add(ty, "type")
                    if key == "lyk_annotation":
                        for root in ast.walk(ty):
                            if isinstance(root, ast.Name):
                                kind, *fallback = root.lyk_ref
                                role = kind + ((fallback[0] or "") if fallback else "")
                                assignment_types.append((root.lineno, root.col_offset, root.id, role))
            if hasattr(node, "lyk_num"):
                add(node, "int" if isinstance(node.lyk_num, int) else "num")
            if isinstance(node, ast.Call):
                for kw in node.keywords:
                    if kw.arg is not None:
                        rows.append((kw.lineno, kw.col_offset, "keyword", kw.arg))
                direct = node.args + [k.value for k in node.keywords if k.arg is not None]
                for expr in direct:
                    if type(expr) in kinds:
                        add(expr, kinds[type(expr)])
        for line, col, role, spelling in sorted(rows):
            expected.append(f"{line} {col} {role} {spelling}\n")
        for line, col, root, role in sorted(assignment_types):
            assignments.append(f"{name} {line} {col} {root} {role}\n")
    compare("probes", "".join(expected).encode())
    compare("assignment-types", "".join(assignments).encode())
    sites = (HERE / "tests/v2_type_sites.lyk").read_bytes()
    compare("type-sites", resolver.oracle(resolver.for_v2(sites)))
    print(f"probes: {cases_text.count('@@ ')} records")


def signature_names():
    from laylark.errors import LaylarkError
    from laylark.syntax import resolve, source, validate

    cases_text = (HERE / "tests/v2_signatures.txt").read_text(encoding="utf-8")
    rows = []
    for case in cases_text.split("@@ ")[1:]:
        header, body = case.split("\n", 1)
        name, expected = header.split(" ", 1)
        raw = ("from __future__ import laylark_0_1\n" + body).encode()
        sf = source.load_source("<s>", "<s>", raw)
        tree, info = validate.parse_file(sf)
        try:
            resolve.resolve(sf, tree, info)
            actual = "ok"
        except LaylarkError as error:
            actual = f"{error.code} {error.loc.line} {error.loc.col}"
        assert actual == expected, (name, expected, actual)
        rows.append(f"{name} {actual}\n")
    compare("signatures", "".join(rows).encode())
    print(f"signature names: {len(rows)} records")


def argument_order():
    from laylark.errors import LaylarkError
    from laylark.syntax import resolve, source, validate
    from tests.helpers import MARKER, run_files

    rows = []
    decorators = ordinary = 0
    for line in (HERE / "tests/v2_arguments.txt").read_text(encoding="utf-8").splitlines():
        if line.startswith("#"):
            continue
        _, rust, oracle, case = line.split("|", 3)
        text = MARKER + case + ("\ndef C(): pass" if case.startswith("@") else "") + "\n"
        phase = "parse"
        try:
            sf = source.load_source("<s>", "<s>", text.encode())
            tree, info = validate.parse_file(sf)
            phase = "resolve"
            resolve.resolve(sf, tree, info)
            if case.startswith("@"):
                phase = "load"
                run_files({"top.lyk": text})
            actual = "ok"
        except LaylarkError as error:
            actual = f"{phase} {error.code} {error.loc.line}:{error.loc.col}"
        expected = rust if oracle == "same" else oracle
        assert actual == expected, (case, expected, actual)
        # W14 stops before loading. Both sides of each Plan A difference
        # have an independent stage, code and location in the table.
        if rust != ("ok" if actual.startswith("load ") else actual):
            assert rust.startswith("parse E1-3 ")
            if case.startswith("@"):
                assert "**" in case
                decorators += 1
            else:
                assert actual in ("parse E1-5 2:3", "parse E4-1 2:3")
                ordinary += 1
        rows.append(f"{case}|{rust}\n")
    compare("argument-order", "".join(rows).encode())
    assert (decorators, ordinary) == (8, 3)
    print(f"argument order: {len(rows)} records, Plan A differences: {decorators} decorator, {ordinary} ordinary")

    def contract(path):
        text = path.read_text(encoding="utf-8")
        return text.split("### Argument order and decorator binding\n", 1)[1].split("\n##", 1)[0]

    assert contract(HERE / "I-09-v2-proposal.md") == contract(
        ROOT / "impl/interfaces/I-09-v2-proposal.md")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("expected the package test's LAYLARK_EQ_DIR")
    snapshot = subprocess.check_output([
        "git", "--no-lazy-fetch", "archive", "--format=zip", PIN, "prototype/laylark",
        "prototype/tests/__init__.py", "prototype/tests/helpers.py",
    ], cwd=ROOT)
    with tempfile.TemporaryDirectory() as temp:
        with zipfile.ZipFile(io.BytesIO(snapshot)) as archive:
            archive.extractall(temp)
        proto = Path(temp) / "prototype"
        prelude = (proto / "laylark/prelude/prelude.lyk").read_bytes()
        assert len(prelude) == 1191
        assert hashlib.md5(prelude, usedforsecurity=False).hexdigest() == "5ed1f90002c14c8cc21ba981302bcc17"
        compare("prelude", prelude)
        sys.path.insert(0, str(proto))
        from laylark.syntax import names, resolve
        from tests import helpers
        for module in (names, resolve, helpers):
            assert Path(module.__file__).is_relative_to(proto)
        s3 = load("s3", DRIVERS / "driver.py")
        oracle = s3.oracle_from(ROOT)
        resolver = load("resolution", DRIVERS / "resolve_driver.py")
        for case, digest in (
            ("string-01-n01.lyk", "faae1cc17ff2bbef84383d8d47513492f9c3cedacec69b869014e639184ae9f0"),
            ("string-01-n16.lyk", "ae38e8a11a0d8a0bba874d3e7ccd7b89e4e69d0e7a994ae27619ef91989eb86d"),
        ):
            raw = (ROOT / "conformance/third_party/starlark-go/cases" / case).read_bytes()
            # Keep the R2 digest exact across a marker-only migration of the live files.
            if raw.startswith(b"from __future__ import laylark_0_1\n"):
                raw = raw.replace(b"laylark_0_1", b"laylark_1_0", 1)
            assert hashlib.sha256(raw).hexdigest() == digest, case
        rust = (Path(sys.argv[1]) / "laylark-syntax/v2/predeclared").read_text().splitlines()
        assert rust == sorted(names.PREDECLARED)
        assert len(rust) == 104 and {"trunc", "fixed_num_str", "name_layer"} <= set(rust)
        print(f"predeclared: {len(rust)} matched, including trunc and fixed_num_str")
        signature_names()
        argument_order()

        def s3_record(raw):
            record = s3.oracle_record(oracle, resolver.for_v2(raw))
            # The historical S3 format uses one canonical marker for both trees.
            return record.replace(b"(ImportFrom __future__ 0 (laylark_0_1:-))",
                                  b"(ImportFrom __future__ 0 (laylark_1_0:-))", 1)

        review("s3", s3.MAGIC, s3_record, 2369)
        review("resolve", resolver.MAGIC, lambda raw: resolver.oracle(resolver.for_v2(raw)), 1177)
        counts = resolver.replay(DRIVERS / "resolve.bin", ROOT, Path(sys.argv[1]))
        assert counts.total() == 1177
        print(f"resolve-active: {counts.total()} matched, including both revised string cases")
        probes(resolver)


if __name__ == "__main__":
    main()
