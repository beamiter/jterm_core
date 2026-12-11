from pathlib import Path
import shutil,sys
w=Path(sys.argv[1])
d=w/'compact-key'
shutil.copytree(w/'base',d,ignore=shutil.ignore_patterns('target'))
p=d/'crates/jterm_engine/src/grid.rs'
s=p.read_text().replace('''    text_len: u16,
    space_flags: u8,
    span_count: u8,
    span_ends: [u8; 8],
''','''    text_len: u8,
    span_count: u8,
    // Plain certificates store archive space flags. Styled certificates
    // store a known palette pen when the raw attributes fit the key.
    detail: u16,
    span_ends: [u8; 8],
''',1)
a=s.index('const MAX_ASCII_REPAINT_BYTES')
s=s[:a]+'''impl AsciiArchiveCertificate {
    fn named_pen_key(cell: &TerminalCell) -> u16 {
        let foreground = cell.foreground.tag();
        let background = cell.background.tag();
        if foreground > 31 || background > 31 || cell.flags.0 & !BOLD_BIT != 0 {
            return 0;
        }
        (1 << 15)
            | u16::from(foreground)
            | (u16::from(background) << 5)
            | (u16::from(cell.flags.bold()) << 10)
    }
}

'''+s[a:]
a=s.index('        let mut certificate = if col == 0',s.index('fn extend_styled_ascii_certificate'))
s=s[:a]+'''        let pen = AsciiArchiveCertificate::named_pen_key(rendition);
'''+s[a:]
s=s.replace('''                space_flags: 0,
                span_count: 0,''','''                detail: 0,
                span_count: 0,''',1)
a=s.index('            // A certified row ends in its current pen.')
b=s.index('            previous\n',a)
s=s[:a]+'''            let same_pen = if pen != 0 && previous.detail != 0 {
                pen == previous.detail
            } else {
                let cell = self.get(row, col - 1);
                cell.foreground.tag() == rendition.foreground.tag()
                    && cell.background.tag() == rendition.background.tag()
                    && (cell.flags.0 ^ rendition.flags.0) & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0
            };
            if same_pen {
                previous.span_count -= 1;
            }
'''+s[b:]
s=s.replace('certificate.text_len = end as u16;', 'certificate.text_len = end as u8;\n        certificate.detail = pen;',1)
s=s.replace('''                    text_len: bytes.len() as u16,
                    space_flags,
''','''                    text_len: bytes.len() as u8,
                    detail: u16::from(space_flags),
''',1)
s=s.replace('| certificate.space_flags','| certificate.detail as u8',1)
s=s.replace('reflow_content_len: certificate.text_len,','reflow_content_len: u16::from(certificate.text_len),',1)
p.write_text(s)
p=d/'crates/jterm_engine/src/grid/ascii_scroll_padding_tests.rs'
s=p.read_text().replace('''                    text_len: bytes.len() as u16,
                    space_flags,
''','''                    text_len: bytes.len() as u8,
                    detail: u16::from(space_flags),
''',1)
p.write_text(s)
p=d/'crates/jterm_engine/src/grid/shift_specialization_tests.rs'
s=p.read_text().replace('v.space_flags','v.detail')
p.write_text(s)
