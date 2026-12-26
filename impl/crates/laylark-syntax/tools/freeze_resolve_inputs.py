"""Reconstruct the source-only companion for the unmodified W14RES v1 oracle."""
import argparse
import hashlib
import io
from pathlib import Path
import struct
import subprocess
import zipfile


HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parents[2]
BASE = "1ffa6ce23c107905d670674e5a723cdcc48c920f"
ORACLE = "impl/tools/difftest/drivers/syntax/resolve.bin"
OUT = HERE / "tests/resolve_diff/v1-sources.bin"


def build():
    snapshot = subprocess.check_output([
        "git", "--no-lazy-fetch", "archive", "--format=zip", BASE, ORACLE, "conformance/third_party",
    ], cwd=ROOT)
    with zipfile.ZipFile(io.BytesIO(snapshot)) as archive:
        oracle = archive.read(ORACLE)
        if oracle != (ROOT / ORACLE).read_bytes() or not oracle.startswith(b"W14RES\0\x01"):
            raise ValueError("expected the original resolution oracle")
        records = io.BytesIO(oracle[8:])
        out = bytearray(b"W14SRC\0\x01")
        paths = set()
        while records.tell() < len(oracle) - 8:
            fields = []
            for _ in range(3):
                size, = struct.unpack("<I", records.read(4))
                fields.append(records.read(size))
            name, source, _ = fields
            if not name.startswith(b"conformance/"):
                continue
            if source or name in paths:
                raise ValueError(name)
            paths.add(name)
            for field in (name, archive.read(name.decode())):
                out += struct.pack("<I", len(field)) + field
        if len(paths) != 500:
            raise ValueError("expected 500 distinct V1 files")
        return out


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--write", action="store_true")
    args = cli.parse_args()
    data = build()
    if args.write:
        OUT.write_bytes(data)
    elif OUT.read_bytes() != data:
        raise SystemExit("frozen V1 sources differ from " + BASE)
    print(f"{hashlib.sha256(data).hexdigest()}  {OUT.name}")
