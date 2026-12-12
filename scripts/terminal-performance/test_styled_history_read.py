"""Exercise the independent content checks used by the history read probe."""
import json
from pathlib import Path
import runpy
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch


READER = runpy.run_path(str(Path(__file__).with_name("styled-history-read.py")))


class HistoryReadTests(unittest.TestCase):
    def test_checks_same_length_substitutions_and_geometry_outside_timing(self):
        def run(argv, **kwargs):
            for name in READER["OPERATIONS"]:
                (argv[-1] / f"{name}.bin").write_bytes(contents[name])
            return subprocess.CompletedProcess(argv, 0, json.dumps(row))

        sweep = (struct.pack("<QQ", 40, 3) + b"abc") * 400
        contents = dict(export=b"abc", page=sweep, project=sweep)
        row = dict(rows=16_000, history_start=1, history_end=16_001, copies=2,
                   projected_rows=16_000, export_bytes=3, charged_bytes=1024,
                   cpu_ns=dict(export=1, page=2, project=3))
        with tempfile.TemporaryDirectory() as path, patch("subprocess.run", side_effect=run):
            def read():
                observed = READER["observe"](Path("reader"), "capture", "default", Path(path))
                return READER["identity"](observed)

            expected = read()
            row["charged_bytes"] -= 10
            row["cpu_ns"]["export"] += 1
            self.assertEqual(expected, read())
            for name in contents:
                original = contents[name]
                contents[name] = original[:-1] + b"d"
                self.assertNotEqual(expected, read())
                contents[name] = original
            row["copies"] += 1
            self.assertNotEqual(expected, read())
            row["export_bytes"] -= 1
            with self.assertRaisesRegex(ValueError, "byte count"):
                read()
            contents["export"] = b""
            row["export_bytes"] = 0
            with self.assertRaisesRegex(ValueError, "byte count"):
                read()
            row["cpu_ns"]["page"] = 0
            with self.assertRaisesRegex(ValueError, "invalid reader"):
                read()

    def test_page_headers_and_partial_last_page(self):
        with tempfile.TemporaryDirectory() as path:
            file = Path(path) / "project.bin"
            first = struct.pack("<QQ", 40, 2) + b"ok"
            last = struct.pack("<QQ", 1, 3) + b"end"
            file.write_bytes(first + last)
            READER["verify_pages"](file, 41)
            for malformed in (b"", first, first + first, first + last[:-1], first + last * 2):
                file.write_bytes(malformed)
                with self.assertRaises(ValueError):
                    READER["verify_pages"](file, 41)

    def test_missing_output_cannot_reuse_an_earlier_witness(self):
        with tempfile.TemporaryDirectory() as path:
            folder = Path(path)
            for name in READER["OPERATIONS"]:
                (folder / f"{name}.bin").write_bytes(b"old")
            row = dict(rows=16_000, projected_rows=16_000, history_start=0, history_end=16_000,
                       export_bytes=3, cpu_ns=dict(export=1, page=2, project=3))
            result = subprocess.CompletedProcess([], 0, json.dumps(row))
            with patch("subprocess.run", return_value=result), self.assertRaises(FileNotFoundError):
                READER["observe"](Path("reader"), "capture", "default", folder)


if __name__ == "__main__":
    unittest.main()
