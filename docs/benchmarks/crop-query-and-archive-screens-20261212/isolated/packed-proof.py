from pathlib import Path
import shutil,sys
w=Path(sys.argv[1]);d=w/'packed-proof'
shutil.copytree(w/'base',d,ignore=shutil.ignore_patterns('target'))
root=d/'crates/jterm_engine/src'
p=root/'grid.rs';s=p.read_text()
a=s.index('/// A freshly painted ASCII prefix followed entirely by default erase cells.')
b=s.index('const MAX_ASCII_REPAINT_BYTES',a)
s=s[:a]+'''/// A freshly painted ASCII prefix followed entirely by default erase cells.
/// Byte lanes 0–7 are span ends, followed by text length, span count, and
/// the plain row space flags. A stored certificate always has nonempty text.
#[derive(Clone, Copy)]
#[repr(transparent)]
struct AsciiArchiveCertificate(std::num::NonZeroU128);

impl AsciiArchiveCertificate {
    fn plain(text_len: usize, space_flags: u8) -> Self {
        let word = (text_len as u128) << 64 | (u128::from(space_flags) << 80);
        Self(std::num::NonZeroU128::new(word).expect("nonempty certified text"))
    }

    fn styled(ends: u64, span: usize, end: usize) -> Self {
        let shift = span * 8;
        let ends = ends & !(0xff << shift) | ((end as u64) << shift);
        let word = u128::from(ends) | ((end as u128) << 64) | (((span + 1) as u128) << 72);
        Self(std::num::NonZeroU128::new(word).expect("nonempty certified span"))
    }

    fn text_len(self) -> u16 {
        ((self.0.get() >> 64) as u8).into()
    }

    fn span_count(self) -> u8 {
        (self.0.get() >> 72) as u8
    }

    fn space_flags(self) -> u8 {
        (self.0.get() >> 80) as u8
    }

    fn span_mask(self) -> u64 {
        self.0.get() as u64
    }

    fn span_ends(self) -> [u8; 8] {
        self.span_mask().to_le_bytes()
    }
}

'''+s[b:]
s=s.replace('prefix.span_count != 0','prefix.span_count() != 0')
a=s.index('        let mut certificate = if col == 0',s.index('fn extend_styled_ascii_certificate'))
b=s.index('    #[inline]\n    fn overwrite_ascii_inner',a)
s=s[:a]+'''        if col == 0 {
            if self.archive_content_ends.get(row).copied() != Some(0)
                || (rendition.foreground == Color::Default && rendition.background == Color::Default)
            {
                return None;
            }
            return Some(AsciiArchiveCertificate::styled(0, 0, end));
        }
        let previous = self.ascii_archive.get(row).copied().flatten()?;
        if previous.span_count() == 0 || usize::from(previous.text_len()) != col {
            return None;
        }
        let cell = self.get(row, col - 1);
        let same_pen = cell.foreground.tag() == rendition.foreground.tag()
            && cell.background.tag() == rendition.background.tag()
            && (cell.flags.0 ^ rendition.flags.0) & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0;
        let span = usize::from(previous.span_count()) - usize::from(same_pen);
        (span < 8).then(|| AsciiArchiveCertificate::styled(previous.span_mask(), span, end))
    }

'''+s[b:]
s=s.replace('''                self.ascii_archive[row] = Some(AsciiArchiveCertificate {
                    text_len: bytes.len() as u16,
                    space_flags,
                    span_count: 0,
                    span_ends: [0; 8],
                });''','''                self.ascii_archive[row] =
                    Some(AsciiArchiveCertificate::plain(bytes.len(), space_flags));''',1)
s=s.replace('usize::from(certificate.text_len)','usize::from(certificate.text_len())',1)
s=s.replace('if certificate.span_count != 0','if certificate.span_count() != 0',1)
s=s.replace('if certificate.span_count >= 2','if certificate.span_count() >= 2',1)
s=s.replace('let ends = &certificate.span_ends[..usize::from(certificate.span_count)];','let span_ends = certificate.span_ends();\n                        let ends = &span_ends[..usize::from(certificate.span_count())];',1)
s=s.replace('| certificate.space_flags','| certificate.space_flags()',1)
s=s.replace('reflow_content_len: certificate.text_len,','reflow_content_len: certificate.text_len(),',1)
p.write_text(s)
p=root/'grid/ascii_scroll_padding_tests.rs'
s=p.read_text().replace('''                self.ascii_archive[row] = Some(AsciiArchiveCertificate {
                    text_len: bytes.len() as u16,
                    space_flags,
                    span_count: 0,
                    span_ends: [0; 8],
                });''','''                self.ascii_archive[row] =
                    Some(AsciiArchiveCertificate::plain(bytes.len(), space_flags));''',1)
p.write_text(s)
p=root/'grid/ascii_archive_tests.rs'
s=p.read_text().replace('cert.span_count','cert.span_count()').replace('cert.span_ends','cert.span_ends()')
p.write_text(s)
p=root/'grid/shift_specialization_tests.rs'
s=p.read_text().replace('v.text_len, v.space_flags','v.text_len(), v.space_flags()')
p.write_text(s)
