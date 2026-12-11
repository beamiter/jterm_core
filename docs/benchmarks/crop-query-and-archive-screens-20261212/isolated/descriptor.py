from pathlib import Path
import shutil,sys
w=Path(sys.argv[1]); f=Path('crates/jterm_engine/src/grid.rs')
base=(w/'base'/f).read_text()
for name in ('inline-proof','span-index','span-index-trusted'):
 d=w/name
 shutil.copytree(w/'base',d,ignore=shutil.ignore_patterns('target'))
 s=base
 if name=='inline-proof':
  s=s.replace('    #[inline(never)]\n    fn extend_styled_ascii_certificate','    #[inline(always)]\n    fn extend_styled_ascii_certificate',1)
 else:
  a=s.index('        let styled = if bytes.is_empty()',s.index('    fn overwrite_ascii_styled('))
  b=s.index('        let changed = self.overwrite_ascii_inner',a)
  s=s[:a]+'''        let previous = if col == 0 {
            None
        } else {
            self.ascii_archive.get(row).and_then(Option::as_ref)
        };
        let styled = self.styled_ascii_span(row, col, bytes, &rendition, previous).map(|index| {
            let mut certificate = previous.copied().unwrap_or(AsciiArchiveCertificate {
                text_len: 0,
                space_flags: 0,
                span_count: 0,
                span_ends: [0; 8],
            });
            let end = (col + bytes.len()) as u8;
            certificate.span_ends[usize::from(index)] = end;
            certificate.span_count = index + 1;
            certificate.text_len = u16::from(end);
            certificate
        });
'''+s[b:]
  a=s.index('    #[inline(never)]\n    fn extend_styled_ascii_certificate')
  b=s.index('    #[inline]\n    fn overwrite_ascii_inner',a)
  s=s[:a]+'''    #[inline(never)]
    fn styled_ascii_span(
        &self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: &TerminalCell,
        previous: Option<&AsciiArchiveCertificate>,
    ) -> Option<u8> {
        let end = col.checked_add(bytes.len())?;
        if end > 128
            || bytes.is_empty()
            || self.archive_content_ends.is_empty()
            || self.track_printed_spaces
            || !compact_ascii_spans::named_pen(rendition)
            || rendition.flags.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT | WIDE_BIT | WIDE_CONT_BIT) != 0
            || crate::parser::printable_ascii_prefix(bytes) != bytes.len()
        {
            return None;
        }
        if col == 0 {
            return (self.archive_content_ends.get(row).copied() == Some(0)
                && (rendition.foreground != Color::Default || rendition.background != Color::Default))
                .then_some(0);
        }
        let previous = previous?;
        if previous.span_count == 0 || usize::from(previous.text_len) != col {
            return None;
        }
        // A certified row ends in its current pen. Its space bits describe
        // occupancy and do not participate in the comparison.
        let edge = self.get(row, col - 1);
        if edge.foreground.tag() == rendition.foreground.tag()
            && edge.background.tag() == rendition.background.tag()
            && (edge.flags.0 ^ rendition.flags.0) & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0
        {
            Some(previous.span_count - 1)
        } else {
            (previous.span_count < previous.span_ends.len() as u8).then_some(previous.span_count)
        }
    }

'''+s[b:]
  if name.endswith('trusted'):
   s=s.replace('return self.overwrite_ascii_styled(row, col, bytes, rendition, blank);','return self.overwrite_ascii_styled::<true>(row, col, bytes, rendition, blank);',1)
   s=s.replace('self.overwrite_ascii_styled(row, col, bytes, rendition, blank);','self.overwrite_ascii_styled::<false>(row, col, bytes, rendition, blank);',1)
   s=s.replace('fn overwrite_ascii_styled(','fn overwrite_ascii_styled<const CHECK_TEXT: bool>(',1)
   s=s.replace('self.styled_ascii_span(row, col, bytes, &rendition, previous)','self.styled_ascii_span::<CHECK_TEXT>(row, col, bytes, &rendition, previous)',1)
   s=s.replace('fn styled_ascii_span(','fn styled_ascii_span<const CHECK_TEXT: bool>(',1)
   i=s.index('fn styled_ascii_span')
   s=s[:i]+s[i:].replace('|| crate::parser::printable_ascii_prefix(bytes) != bytes.len()','|| (CHECK_TEXT && crate::parser::printable_ascii_prefix(bytes) != bytes.len())',1)
   s=s[:i]+s[i:].replace('        if col == 0 {','        debug_assert_eq!(crate::parser::printable_ascii_prefix(bytes), bytes.len());\n        if col == 0 {',1)
 (d/f).write_text(s)
