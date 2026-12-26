"""Compare both formatter outputs to the original program without writing sources."""
from pathlib import Path
import struct
import sys
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[4]
CASES = ("numbers", "flatten", "hierarchy", "hero.en", "hero.zh", "negative", "process", "readback")


def field(stream):
    size, = struct.unpack("<I", stream.read(4))
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("truncated formatter record")
    return data


def main(directory):
    sys.path.insert(0, str(ROOT / "prototype"))
    from laylark.eval.interp import Config, Interp, run_with_stack
    from laylark.syntax import source

    original_load = source.load_source
    wanted = {f"site/src/examples/{name}.lyk" for name in CASES}
    outputs = {}
    with (directory / "laylark-fmt/corpus").open("rb") as stream:
        while stream.peek(1):
            name = field(stream).decode()
            pair = field(stream), field(stream)
            if name in wanted:
                outputs[name] = pair
    if set(outputs) != wanted:
        raise ValueError(f"missing cases: {sorted(wanted - set(outputs))}")

    def execute(path, entry, replacement=None):
        # The real loader keeps its logical path and computes its own input digest.
        seen = False

        def load(filename, display, data=None, **kw):
            nonlocal seen
            if Path(filename).resolve() == path:
                data = replacement
                seen = True
            return original_load(filename, display, data, **kw)

        with patch.object(source, "load_source", load):
            result = run_with_stack(Interp(Config(display_base=str(ROOT), entry=entry)).run, str(path))
        if not seen or not result.gds:
            raise AssertionError(path)
        return result.gds, result.log

    for name, pair in outputs.items():
        path = (ROOT / name).resolve()
        for entry in (("main_a", "main_b") if path.name == "process.lyk" else (None,)):
            reference = execute(path, entry)
            for version in pair:
                if execute(path, entry, version) != reference:
                    raise AssertionError((name, entry))
            print(f"{name} {entry or 'default'}: {len(reference[0])} GDS bytes, "
                  f"{len(reference[1])} log entries matched twice")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
