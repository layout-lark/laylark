"""Check the first forbidden binding separately from the template's diagnostic span."""
from pathlib import Path
import re
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
import run


class TemplateBinding(unittest.TestCase):
    def test_first_binding_in_source_order(self):
        for filename, first in (("f5-grid-first.lyk", "GRID"), ("f5-dbu-first.lyk", "DBU")):
            with self.subTest(filename=filename):
                got = run.execute(str(HERE / filename))
                self.assertEqual(got.get("code"), "E3-12", got)
                self.assertEqual((got.get("file"), got.get("line"), got.get("column")),
                                 (filename, 9, 27))
                # Match the identifier, independently of quotes and surrounding prose.
                names = re.findall(r"\b(?:GRID|DBU|ABSTRACT)\b", got["message"])
                self.assertEqual(names[:1], [first], got["message"])


if __name__ == "__main__":
    unittest.main()
