use super::*;
use crate::grid::{ScrollbackContent, ARCHIVE_SCRATCH_LIMIT};

fn fresh(cells: &[TerminalCell], wrapped: bool) -> ScrollbackLine {
    ScrollbackLine::compress_with_policy(cells, wrapped, false, None, true)
}
fn data(line: &ScrollbackLine) -> &[u8] {
    let ScrollbackContent::Encoded(bytes) = line.content() else {
        panic!("expected encoded row")
    };
    bytes
}
fn exact(a: &ScrollbackLine, b: &ScrollbackLine) {
    assert_eq!(data(a), data(b));
    assert_eq!(a.decompress(), b.decompress());
    assert_eq!(a.archive_flags, b.archive_flags);
    assert_eq!(a.is_wrapped, b.is_wrapped);
    assert_eq!(a.reflow_content_len, b.reflow_content_len);
    assert_eq!(a.reflow_wide_continuations, b.reflow_wide_continuations);
    assert_eq!(
        a.reflow_wide_continuations.capacity(),
        b.reflow_wide_continuations.capacity()
    );
    assert_eq!(a.retained_bytes(), b.retained_bytes());
    assert_eq!(a.raw_row_id, b.raw_row_id);
}
fn ascii(version: u8) -> Vec<TerminalCell> {
    let text = b"0000 worker loaded archives for metadata parity across colored row spans.";
    let pen = TerminalCell {
        foreground: Color::Rgb(22, 54, 178),
        ..TerminalCell::default()
    };
    let fill = if version == 2 {
        pen
    } else {
        TerminalCell::default()
    };
    let mut cells = vec![fill; 96];
    for (index, &byte) in text.iter().enumerate() {
        let styled = version != 3 || (5..11).contains(&index);
        cells[index] = TerminalCell {
            character: char::from(byte),
            ..if styled { pen } else { TerminalCell::default() }
        };
        cells[index].flags.set_bold(styled);
        if byte == b' ' {
            cells[index].flags.mark_untracked_drawn_space();
        }
    }
    assert_eq!(data(&fresh(&cells, false))[2], version);
    cells
}
fn warm(cache: &mut WideArchiveCache, cells: &[TerminalCell], wrapped: bool) {
    let line = fresh(cells, wrapped);
    for _ in 0..3 {
        cache.observe(cells, &line, ARCHIVE_SCRATCH_LIMIT, cells.len());
    }
    assert!(cache.ascii_template.is_some());
}
#[test]
fn ascii_templates_keep_exact_bytes_and_charges_across_patches() {
    for version in [1, 2, 3] {
        for wrapped in [false, true] {
            let source = ascii(version);
            let mut cache = WideArchiveCache::default();
            warm(&mut cache, &source, wrapped);
            for value in 0..32 {
                let mut next = source.clone();
                for (cell, byte) in next.iter_mut().zip(format!("{value:04}").bytes()) {
                    cell.character = char::from(byte);
                }
                exact(
                    &cache.reuse(&next, wrapped, next.len()).unwrap(),
                    &fresh(&next, wrapped),
                );
            }
            let positions: Vec<_> = source
                .iter()
                .enumerate()
                .filter_map(|(i, c)| (c.character != ' ').then_some(i))
                .collect();
            for count in [
                0,
                1,
                MAX_SCALAR_PATCHES - 1,
                MAX_SCALAR_PATCHES,
                MAX_SCALAR_PATCHES + 1,
            ] {
                let mut next = source.clone();
                for &column in &positions[..count] {
                    next[column].character = '~';
                }
                match cache.reuse(&next, wrapped, next.len()) {
                    Some(line) => exact(&line, &fresh(&next, wrapped)),
                    None => assert_eq!(count, MAX_SCALAR_PATCHES + 1),
                }
            }
            for scalar in ['\0', '\x1b', '\x7f', 'é', ' '] {
                let mut next = source.clone();
                next[0].character = scalar;
                assert!(cache.reuse(&next, wrapped, next.len()).is_none());
            }
            for column in [0, 7, 95] {
                let mut next = source.clone();
                next[column].foreground = Color::Blue;
                assert!(cache.reuse(&next, wrapped, next.len()).is_none());
            }
        }
    }
}
#[test]
fn ascii_template_rechecks_legacy_rle_admission() {
    let text = "A".repeat(25) + "BCDEFGH";
    let mut cells = vec![TerminalCell::default(); 96];
    for (cell, ch) in cells.iter_mut().zip(text.chars()) {
        cell.character = ch;
        cell.foreground = Color::Rgb(1, 2, 3);
        cell.flags.set_bold(true);
    }
    assert_eq!(data(&fresh(&cells, false))[2], 1);
    let mut cache = WideArchiveCache::default();
    warm(&mut cache, &cells, false);
    for cell in &mut cells[..text.len()] {
        cell.character = 'A';
    }
    assert!(cache.reuse(&cells, false, cells.len()).is_none());
    assert!(!data(&fresh(&cells, false)).starts_with(&[0, b'S']));
}
fn wide() -> Vec<TerminalCell> {
    let mut cells = vec![TerminalCell::default(); 96];
    for (cell, ch) in cells.iter_mut().zip("0000 ".chars()) {
        cell.character = ch;
    }
    for index in 0..18 {
        let at = 5 + index * 2;
        cells[at].character = '界';
        cells[at].foreground = Color::Rgb(22, 54, 178);
        cells[at].flags.set_wide(true);
        cells[at + 1].flags.set_wide_continuation(true);
    }
    cells
}

#[test]
fn rgb_wide_template_keeps_exact_archive_across_sparse_and_dense_edits() {
    let mut source = wide();
    for cell in &mut source[..41] {
        cell.foreground = Color::Rgb(25, 56, 177);
        cell.background = Color::Rgb(40, 72, 10);
    }
    for wrapped in [false, true] {
        let original = fresh(&source, wrapped);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&source, &original, ARCHIVE_SCRATCH_LIMIT, source.len());
        }
        assert!(cache.template.is_some());
        for count in 0..=MAX_SCALAR_PATCHES + 1 {
            let mut changed = source.clone();
            for cell in changed[5..].iter_mut().step_by(2).take(count) {
                cell.character = '語';
            }
            exact(
                &cache.reuse(&changed, wrapped, changed.len()).unwrap(),
                &fresh(&changed, wrapped),
            );
        }
        for column in [0, 7, 40] {
            let mut changed = source.clone();
            changed[column].background = Color::Indexed(9);
            assert!(cache.reuse(&changed, wrapped, changed.len()).is_none());
        }
    }
}

#[test]
fn interleaved_wide_template_patches_twelve_scalars() {
    let mut source = vec![TerminalCell::default(); 120];
    for (group, cells) in source[..80].chunks_exact_mut(5).enumerate() {
        for (cell, character) in cells.iter_mut().zip(['r', '界', ' ', 'x', 'y']) {
            cell.character = character;
            cell.foreground = Color::Indexed((group % 4) as u8);
        }
        cells[1].flags.set_wide(true);
        cells[2].flags.set_wide_continuation(true);
    }

    for wrapped in [false, true] {
        let original = fresh(&source, wrapped);
        assert_eq!(data(&original)[5], 12);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&source, &original, ARCHIVE_SCRATCH_LIMIT, 80);
        }
        let template = cache.template.as_ref().unwrap();
        assert!(!template.varied_text);
        assert!(!dense_wide_row(template.active_columns, 16));
        assert_eq!(usize::from(template.safe_patches), MAX_SCALAR_PATCHES);

        let mut changed = source.clone();
        for group in 0..MAX_SCALAR_PATCHES {
            changed[group * 5 + 1].character = '語';
        }
        let expected = fresh(&changed, wrapped);
        exact(&cache.reuse(&changed, wrapped, 80).unwrap(), &expected);

        changed[MAX_SCALAR_PATCHES * 5 + 1].character = '語';
        assert!(cache.reuse(&changed, wrapped, 80).is_none());
    }
}

fn footprint(cache: &WideArchiveCache) -> usize {
    [&cache.template, &cache.ascii_template]
        .into_iter()
        .flatten()
        .map(|t| WideTemplate::bytes_for(&t.explicit_cells, &t.line))
        .sum()
}
#[test]
fn ascii_and_wide_examples_interleave_within_one_archive_budget() {
    let sources = [wide(), ascii(3)];
    let mut cache = WideArchiveCache::default();
    for round in 0..32 {
        for source in &sources {
            let mut cells = source.clone();
            for (cell, byte) in cells.iter_mut().zip(format!("{round:04}").bytes()) {
                cell.character = char::from(byte);
            }
            let expected = fresh(&cells, false);
            if let Some(actual) = cache.reuse(&cells, false, cells.len()) {
                exact(&actual, &expected);
            } else {
                cache.observe(&cells, &expected, ARCHIVE_SCRATCH_LIMIT, cells.len());
            }
            assert!(footprint(&cache) <= ARCHIVE_SCRATCH_LIMIT);
        }
    }
    assert!(cache.template.is_some());
    assert!(cache.ascii_template.is_some());
    let wide_cost = {
        let t = cache.template.as_ref().unwrap();
        WideTemplate::bytes_for(&t.explicit_cells, &t.line)
    };
    cache.retain_within(wide_cost);
    assert!(cache.template.is_some());
    assert!(cache.ascii_template.is_none());
    cache.retain_within(0);
    assert!(cache.template.is_none());
    assert_eq!(footprint(&cache), 0);
}
