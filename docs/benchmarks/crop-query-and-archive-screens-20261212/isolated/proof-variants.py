from pathlib import Path
import shutil,sys
w=Path(sys.argv[1])
sub=Path('crates/jterm_engine/src')
for name in ('palette-validated','reuse-pen-validation','text-ring'):
 d=w/name
 shutil.copytree(w/'base',d,ignore=shutil.ignore_patterns('target'))
 p=d/sub/'grid.rs'
 s=p.read_text()
 if name=='palette-validated':
  s=s.replace('return self.overwrite_ascii_styled(row, col, bytes, rendition, blank);','return self.overwrite_ascii_styled::<true>(row, col, bytes, rendition, blank);',1)
  s=s.replace('self.overwrite_ascii_styled(row, col, bytes, rendition, blank);','self.overwrite_ascii_styled::<false>(row, col, bytes, rendition, blank);',1)
  s=s.replace('    fn overwrite_ascii_styled(','    fn overwrite_ascii_styled<const CHECK_TEXT: bool>(',1)
  s=s.replace('self.extend_styled_ascii_certificate(row, col, bytes, &rendition)','self.extend_styled_ascii_certificate::<CHECK_TEXT>(row, col, bytes, &rendition)',1)
  s=s.replace('    fn extend_styled_ascii_certificate(','    fn extend_styled_ascii_certificate<const CHECK_TEXT: bool>(',1)
  s=s.replace("            || crate::parser::printable_ascii_prefix(bytes) != bytes.len()", "            || (CHECK_TEXT && crate::parser::printable_ascii_prefix(bytes) != bytes.len())",1)
  a=s.index('        let mut certificate =',s.index('fn extend_styled_ascii_certificate'))
  s=s[:a]+'        debug_assert_eq!(crate::parser::printable_ascii_prefix(bytes), bytes.len());\n'+s[a:]
 elif name=='reuse-pen-validation':
  a=s.index('    fn extend_styled_ascii_certificate')
  tail=s[a:]
  tail=tail.replace('''            || !compact_ascii_spans::named_pen(rendition)
''','''            || !rendition.hyperlink_id.is_none()
''',1)
  tail=tail.replace('''            if self.archive_content_ends.get(row).copied() != Some(0)
''','''            if self.archive_content_ends.get(row).copied() != Some(0)
                || !compact_ascii_spans::named_pen(rendition)
''',1)
  tail=tail.replace('''                previous.span_count -= 1;
            }
            previous''','''                previous.span_count -= 1;
            } else if !compact_ascii_spans::named_pen(rendition) {
                return None;
            }
            previous''',1)
  s=s[:a]+tail
 else:
  a=s.index('const MAX_ASCII_REPAINT_BYTES')
  s=s[:a]+'''#[derive(Clone)]
struct StyledAsciiRow {
    bytes: [u8; 128],
    len: usize,
}

impl Default for StyledAsciiRow {
    fn default() -> Self {
        Self { bytes: [0; 128], len: 0 }
    }
}

#[derive(Clone, Default)]
struct StyledAsciiText {
    rows: Vec<StyledAsciiRow>,
    first: usize,
}

impl StyledAsciiText {
    fn clear(&mut self) {
        self.rows.clear();
        self.first = 0;
    }

    fn slot(&self, row: usize) -> usize {
        let index = self.first + row;
        if index < self.rows.len() {
            index
        } else {
            index - self.rows.len()
        }
    }

    fn append(&mut self, rows: usize, row: usize, col: usize, bytes: &[u8]) {
        if self.rows.is_empty() {
            if col != 0 || rows > MAX_ASCII_REPAINT_ROWS {
                return;
            }
            self.rows.resize_with(rows, StyledAsciiRow::default);
        }
        let slot = self.slot(row);
        let text = &mut self.rows[slot];
        if col == 0 || text.len == col {
            let end = col + bytes.len();
            text.bytes[col..end].copy_from_slice(bytes);
            text.len = end;
        }
    }

    fn get(&self, row: usize, len: usize) -> Option<&[u8]> {
        if self.rows.is_empty() {
            return None;
        }
        let text = &self.rows[self.slot(row)];
        (text.len == len).then(|| &text.bytes[..len])
    }

    fn shift(&mut self, direction: RegionDirection, count: usize) {
        let rows = self.rows.len();
        self.first = self.slot(match direction {
            RegionDirection::Up => count,
            RegionDirection::Down => rows - count,
        });
    }
}

'''+s[a:]
  s=s.replace('    ascii_archive: Vec<Option<AsciiArchiveCertificate>>,','    ascii_archive: Vec<Option<AsciiArchiveCertificate>>,\n    styled_ascii_text: StyledAsciiText,',1)
  s=s.replace('            ascii_archive: Vec::new(),','            ascii_archive: Vec::new(),\n            styled_ascii_text: StyledAsciiText::default(),',1)
  s=s.replace('''        self.ascii_archive.clear();
        self.ascii_repaints.clear();''','''        self.ascii_archive.clear();
        self.styled_ascii_text.clear();
        self.ascii_repaints.clear();''')
  s=s.replace('''                self.ascii_archive[row] = Some(certificate);''','''                self.ascii_archive[row] = Some(certificate);
                self.styled_ascii_text.append(self.rows, row, col, bytes);''',1)
  s=s.replace('''                            compact_ascii_spans::encode_certified_named(&cells[..text_len], ends)''','''                            compact_ascii_spans::encode_certified_named_with_text(
                                &cells[..text_len],
                                ends,
                                self.styled_ascii_text.get(row, text_len),
                            )''',1)
  a=s.index('        let (source, target, blank_rows) = match direction',s.index('    fn shift_rows_general'))
  s=s[:a]+'''        if !self.styled_ascii_text.rows.is_empty() {
            if height == self.rows && count < height {
                self.styled_ascii_text.shift(direction, count);
            } else {
                self.styled_ascii_text.clear();
            }
        }
'''+s[a:]
  codec=d/sub/'grid/compact_ascii_spans.rs'
  t=codec.read_text()
  t=t.replace('''pub(super) fn encode_certified_named(
    cells: &[TerminalCell],
    ends: &[u8],
) -> Option<(Box<[u8]>, u16, u128)> {''','''pub(super) fn encode_certified_named_with_text(
    cells: &[TerminalCell],
    ends: &[u8],
    text: Option<&[u8]>,
) -> Option<(Box<[u8]>, u16, u128)> {''',1)
  a=t.index('    let mut text = [0; STAGED_CELLS];',t.index('pub(super) fn encode_certified_named_with_text'))
  b=t.index('    let mut records',a)
  t=t[:a]+'''    let mut scratch = [0; STAGED_CELLS];
    let text = if let Some(text) = text {
        debug_assert!(text.iter().zip(cells).all(|(&byte, cell)| char::from(byte) == cell.character));
        text
    } else {
        for (target, cell) in scratch.iter_mut().zip(cells) {
            debug_assert!(matches!(cell.character, ' '..='~'));
            *target = cell.character as u8;
        }
        &scratch[..cells.len()]
    };
'''+t[b:]
  t=t.replace('write_named_drawn(&text[..cells.len()], &records[..ends.len()], flags, true)','write_named_drawn(text, &records[..ends.len()], flags, true)',1)
  codec.write_text(t)
 p.write_text(s)
