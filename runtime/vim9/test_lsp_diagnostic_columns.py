#!/usr/bin/env python3
"""Real bridge diagnostics keep LSP UTF-16 positions and source byte columns."""

import json
from pathlib import Path
import tempfile
import unittest

from test_bridge import Editor, VIM


class DiagnosticEditor(Editor):
    """Run the actual bridge with a deterministic local diagnostics provider."""

    def __init__(self, root: Path):
        provider = root / "autoload" / "lsp" / "diag.vim"
        provider.parent.mkdir(parents=True)
        provider.write_text(
            "function! lsp#diag#GetDiagsForBuf(bufnr) abort\n"
            "  return g:column_test_diagnostics\n"
            "endfunction\n", encoding="utf-8")
        super().__init__(root, vimrc_extra="let g:column_test_diagnostics = []\n"
                                          "source autoload/lsp/diag.vim\n")

    @staticmethod
    def columns(state):
        return {int(item["text"].split()[1]): item["column"] for item in state["diagnostics"]}

    def publish(self, text, positions):
        fixture = self.root / "diagnostics.json"
        fixture.write_text(json.dumps({
            "text": text,
            "items": [{"range": {"start": {"line": 0, "character": position}},
                       "severity": 2, "message": "offset " + str(position)}
                      for position in positions],
        }, ensure_ascii=False), encoding="utf-8")
        self.ex("let g:column_fixture = json_decode(join(readfile('diagnostics.json'))) | "
                "call setline(1, g:column_fixture.text) | "
                "let g:column_test_diagnostics = g:column_fixture.items | "
                "doautocmd User LspDiagsUpdated")
        return self.columns(self.snapshot())


@unittest.skipUnless(VIM, "Install Vim 9 for LSP diagnostic column tests")
class LspDiagnosticColumnTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="vim9-lsp-columns-")
        self.addCleanup(directory.cleanup)
        editor = DiagnosticEditor(Path(directory.name))
        self.addCleanup(editor.close)
        self.publish = editor.publish

    def test_utf16_codepoints_include_combining_marks_and_surrogate_boundaries(self):
        # Byte lengths: a=1, 中=3, 😀=4, e=1, combining accent=2, z=1.
        self.assertEqual(self.publish("a中😀éz", range(9)),
                         {0: 1, 1: 2, 2: 5, 3: 5, 4: 9,
                          5: 10, 6: 12, 7: 13, 8: 13})

    def test_long_line_positions_are_exact_and_clamp_to_eol(self):
        prefix = "中😀é" * 1000
        length = len(prefix.encode("utf-8"))
        self.assertEqual(self.publish(prefix + "tail", (4999, 5000, 5004, 9000)),
                         {4999: length - 1, 5000: length + 1,
                          5004: length + 5, 9000: length + 5})

    def test_out_of_order_offsets_through_joiners_and_supplementary_characters(self):
        text = "A中👩‍💻é🇨🇳𐐷" * 8
        columns = [1]
        for character in text:
            if len(character.encode("utf-16-le")) == 4:
                # The boundary inside a surrogate pair maps to its first byte.
                columns.append(columns[-1])
            columns.append(columns[-1] + len(character.encode("utf-8")))
        expected = dict(enumerate(columns))
        expected.update({-1: 1, 2 ** 32: columns[-1]})
        self.assertEqual(self.publish(text, reversed(expected)), expected)

    def test_empty_line_and_buffer_edits_refresh_the_same_source(self):
        self.assertEqual(self.publish("", (0, 1, 5)), {0: 1, 1: 1, 5: 1})
        self.assertEqual(self.publish("😀", (0, 1, 2, 3)),
                         {0: 1, 1: 1, 2: 5, 3: 5})
        self.assertEqual(self.publish("中", (0, 1, 2)), {0: 1, 1: 4, 2: 4})


if __name__ == "__main__":
    unittest.main(verbosity=2)
