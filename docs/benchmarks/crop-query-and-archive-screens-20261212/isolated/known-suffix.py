from pathlib import Path
import shutil,sys
w=Path(sys.argv[1])
f=Path('crates/jterm_engine/src/grid.rs')
for name,base in [('known-suffix','base'),('known-suffix-trusted','palette-validated')]:
 d=w/name
 shutil.copytree(w/base,d,ignore=shutil.ignore_patterns('target'))
 p=d/f
 s=p.read_text()
 a=s.index('        let changed = self.overwrite_ascii_inner::<false>(',s.index('    fn overwrite_ascii_styled'))
 b=s.index('        if let Some(certificate) = styled',a)
 s=s[:a]+'''        let changed = if styled.is_some() && self.fresh_copy_rows.get(row) != Some(&true) {
            // The certificate establishes a narrow prefix and default suffix,
            // so this append cannot repair a preceding or following wide cell.
            let columns = col..col + bytes.len();
            self.record_resized_wrap_rewrite(row, columns.clone());
            self.erase_annotations(row, columns.clone());
            self.prepare_row_paint(row, columns.clone());
            let offset = self.cells.physical_offset(row * self.cols);
            let cells = &mut self.cells.storage[offset + col..offset + columns.end];
            Self::write_ascii_cells::<false>(cells, bytes, rendition, self.track_printed_spaces, char::from);
            columns
        } else {
            self.overwrite_ascii_inner::<false>(
                row,
                col,
                bytes,
                rendition,
                blank,
                AsciiOverwritePolicy::SharedScreen,
            )
        };
'''+s[b:]
 p.write_text(s)
