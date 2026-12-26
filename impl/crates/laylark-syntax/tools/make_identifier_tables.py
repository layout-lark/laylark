"""Regenerate the lexer identifier tables with CPython 3.11 (Unicode 14.0.0)."""

from pathlib import Path
import struct
import unicodedata


def intervals(codepoints):
    start = end = None
    for point in codepoints:
        if end is None or point != end + 1:
            if end is not None:
                yield start, end
            start = point
        end = point
    if end is not None:
        yield start, end


def write(name, accepts):
    folder = Path(__file__).resolve().parents[1] / "src" / "lex"
    points = (i for i in range(128, 0x110000) if accepts(chr(i)))
    data = b"".join(struct.pack("<II", lo, hi) for lo, hi in intervals(points))
    (folder / f"identifier-{name}.bin").write_bytes(data)


if __name__ == "__main__":
    if unicodedata.unidata_version != "14.0.0":
        raise SystemExit("use a Python with Unicode 14.0.0 identifier data")
    write("letters", lambda c: c.isalpha() and c.isidentifier())
    write("digits", lambda c: c.isdecimal() and ("a" + c).isidentifier())
