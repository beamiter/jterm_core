use super::*;
use crate::history_search::{HistorySearch, HistorySearchProgress, WorkStep};
use crate::terminal::Terminal;

// Unit probes build their own mask. A real cursor shares one across all steps.
impl Entry {
    fn missing(&self, query: &[u8]) -> bool {
        self.missing_literal(query, &QueryBytes::new(query))
    }

    fn excludes(&self, query: &[u8], newer: &[u8], adjacent: Option<&Self>) -> bool {
        self.excludes_literal(query, &QueryBytes::new(query), newer, adjacent, || true)
    }
}

impl WindowHints {
    fn excluded_bytes(
        &self,
        end: u64,
        following: bool,
        cap: usize,
        query: &str,
        newer: &str,
    ) -> Option<usize> {
        self.excluded_window_bytes(
            end,
            following,
            cap,
            (query, &QueryBytes::new(query.as_bytes())),
            newer,
            || true,
        )
    }
}

#[test]
fn every_interior_and_straddling_utf8_match_remains_possible() {
    let mut text = String::from("abc! e\u{301} 京 👩\u{200d}🔬 an overlapping ababababababa ");
    text.push_str(&"AÉ界🚇z".repeat(9));
    for split in text.char_indices().map(|(n, _)| n).chain([text.len()]) {
        let (left, right) = text.split_at(split);
        let entry = Entry::build(99, true, left, RowWidths::default(), IndexFor::Longer).unwrap();
        for (start, _) in left.char_indices() {
            for end in (start + MIN_QUERY)..=text.len().min(start + 128) {
                if !text.is_char_boundary(end) {
                    continue;
                }
                let q = &text.as_bytes()[start..end];
                assert!(
                    !entry.excludes(q, &right.as_bytes()[..right.len().min(q.len() - 1)], None),
                    "split {split}, match {start}..{end}"
                );
            }
        }
    }
}

fn seed(t: &Terminal) {
    let mut q = HistorySearch::new("unrelated probe for missing data".into(), 64 * 1024).unwrap();
    while !matches!(q.step(t).unwrap(), HistorySearchProgress::End) {}
}

fn boundary(soft: bool) -> Terminal {
    let mut t = Terminal::new(1, 16).unwrap();
    t.enable_grapheme_clusters();
    t.enable_primary_reflow();
    t.set_history_row_limit(256);
    t.feed("x界e\u{301} \r\n".repeat(63).as_bytes()).unwrap();
    t.feed(b"abcdefghijklmXYZ").unwrap();
    if !soft {
        t.feed(b"\r\n").unwrap();
    }
    t.feed("中文🔵 here\r\n".as_bytes()).unwrap();
    t.feed(b"abcdefg       \r\n".repeat(63).as_slice()).unwrap();
    assert_eq!(t.history_rows(), 128);
    seed(&t);
    t
}

fn signature(step: Result<WorkStep, String>) -> String {
    match step {
        Ok(WorkStep::Progress(p, w)) => format!("{p:?} {w:?}"),
        Ok(WorkStep::Limited(w)) => format!("limited {w:?}"),
        Err(e) => e,
    }
}

fn compare(t: &Terminal, needle: &str, window: usize) -> usize {
    let search = || HistorySearch::new(needle.to_owned(), window).unwrap();
    let (mut fast, mut control) = (search(), search());
    let mut hits = 0;
    for i in 0..2048 {
        let (rows, bytes) = match i % 8 {
            2 => (0, window),
            3 => (64, needle.len()),
            6 => (32, window),
            _ => (128, window),
        };
        let step = fast.work_step(t, rows, bytes);
        let reference = {
            // Contention must always use the ordinary scan.
            let _busy = t.history_hints().0.lock().unwrap();
            control.work_step(t, rows, bytes)
        };
        let done = matches!(
            step,
            Ok(WorkStep::Progress(HistorySearchProgress::End, _)) | Err(_)
        );
        if matches!(
            step,
            Ok(WorkStep::Progress(HistorySearchProgress::Match(_), _))
        ) {
            hits += 1;
        }
        assert_eq!(signature(step), signature(reference), "{needle:?} step {i}");
        assert_eq!(fast.offset, control.offset);
        assert_eq!(fast.newer_prefix, control.newer_prefix);
        if done {
            return hits;
        }
    }
    panic!("search failed to advance");
}

#[test]
fn prefix_reads_stop_at_scalar_boundaries_even_in_padded_wrapped_rows() {
    let mut t = Terminal::new(1, 16).unwrap();
    t.enable_grapheme_clusters();
    t.enable_primary_reflow();
    t.set_history_row_limit(256);
    t.feed("a               界e\u{301}🙂\r\n\r\n".repeat(5).as_bytes())
        .unwrap();
    let mut prefix = String::from("from the previous window");
    let mut scratch = String::new();
    for following in [true, false] {
        for end in 1..=t.history_rows() {
            let (revision, full) = t.history_search_text(0..end, following, 8192).unwrap();
            for cap in 0..=full.len() + 1 {
                assert_eq!(
                    t.format_search_window::<true>(
                        0..end,
                        following,
                        cap,
                        &mut prefix,
                        &mut scratch,
                        &mut RowWidths::default(),
                    ),
                    Some(revision)
                );
                let mut keep = cap.min(full.len());
                while !full.is_char_boundary(keep) {
                    keep -= 1;
                }
                assert_eq!(prefix, &full[..keep], "end {end} cap {cap}");
            }
        }
    }
}

#[test]
fn cross_window_prefix_must_try_longer_suffixes_after_a_false_start() {
    let mut t = Terminal::new(1, 16).unwrap();
    t.set_history_row_limit(256);
    t.feed(&b"older\r\n".repeat(63)).unwrap();
    t.feed(b"abcdefghijklmXYZabacabc\r\n").unwrap();
    t.feed(&b"newer\r\n".repeat(63)).unwrap();
    assert_eq!(t.history_rows(), 128);
    seed(&t);
    // The three-byte suffix "abc" starts with the right byte but fails
    // the full comparison. The seven-byte suffix "abacabc" matches.
    assert_eq!(compare(&t, "XYZabacabc", 8192), 1);
    assert_eq!(compare(&t, "XYZabacabb", 8192), 0);
}

#[test]
fn indexed_history_preserves_cross_window_matches_and_work_charges() {
    for soft in [true, false] {
        let t = boundary(soft);
        assert_eq!(compare(&t, "XYZ中文🔵", 8192), usize::from(soft));
        for needle in [
            "absent-1",
            "abcdefg",
            "中文",
            "abcdefg    ",
            "x界e\u{301}",
            "unmatched 🌍",
            "e",
            "ab",
        ] {
            for limit in [64, 193, 4096] {
                compare(&t, needle, limit);
            }
        }
    }
}

#[test]
fn short_queries_keep_utf8_matches_on_both_sides_of_a_soft_wrap() {
    for (left, right) in [("Z", "é"), ("é", "Z")] {
        for soft in [true, false] {
            let mut t = Terminal::new(1, 16).unwrap();
            t.enable_grapheme_clusters();
            t.enable_primary_reflow();
            t.set_history_row_limit(256);
            t.feed("中\r\n".repeat(63).as_bytes()).unwrap();
            t.feed(format!("abcdefghijklmno{left}").as_bytes()).unwrap();
            if !soft {
                t.feed(b"\r\n").unwrap();
            }
            t.feed(format!("{right}中\r\n").as_bytes()).unwrap();
            t.feed(b"abc\r\n".repeat(63).as_slice()).unwrap();
            assert_eq!(t.history_rows(), 128);
            seed(&t);
            let query = format!("{left}{right}");
            assert_eq!(compare(&t, &query, 8192), usize::from(soft));
            t.feed(b"appended\r\n").unwrap();
            assert_eq!(compare(&t, &query, 8192), usize::from(soft));
        }
    }
}

#[test]
fn refinement_replaces_sampled_words_with_every_three_byte_alignment() {
    let hints = WindowHints::default();
    let end = SEARCH_ROWS as u64;
    let text = "abcdefghijklmnop".repeat(128);
    let index = || hints.remember(end, false, &text, RowWidths::default(), MIN_QUERY + 1);
    let exclude = |q: &str| hints.excluded_bytes(end, false, text.len(), q, "");
    // Only the second pass covers all three-byte alignments.
    for expected in [None, Some(text.len())] {
        index();
        assert_eq!(exclude("404"), expected);
        // The first scan already checked every byte for ASCII.
        assert_eq!(exclude("界"), Some(text.len()));
        for phase in 0..SAMPLE_BYTES {
            for len in MIN_QUERY..=128 {
                assert_eq!(exclude(&text[phase..phase + len]), None);
            }
        }
    }
}

#[test]
fn sampled_windows_keep_byte_evidence_in_both_query_orders() {
    let end = SEARCH_ROWS as u64;
    let ids: String = (1u64..=256)
        .map(|i| format!("{:016x}", i.wrapping_mul(0x9e37_79b9_7f4a_7c15)))
        .collect();
    for text in [ids.clone(), ids.repeat(2) + "è"] {
        for queries in [
            ["trace", "!"],
            ["trace", "ERR"],
            ["!", "00000000"],
            ["ERR", "00000000"],
        ] {
            let hints = WindowHints::default();
            let exclude = |q: &str| hints.excluded_bytes(end, true, text.len(), q, "");
            for needle in queries {
                assert!(!text.contains(needle));
                hints.remember(end, true, &text, RowWidths::default(), needle.len());
            }
            for needle in ["!", "é", "ERR"] {
                assert_eq!(exclude(needle), Some(text.len()), "{queries:?} {needle}");
            }
            // Folding sampled words must preserve all four alignments.
            for start in 0..ids.len() - 20 {
                assert_eq!(exclude(&text[start..start + 20]), None);
            }
            // A byte absent from this window can be in the following one.
            let across = format!("{}!", &text[text.len() - 8..]);
            assert_eq!(
                hints.excluded_bytes(end, true, text.len(), &across, "!"),
                None
            );
        }
    }
}

#[test]
fn uniform_windows_keep_the_full_word_index_and_shifted_byte_charges() {
    let hints = WindowHints::default();
    let first = SEARCH_ROWS as u64;
    for (end, width) in [(first, 64u8), (2 * first, 127)] {
        let widths = RowWidths([width; SEARCH_ROWS]);
        let text: String = (0..SEARCH_ROWS)
            .map(|row| format!("{row:0width$}", width = usize::from(width)))
            .collect();
        let reference = Entry::build(end, true, &text, widths, IndexFor::Longer).unwrap();
        // Exercise both an initial long miss and a byte-only entry upgraded
        // after a longer miss. Neither may fold any of the word index.
        if end != first {
            hints.remember(end, true, &text, widths, 1);
        }
        hints.remember(end, true, &text, widths, 16);
        let (page, slot) = WindowHints::slot(end);
        let entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
        assert!(entry.widths.packed());
        assert!(entry.coverage == reference.coverage);
        assert_eq!(entry.bits, reference.bits);
        for byte in 0..=u8::MAX {
            assert_eq!(entry.missing(&[byte]), !text.as_bytes().contains(&byte));
        }
        assert_eq!(
            hints.excluded_bytes(end, true, text.len(), "!", ""),
            Some(text.len())
        );
        assert_eq!(hints.excluded_bytes(end, true, text.len(), "3!", "!"), None);
        assert_eq!(
            hints.excluded_bytes(end, true, text.len(), "000000000000", ""),
            None
        );
        // Another longer miss refines these sparse samples into trigrams.
        hints.remember(end, true, &text, widths, 12);
        let refined = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
        assert!(refined.coverage == Coverage::Full);
        assert!(refined.widths.packed());
        assert_eq!(refined.bits, scalar_trigrams(text.as_bytes()));
        assert!(refined.missing(b"!"));
        assert!(!refined.missing(b"63"));
    }
    for shift in 1..SEARCH_ROWS {
        let cap = (SEARCH_ROWS - shift) * 64 + shift * 127;
        let end = first + shift as u64;
        assert_eq!(hints.excluded_bytes(end, true, cap, "!", ""), Some(cap));
        assert_eq!(hints.excluded_bytes(end, true, cap - 1, "!", ""), None);
        // The join is soft. A query can still end in the newer prefix.
        assert_eq!(hints.excluded_bytes(end, true, cap, "0!", "!"), None);
    }
}

#[test]
fn packed_fields_are_optional_and_cannot_rule_out_soft_wraps() {
    let mut entry = Entry {
        widths: RowWidths([80; SEARCH_ROWS]),
        bits: [u64::MAX; WORDS],
        coverage: Coverage::Full,
        ..Entry::default()
    };
    assert!(entry.widths.store_if_uniform(|| [u64::MAX; BYTE_WORDS]));
    // Without a field index, every possible word passes.
    assert!(!entry.missing(b"abc=123"));
    assert!(!entry.missing("名:值".as_bytes()));
    entry.widths.0[FIELD_START..].fill(0);
    assert!(entry.missing(b"abc=123"));
    assert!(entry.missing("名:值".as_bytes()));
    for query in ["ab=123", "abc=12", "abc+123"] {
        assert!(!entry.missing(query.as_bytes()));
    }
    assert!(!entry.excludes(b"abc=123", b"123", None));
    assert!(entry.excludes(b"abc=123", b"456", None));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn field_words_match_scalar_for_uniform_rows_and_soft_wraps() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    // SAFETY: the host supports AVX2.
    let collect = |text: &[u8]| unsafe { byte_set_avx2::field_words(text) }.0;
    let scalar = |text: &[u8]| {
        let mut expected = [0; FIELD_BYTES];
        for word in text.windows(7) {
            if matches!(word[3], b'=' | b':') {
                let (slot, bit) = field_position(word);
                expected[usize::from(slot)] |= bit;
            }
        }
        expected
    };
    for width in 32..=255 {
        let start = width % 32;
        let mut storage = vec![0; start + width * SEARCH_ROWS];
        let text = &mut storage[start..];
        for (i, row) in text.chunks_exact_mut(width).enumerate() {
            for (col, byte) in row.iter_mut().enumerate() {
                // Exercise every center lane, including fields crossing
                // row boundaries and changes in just the final row.
                *byte = match (col + width) % 16 {
                    0 => b'=',
                    8 if i != SEARCH_ROWS - 1 => b':',
                    9 if i == SEARCH_ROWS - 1 => b'=',
                    3 if i == SEARCH_ROWS - 1 && col % 32 < 16 => b'9',
                    12 => i as u8 + 128,
                    _ => (col % 127) as u8 + 128,
                };
            }
        }
        assert_eq!(collect(text), scalar(text), "width {width}");
    }

    // A moving separator can cover many columns while each individual
    // row stays sparse. Keep the index for this case.
    let mut dense = vec![b'x'; 64 * SEARCH_ROWS];
    for (i, row) in dense.chunks_exact_mut(64).enumerate() {
        row[5] = b'=';
        row[40 + i % 12] = b':';
    }
    assert_eq!(collect(&dense), scalar(&dense));

    // One genuinely dense block in the last row must invalidate the
    // whole index, including all evidence from earlier blocks.
    let end = dense.len();
    dense[end - 12..end - 3].fill(b'=');
    for text in [&dense[..], &dense[..31 * SEARCH_ROWS], &dense[1..]] {
        assert_eq!(collect(text), [u8::MAX; FIELD_BYTES]);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn fixed_uppercase_pairs_survive_soft_boundaries_and_index_upgrades() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let text: String = (0..SEARCH_ROWS)
        .map(|i| format!("INFO event={i:056x}\n"))
        .collect();
    let widths = RowWidths([(text.len() / SEARCH_ROWS) as u8; SEARCH_ROWS]);
    let end = SEARCH_ROWS as u64;
    let (page, slot) = WindowHints::slot(end);
    for short_first in [false, true] {
        let hints = WindowHints::default();
        if short_first {
            hints.remember(end, true, &text, widths, 1);
        }
        hints.remember(end, true, &text, widths, 12);
        let mut entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
        assert!(entry.coverage == Coverage::SampledAsciiFields);
        assert!(entry.missing(b"IO"));
        assert!(!entry.missing(b"INFO"));
        assert!(!entry.missing(b"FO"));
        assert!(entry.missing("界".as_bytes()));
        entry.hard_end = false;
        assert!(!entry.excludes(b"IO", b"O", None));
        let fields = entry.widths.0[FIELD_START..].to_owned();
        entry.refine(&text);
        assert_eq!(&entry.widths.0[RUN_START..FIELD_START], &[0; RUN_BYTES]);
        assert_eq!(&entry.widths.0[FIELD_START..], fields);
        assert!(!entry.missing(b"INFO"));
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn uppercase_pair_columns_cover_block_edges_and_reject_unstable_positions() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    // SAFETY: the host supports AVX2.
    let pairs = |text: &[u8]| unsafe { byte_set_avx2::field_words(text) }.1;
    for width in [32, 58, 59, 96, 127, 255] {
        let mut row = vec![b'x'; width];
        for i in 0..width - 2 {
            row[i..i + 2].copy_from_slice(b"AZ");
            let mut text = row.repeat(SEARCH_ROWS);
            assert_eq!(pairs(&text), 1u128 << pair_position(b"AZ"));
            text[width * (SEARCH_ROWS - 1) + i + 1] = b'Y';
            assert_eq!(pairs(&text), u128::MAX);
            row[i..i + 2].fill(b'x');
        }
        // A field is allowed to span the physical join between soft wraps.
        row[width - 1] = b'A';
        row[0] = b'Z';
        assert_eq!(pairs(&row.repeat(SEARCH_ROWS)), u128::MAX);
    }
}

#[test]
fn numeric_field_mask_requires_five_decimal_bytes() {
    for pos in 0..5 {
        for byte in 0..=u8::MAX {
            let mut digits = *b"09090";
            digits[pos] = byte;
            assert_eq!(number_bit(&digits) != 0, byte.is_ascii_digit());
        }
    }
    // A short key may put the separator outside the indexed range.
    assert_eq!(QueryBytes::new(b"id=00012").field_mask, 0);
    assert_eq!(
        QueryBytes::new(b"key:1234X value=00012").field_mask,
        number_bit(b"00012")
    );
}

#[test]
fn changing_field_values_keep_exact_hits_and_work_after_appends() {
    let mut terminal = Terminal::new(1, 120).unwrap();
    terminal.set_history_row_limit(256);
    let append = |t: &mut Terminal, i: u64| {
        let id = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let line = format!(
            "INFO job={i:07} status=200 trace={id:016x} span={:016x}\r\n",
            id.rotate_left(17)
        );
        t.feed(line.as_bytes()).unwrap();
    };
    for i in 936..1192 {
        append(&mut terminal, i);
    }
    seed(&terminal);
    for i in 1192..1195 {
        append(&mut terminal, i);
        for needle in ["job=0000999", "job=0001000", "job=0001191"] {
            assert_eq!(compare(&terminal, needle, 8192), 1);
        }
        assert_eq!(compare(&terminal, "job=0001999", 8192), 0);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn fixed_keys_combine_changing_values_across_columns_and_block_edges() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    for width in [32, 33, 58, 59, 64, 81, 99, 120, 255] {
        for center in 3..width - 5 {
            let mut text = vec![b'x'; width * SEARCH_ROWS];
            // Keep two copies of one key. Both columns must contribute
            // even if the fixed field and the changing field share a block.
            let other = if center < width / 2 { width - 6 } else { 3 };
            for (i, row) in text.chunks_exact_mut(width).enumerate() {
                row[other - 3..other + 6].copy_from_slice(b"job=95123");
                let field = match i {
                    0..=31 => b"job=00001",
                    32..=47 => b"job=00002",
                    48..=62 => b"job=0000x",
                    _ => b"job=38945",
                };
                row[center - 3..center + 6].copy_from_slice(field);
            }
            let mut expected = [0; FIELD_BYTES];
            let mut numbers = 0;
            for word in text.windows(9).filter(|w| w[3] == b'=') {
                let (slot, bit) = field_position(&word[..7]);
                expected[usize::from(slot)] |= bit;
                numbers |= number_bit(&word[4..]);
            }
            // SAFETY: the host supports AVX2.
            let actual = unsafe { byte_set_avx2::field_words(&text) };
            assert_eq!(
                actual,
                (expected, numbers),
                "width {width}, center {center}"
            );
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn decimal_fields_cover_moving_columns_soft_joins_and_last_row_changes() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    for width in 32..=255 {
        let mut text = vec![b'0'; width * SEARCH_ROWS];
        for (index, row) in text.chunks_exact_mut(width).enumerate() {
            // Move through the block edges, including the first and
            // final separators too close to an edge for a full field.
            row[(index + width - 1) % 16] = b':';
            row[width - 3] = b'=';
            row[width - 10] = b'=';
            if index == SEARCH_ROWS - 1 {
                row[width - 5] = b'1';
            }
        }
        let mut expected = 0;
        for word in text.windows(9) {
            if matches!(word[3], b'=' | b':') && word[4..].iter().all(u8::is_ascii_digit) {
                expected |= number_bit(&word[4..]);
            }
        }
        // SAFETY: the host supports AVX2.
        let (_, actual) = unsafe { byte_set_avx2::field_words(&text) };
        assert_eq!(actual, expected, "width {width}");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn decimal_prefixes_reject_old_ids_and_keep_matches_across_upgrades() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let text: String = (0..SEARCH_ROWS)
        .map(|i| format!("INFO id={:07} serial={:048x}\n", 1200 + i, i))
        .collect();
    let widths = RowWidths([(text.len() / SEARCH_ROWS) as u8; SEARCH_ROWS]);
    let end = SEARCH_ROWS as u64;
    let (page, slot) = WindowHints::slot(end);
    for short_first in [false, true] {
        let hints = WindowHints::default();
        if short_first {
            hints.remember(end, true, &text, widths, 1);
        }
        hints.remember(end, true, &text, widths, 10);
        let mut entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
        assert!(entry.coverage == Coverage::SampledAsciiFields);
        // Ignore the sampled words to isolate the field evidence.
        entry.bits.fill(u64::MAX);
        assert!(entry.missing(b" id=0000360"));
        assert!(!entry.missing(b" id=0001200"));
        assert!(!entry.missing(b"INFO id=0001263"));
        assert!(!entry.missing(b" id=0001"));
        entry.hard_end = false;
        assert!(!entry.excludes(b" id=0000360", b"0360", None));
        entry.refine(&text);
        assert!(!entry.missing(b"INFO id=0001263"));
    }
}

#[test]
fn packed_fields_preserve_every_match_across_upgrades_and_refinement() {
    let text: String = (0..SEARCH_ROWS)
        .map(|i| format!("request_key=123 region:WST user={i:048x}\n"))
        .collect();
    let widths = RowWidths([(text.len() / SEARCH_ROWS) as u8; SEARCH_ROWS]);
    let end = SEARCH_ROWS as u64;
    for short_first in [false, true] {
        let hints = WindowHints::default();
        let (page, slot) = WindowHints::slot(end);
        if short_first {
            hints.remember(end, true, &text, widths, 1);
        }
        for _ in 0..2 {
            hints.remember(end, true, &text, widths, 16);
            let entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
            assert!(entry.widths.packed());
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                assert!(entry.widths.0[FIELD_START..].iter().any(|&b| b != u8::MAX));
            }
            for query in text.as_bytes().windows(20) {
                assert!(!entry.missing(query));
            }
        }
    }
}

#[test]
fn incomplete_or_variable_widths_cannot_alias_the_packed_table() {
    let text = "a".repeat(64 * SEARCH_ROWS);
    for row in 0..SEARCH_ROWS {
        let mut widths = RowWidths([64; SEARCH_ROWS]);
        widths.record(row, 64, 1);
        let mut entry = Entry::build(64, true, &text, widths, IndexFor::Longer).unwrap();
        assert!(!entry.widths.shiftable());
        assert!(!entry.widths.packed());
        assert!(!entry.widths.store_if_uniform(|| unreachable!()));
        assert!(!entry.missing(b"a"));
        widths.record(row, 63, 0);
        assert!(!widths.store_if_uniform(|| unreachable!()));
        assert!(!widths.packed());
        assert_eq!(widths.prefix(row + 1), 64 * row + 63);
    }
}

#[test]
fn sparse_samples_retain_their_bytes_when_refined_after_a_short_query() {
    let hints = WindowHints::default();
    let end = SEARCH_ROWS as u64;
    let text = "abcdefghijklmnop".repeat(128);
    for query in ["!", "abcdefgha", "abca"] {
        hints.remember(end, false, &text, RowWidths::default(), query.len());
        assert_eq!(
            hints.excluded_bytes(end, false, text.len(), "!", ""),
            Some(text.len())
        );
    }
    assert_eq!(
        hints.excluded_bytes(end, false, text.len(), "cda", ""),
        Some(text.len())
    );
}

#[test]
fn long_shared_prefixes_check_the_whole_query_but_preserve_soft_wraps() {
    let text = "a".repeat(SEARCH_ROWS * 64);
    let mut sampled =
        Entry::build(64, true, &text, RowWidths::default(), IndexFor::Longer).unwrap();
    // Saturate the word index so only the byte evidence can exclude a match.
    sampled.bits.fill(u64::MAX);
    let mut folded = sampled;
    folded.index_short_bytes(text.as_bytes());
    let mut packed = sampled;
    packed.widths = RowWidths([64; SEARCH_ROWS]);
    assert!(packed
        .widths
        .store_if_uniform(|| Entry::collect_bytes(text.as_bytes())));
    for absent in ["!", "界"] {
        for offset in 8..=128 - absent.len() {
            let query = format!(
                "{}{absent}{}",
                "a".repeat(offset),
                "a".repeat(128 - offset - absent.len())
            );
            for entry in [folded, packed] {
                assert!(entry.excludes(query.as_bytes(), b"", None), "{query}");
                assert!(!entry.excludes(query.as_bytes(), &query.as_bytes()[offset..], None));
                assert!(!entry.missing(&text.as_bytes()[..query.len()]));
            }
            if !absent.is_ascii() {
                assert!(sampled.missing(query.as_bytes()));
            }
        }
    }
}

#[test]
fn sampled_ascii_rejects_interior_misses_but_keeps_soft_wrap_candidates() {
    for len in [FILTER_BITS, FILTER_BITS * 8] {
        let text = "x".repeat(len);
        let mut entry =
            Entry::build(64, true, &text, RowWidths::default(), IndexFor::Longer).unwrap();
        // Even a saturated bitmap can rule out a non-ASCII interior match.
        entry.bits.fill(u64::MAX);
        assert!(!entry.missing(b"xxx"));
        assert!(entry.missing("界".as_bytes()));
        assert!(entry.missing("é".as_bytes()));
        let across = "xxxxxxx界".as_bytes();
        assert!(entry.missing(across));
        assert!(!entry.excludes(across, "界".as_bytes(), None));

        // A multibyte tail is outside the disjoint four-byte samples.
        let mixed = Entry::build(
            128,
            true,
            &(text + "界"),
            RowWidths::default(),
            IndexFor::Longer,
        )
        .unwrap();
        assert!(!mixed.missing("界".as_bytes()));
        assert!(!entry.excludes("界".as_bytes(), b"", Some(&mixed)));
    }
}

#[test]
fn shifted_ascii_samples_keep_byte_charges_after_a_unicode_append() {
    let mut t = Terminal::new(1, 40).unwrap();
    t.set_history_row_limit(3 * SEARCH_ROWS);
    for i in 0..3 * SEARCH_ROWS {
        t.feed(format!("ASCII event row {i:04} {}\r\n", "p".repeat(i % 7)).as_bytes())
            .unwrap();
    }
    seed(&t);
    t.feed("界 arrived\r\n".as_bytes()).unwrap();

    // The middle window now spans two sampled ASCII windows.
    let end = t.history_extent().end - SEARCH_ROWS as u64;
    let (_, text) = t
        .history_search_text(SEARCH_ROWS..2 * SEARCH_ROWS, true, 8192)
        .unwrap();
    let skip = |cap| t.history_hints().excluded_bytes(end, true, cap, "界", "");
    assert_eq!(skip(text.len()), Some(text.len()));
    assert_eq!(skip(text.len() - 1), None);
    assert_eq!(compare(&t, "界", 8192), 1);
}

#[test]
fn byte_filter_keeps_every_trigram_after_folding_and_does_not_alias_utf8() {
    let text = "中早 éØ []_Z foo 言字🔵 !";
    let mut entry = Entry::build(64, true, text, RowWidths::default(), IndexFor::Longer).unwrap();
    assert!(entry.coverage == Coverage::Full);
    let original = entry.bits;
    entry.index_short_bytes(text.as_bytes());
    assert!(entry.coverage == Coverage::FullWithShortBytes);
    // Exercise every source word and its destination.
    for i in 0..BYTE_WORDS {
        assert_ne!(original[i], 0);
        let target = WORDS - BYTE_WORDS + i;
        assert_eq!(entry.bits[target], original[target] | original[i]);
    }
    for byte in 0..=u8::MAX {
        assert_eq!(entry.missing(&[byte]), !text.as_bytes().contains(&byte));
    }
    for start in 0..text.len() {
        for end in start + 1..=text.len() {
            assert!(!entry.missing(&text.as_bytes()[start..end]));
        }
    }
}

#[test]
fn packed_samples_match_direct_bit_updates_at_every_alignment() {
    let mut data = vec![0u8; FILTER_BITS * 8 + 32];
    let mut state = 9u32;
    for byte in &mut data {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    for start in 0..16 {
        for len in [0, 4, 16, FILTER_BITS, FILTER_BITS * 4, FILTER_BITS * 8] {
            let sample = &data[start..start + len];
            let mut expected = [0u64; WORDS];
            for bytes in sample.chunks_exact(SAMPLE_BYTES) {
                let (slot, bit) = Entry::position(bytes);
                expected[slot] |= bit;
            }
            for tail in 0..SAMPLE_BYTES {
                let bytes = &data[start..start + len + tail];
                assert_eq!(Entry::sample_words(bytes), expected);
            }
        }
    }
}

#[test]
fn packed_byte_filter_matches_every_bit_pattern_at_every_position() {
    // Each group of eight flags traverses all 256 masks. Offset the masks
    // independently so that a swapped group cannot pass by coincidence.
    for seed in 0..=u8::MAX {
        let mut flags = [0; 256];
        let mut expected = [0; BYTE_WORDS];
        for (byte, flag) in flags.iter_mut().enumerate() {
            let mask = seed.wrapping_add((byte / 8) as u8);
            *flag = (mask >> (byte % 8)) & 1;
            expected[byte / 64] |= u64::from(*flag) << (byte % 64);
        }
        assert_eq!(Entry::pack_bytes(&flags), expected, "seed {seed}");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn letter_run_masks_match_every_alignment_and_tail() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let data =
        b"helloABCDEF!abcDExyZ_abcdefghi!@ABCD[abcd`zzyzx{zz:abcd=123ABC:YzZ00A=BcdUPPER:DEF"
            .repeat(4);
    for start in 0..32 {
        for len in 0..=128 {
            let bytes = &data[start..start + len];
            let mut expected = [0u8; RUN_BYTES];
            for word in bytes.windows(RUN_LEN).filter(|w| letter_run(w)) {
                let (index, bit) = run_position(word);
                expected[usize::from(index)] |= bit;
            }
            let mut fields = [0u8; FIELD_BYTES];
            for word in bytes.windows(7) {
                if matches!(word[3], b'=' | b':') && same_case(&word[..3]) {
                    let (index, bit) = field_position(word);
                    fields[usize::from(index)] |= bit;
                }
            }
            // SAFETY: the host supports AVX2.
            let actual = unsafe { byte_set_avx2::letter_runs_and_fields(bytes) };
            assert_eq!(actual, (expected, fields), "start {start}, length {len}");
        }
    }
}

#[test]
fn partial_field_index_only_checks_eligible_keys_and_keeps_soft_joins() {
    let mut entry = Entry {
        widths: RowWidths([100; SEARCH_ROWS]),
        bits: [u64::MAX; WORDS],
        coverage: Coverage::SampledAsciiRuns,
        ..Entry::default()
    };
    assert!(entry.widths.store_if_uniform(|| [u64::MAX; BYTE_WORDS]));
    entry.widths.0[FIELD_START..].fill(0);
    for key in ["123:456", "Abc=xyz", "AB_:123"] {
        assert!(!entry.missing(key.as_bytes()));
    }
    assert!(entry.missing(b"abc:123"));
    assert!(entry.missing(b"ABC=123"));
    assert!(!entry.excludes(b"abc:123", b"123", None));

    // One matching run must not conceal other missing runs.
    let seen = QueryBytes::new(b"hello").letters;
    entry.widths.0[RUN_START..FIELD_START].copy_from_slice(&seen.to_le_bytes());
    assert!(!entry.missing(b"hello"));
    assert!(entry.missing(b"hello-WORLD"));
    assert!(entry.missing(b"NAME="));
    assert!(entry.missing(b"name:"));
    assert!(!entry.excludes(b"hello-WORLD", b"WORLD", None));

    entry.refine("123:456");
    assert!(entry.missing("界".as_bytes()));
    assert!(!entry.missing(b"123:456"));
}

#[test]
fn dense_ascii_also_needs_a_diverse_alphabet_for_letter_runs() {
    let width = 128;
    for alphabet in [64, 65] {
        let mut rng = 31u32;
        let text: String = (0..width * SEARCH_ROWS)
            .map(|_| {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                char::from(32 + ((rng >> 8) % alphabet) as u8)
            })
            .collect();
        let hints = WindowHints::default();
        let end = SEARCH_ROWS as u64;
        hints.remember(end, true, &text, RowWidths([width as u8; SEARCH_ROWS]), 16);
        let (page, slot) = WindowHints::slot(end);
        let entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
        assert!(entry.widths.packed() && entry.dense());
        if alphabet == 64 {
            assert!(entry.coverage == Coverage::SampledAscii);
        }
        #[cfg(target_arch = "x86_64")]
        if alphabet == 65 && is_x86_feature_detected!("avx2") {
            assert!(entry.coverage == Coverage::SampledAsciiRuns);
        }
    }
}

#[test]
fn dense_ascii_keeps_byte_and_field_proofs_with_letter_runs() {
    let mut rng = 0x6149_6e25u32;
    let width = 120;
    let mut text = vec![0u8; width * SEARCH_ROWS];
    for byte in &mut text {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        *byte = (32 + rng % 95) as u8;
    }
    for row in text.chunks_exact_mut(width) {
        row[..12].copy_from_slice(b"label=ACTIVE");
    }
    text[width - 2..width + 3].copy_from_slice(b"hello");
    let text = std::str::from_utf8(&text).unwrap();
    let end = SEARCH_ROWS as u64;
    let widths = RowWidths([width as u8; SEARCH_ROWS]);
    let (page, slot) = WindowHints::slot(end);
    for short_first in [false, true] {
        let hints = WindowHints::default();
        if short_first {
            hints.remember(end, true, text, widths, 1);
        }
        for len in [16, 1, 16] {
            hints.remember(end, true, text, widths, len);
            let entry = hints.0.lock().unwrap()[page].as_ref().unwrap()[slot];
            assert!(entry.widths.packed() && entry.dense());
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                assert!(entry.coverage == Coverage::SampledAsciiRuns);
            }
            for byte in 0..=u8::MAX {
                assert_eq!(entry.missing(&[byte]), !text.as_bytes().contains(&byte));
            }
            for query in text.as_bytes().windows(12) {
                assert!(!entry.missing(query));
            }
            assert!(!entry.excludes(b"helloWorld", b"World", None));
            assert!(!entry.missing(b"hello"));
            assert!(entry.missing("hello界".as_bytes()));
        }
    }
}

#[test]
fn long_byte_filter_preserves_each_lane_and_partial_tail() {
    let check = |bytes: &[u8]| {
        let mut expected = [0u64; BYTE_WORDS];
        for &byte in bytes {
            expected[usize::from(byte / 64)] |= 1 << (byte % 64);
        }
        let mut entry = Entry::default();
        entry.index_short_bytes(bytes);
        assert_eq!(entry.bits[..BYTE_WORDS], expected);
    };

    // Populate both halves of the lookup table with all the byte's
    // one-bit neighbors. None of them can stand in for the byte itself.
    let mut bytes = vec![0; 4096 + 32];
    for byte in 0..=u8::MAX {
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = byte ^ (1 << (i % 8));
        }
        check(&bytes);
        let lane = usize::from(byte % 32);
        bytes[4096 + lane] = byte;
        check(&bytes[..4096 + lane + 1]);
        check(&bytes);
    }

    // Vary the input address, table density and all 32 tail lengths.
    let mut state = 7u32;
    for mask in [0x07, 0x3f, 0x7f, 0xff] {
        for byte in &mut bytes {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (state >> 24) as u8 & mask;
        }
        for start in 0..=33 {
            check(&bytes[start..]);
        }
    }
}

#[test]
fn short_filter_covers_all_two_byte_leads_without_aliasing_ascii() {
    for code in 0xa0..=0x7ff {
        let ch = char::from_u32(code).unwrap();
        let text = format!("X{ch}界\n");
        let mut buf = [0; 4];
        let bytes = ch.encode_utf8(&mut buf).as_bytes();
        let entry = Entry::build(64, true, &text, RowWidths::default(), IndexFor::Short).unwrap();
        for lead in 0xc2..=0xdf {
            assert_eq!(entry.missing(&[lead, bytes[1]]), lead != bytes[0]);
        }
        for ascii in b' '..=b'~' {
            assert_eq!(entry.missing(&[ascii]), ascii != b'X');
        }
    }
}

#[test]
fn short_filter_distinguishes_second_bytes_and_preserves_them_on_upgrade() {
    let mut t = Terminal::new(1, 16).unwrap();
    t.set_history_row_limit(3 * SEARCH_ROWS);
    t.feed("cafè z\r\n".repeat(3 * SEARCH_ROWS).as_bytes())
        .unwrap();
    // Both scalars start with 0xc3. The second byte of é is absent.
    assert_eq!(compare(&t, "é", 8192), 0);
    let end = t.history_extent().end;
    let hints = t.history_hints();
    assert!(hints.excluded_bytes(end, false, 8192, "é", "").is_some());
    assert!(hints.excluded_bytes(end, false, 8192, "è", "").is_none());
    // A longer miss can add trigrams without discarding the byte evidence.
    assert_eq!(compare(&t, "zaf", 8192), 0);
    assert!(hints.excluded_bytes(end, false, 8192, "é", "").is_some());
    assert_eq!(compare(&t, "cafè", 8192), 3 * SEARCH_ROWS);
}

#[test]
fn three_byte_misses_also_cover_later_short_queries() {
    for row in ["small", "repeated row with a shared long suffix 界 🟢"] {
        let mut t = Terminal::new(1, 64).unwrap();
        t.set_history_row_limit(3 * SEARCH_ROWS);
        t.feed(format!("{row}\r\n").repeat(3 * SEARCH_ROWS).as_bytes())
            .unwrap();
        assert_eq!(compare(&t, "字", 8192), 0);
        let end = t.history_extent().end;
        for needle in ["!", "ø", "Ω", "GET"] {
            assert!(
                t.history_hints()
                    .excluded_bytes(end, false, 8192, needle, "")
                    .is_some(),
                "{row:?} {needle:?}"
            );
            assert_eq!(compare(&t, needle, 8192), 0);
        }
        assert_eq!(compare(&t, row, 8192), 3 * SEARCH_ROWS);
    }
}

#[test]
fn indexed_two_byte_queries_match_cold_windows_before_and_after_append() {
    let mut t = Terminal::new(1, 20).unwrap();
    t.set_history_row_limit(3 * SEARCH_ROWS);
    t.feed("mixed 界 e\u{301}\r\n".repeat(3 * SEARCH_ROWS).as_bytes())
        .unwrap();
    assert_eq!(compare(&t, "Ω", 8192), 0);
    for appended in [false, true] {
        if appended {
            t.feed("ΩéЯ\r\n".as_bytes()).unwrap();
        }
        let end = t.history_extent().end - SEARCH_ROWS as u64;
        let (_, text) = t
            .history_search_text(SEARCH_ROWS..2 * SEARCH_ROWS, true, 8192)
            .unwrap();
        for needle in ["Ω", "é", "Я"] {
            let skip = |cap| {
                t.history_hints()
                    .excluded_bytes(end, true, cap, needle, "m")
            };
            assert_eq!(skip(text.len()), Some(text.len()));
            assert_eq!(skip(text.len() - 1), None);
            assert_eq!(compare(&t, needle, 8192), usize::from(appended));
        }
    }
}

#[test]
fn short_ascii_filter_preserves_search_work_and_matches_across_appends() {
    for soft in [true, false] {
        let mut t = Terminal::new(1, 16).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.set_history_row_limit(128);
        t.feed(b"older row\r\n".repeat(63).as_slice()).unwrap();
        t.feed(b"abcdefghijklmnOX").unwrap();
        if !soft {
            t.feed(b"\r\n").unwrap();
        }
        t.feed("Yé中\r\n".as_bytes()).unwrap();
        t.feed(b"newer row\r\n".repeat(63).as_slice()).unwrap();
        assert_eq!(t.history_rows(), 128);
        assert_eq!(compare(&t, "!", 8192), 0);
        let verify = |t: &Terminal| {
            let end = t.history_extent().end - SEARCH_ROWS as u64;
            let (_, text) = t.history_search_text(0..SEARCH_ROWS, true, 8192).unwrap();
            for query in ["?", "?X"] {
                let skip = |cap| t.history_hints().excluded_bytes(end, true, cap, query, "Y");
                assert_eq!(skip(text.len()), Some(text.len()));
                assert_eq!(skip(text.len() - 1), None);
                assert_eq!(compare(t, query, 8192), 0);
            }
            for query in ["X", "Y", "é", "OX"] {
                assert_eq!(compare(t, query, 8192), 1);
            }
            assert_eq!(compare(t, "XY", 8192), usize::from(soft));
        };
        verify(&t);
        t.feed(b"appended\r\n").unwrap();
        verify(&t);
    }
}

#[test]
fn search_hints_bound_allocation_and_check_slot_aliases() {
    let mut hints = WindowHints::default();
    let end = SEARCH_ROWS as u64;
    let absent = "missing subject";
    hints.remember(
        end,
        false,
        "public information",
        RowWidths::default(),
        absent.len(),
    );
    assert_eq!(hints.0.lock().unwrap().iter().flatten().count(), 1);
    assert!(hints.excluded_bytes(end, false, 200, absent, "").is_some());
    for count in 2..=2 * SLOTS {
        hints.remember(
            end * count as u64,
            false,
            "new folder directory",
            RowWidths::default(),
            absent.len(),
        );
    }
    assert!(hints.excluded_bytes(end, false, 200, absent, "").is_none());
    assert_eq!(
        hints.0.lock().unwrap().iter().flatten().count(),
        SLOTS / PAGE
    );
    hints.clear();
    assert_eq!(hints.0.lock().unwrap().capacity(), 0);
}

#[test]
fn search_hints_match_cold_windows_across_mixed_rows_and_partial_feeds() {
    let mut state = 580133u64;
    let mut next = |max: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % max as u64) as usize
    };
    for cols in [1, 7, 31, 120, 400] {
        let mut t = Terminal::new_host_viewport(5, cols).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.enable_underline_colors();
        t.set_history_row_limit(269);
        let mut input = Vec::new();
        for i in 0..310 {
            let fragment = [
                "普通文字",
                "updated",
                "e\u{301}",
                "👩\u{200d}💻",
                "   ",
                "Élévation",
                "a\u{308}Q",
            ];
            let text = fragment[next(fragment.len())];
            input.extend_from_slice(
                format!(
                    "{i:04} \x1b[4;3{}m{text}\x1b[m{}\r\n",
                    next(8),
                    " ".repeat(next(24))
                )
                .as_bytes(),
            );
            if next(8) == 0 {
                input.extend_from_slice(b"\r\n");
            }
        }
        let mut tail = &input[..];
        while !tail.is_empty() {
            let (part, rest) = tail.split_at((1 + next(600)).min(tail.len()));
            t.feed(part).unwrap();
            tail = rest;
        }
        seed(&t);
        let (_, text) = t
            .history_search_text(0..t.history_rows(), false, 256 * 1024)
            .unwrap();
        for _ in 0..16 {
            let start = super::super::char_boundary_before(&text, next(text.len()));
            let n = 8 + next(24);
            let query: String = text[start..]
                .chars()
                .take(n)
                .take_while(|c| !c.is_control())
                .collect();
            if query.len() >= MIN_QUERY && !query.trim().is_empty() {
                assert!(compare(&t, &query, 256 * 1024) > 0);
            }
        }
        for query in [
            "0302 ",
            "missing English text",
            "中文未出现",
            "abcdefghij",
            "👩\u{200d}🔬",
            "unmatched123",
        ] {
            compare(&t, query, 256 * 1024);
            compare(&t, query, 180);
        }
    }
}

#[test]
fn search_hints_survive_appends_and_follow_backfill_retirement() {
    let mut terminal = boundary(true);
    let mut a = HistorySearch::new("XYZ中文".into(), 8192).unwrap();
    let mut b = HistorySearch::new("XYZ中文".into(), 8192).unwrap();
    assert_eq!(signature(a.work_step(&terminal, 128, 8192)), {
        let _guard = terminal.history_hints().0.lock().unwrap();
        signature(b.work_step(&terminal, 128, 8192))
    });
    terminal.feed(b"after snapshot\r\n").unwrap();
    let result = a.work_step(&terminal, 128, 8192);
    assert!(matches!(
        result,
        Ok(WorkStep::Progress(HistorySearchProgress::Match(_), _))
    ));
    assert_eq!(signature(result), {
        let _guard = terminal.history_hints().0.lock().unwrap();
        signature(b.work_step(&terminal, 128, 8192))
    });
    terminal.enable_physical_resize_history_backfill();
    terminal.resize(4, 16).unwrap();
    assert!(a.step(&terminal).is_err());
    seed(&terminal);
    compare(&terminal, "XYZ中文", 8192);
}

#[test]
fn search_hints_do_not_reuse_evicted_or_cleared_coordinates() {
    let mut terminal = boundary(true);
    let end = terminal.history_extent().end;
    let missing = "not-seen-at-this-coordinate";
    let bytes = terminal
        .history_hints()
        .excluded_bytes(end, false, 8192, missing, "")
        .unwrap();
    assert!(terminal
        .history_hints()
        .excluded_bytes(end, true, 8192, missing, "")
        .is_none());
    assert!(terminal
        .history_hints()
        .excluded_bytes(end, false, bytes - 1, missing, "")
        .is_none());
    let mut cursor = HistorySearch::new(missing.into(), 8192).unwrap();
    assert!(matches!(
        cursor.step(&terminal).unwrap(),
        HistorySearchProgress::More
    ));
    terminal.feed(b"XYZ\r\n").unwrap();
    assert!(matches!(
        cursor.step(&terminal).unwrap(),
        HistorySearchProgress::End
    ));
    terminal.set_history_row_limit(128);
    assert_eq!(terminal.history_hints().0.lock().unwrap().capacity(), 0);
    seed(&terminal);
    let mut active = HistorySearch::new(missing.into(), 8192).unwrap();
    assert!(matches!(
        active.step(&terminal).unwrap(),
        HistorySearchProgress::More
    ));
    terminal.feed(b"new tail\r\n").unwrap();
    assert!(active.step(&terminal).is_err());
    assert_eq!(compare(&terminal, "new tail", 8192), 1);
    terminal.feed(b"\x1b[3J").unwrap();
    assert_eq!(terminal.history_hints().0.lock().unwrap().capacity(), 0);
    terminal
        .feed(b"abcdefghijklmno\r\n".repeat(128).as_slice())
        .unwrap();
    assert_eq!(compare(&terminal, "abcdefghijklmno", 8192), 128);
}

#[test]
fn shifted_window_checks_its_actual_end_before_skipping_a_matching_prefix() {
    for shift in [1, 21, SEARCH_ROWS - 1] {
        for soft in [false, true] {
            let mut t = Terminal::new(1, 16).unwrap();
            t.set_history_row_limit(4 * SEARCH_ROWS);
            // The shifted window ends inside a formerly indexed window.
            // Only that boundary can be soft. Both cached ends are hard.
            let boundary = 3 * SEARCH_ROWS + shift;
            for i in 1..=4 * SEARCH_ROWS {
                t.feed(b"2026 status=200!").unwrap();
                if !soft || i != boundary {
                    t.feed(b"\r\n").unwrap();
                }
            }
            seed(&t);
            t.feed(&b"2026 status=200!\r\n".repeat(shift)).unwrap();
            assert_eq!(t.history_rows(), 4 * SEARCH_ROWS);
            let query = "missing=2";
            let mut cursor = HistorySearch::new(query.into(), 8192).unwrap();
            assert!(matches!(
                cursor.step(&t).unwrap(),
                HistorySearchProgress::More
            ));
            let end = t.history_rows() - SEARCH_ROWS;
            let (_, page) = t
                .history_search_text(end - SEARCH_ROWS..end, true, 8192)
                .unwrap();
            assert!(cursor.newer_prefix.starts_with('2'));
            let expected_bytes = page.len() + cursor.newer_prefix.len();
            // No query suffix matches the following prefix. Even for a
            // shifted window the cached evidence alone must suffice.
            assert_eq!(
                t.history_hints().excluded_window_bytes(
                    t.history_extent().start + end as u64,
                    true,
                    8192,
                    ("missing=3", &QueryBytes::new(b"missing=3")),
                    &cursor.newer_prefix,
                    || panic!("unnecessary archive lookup"),
                ),
                Some(page.len())
            );
            let skip = cursor.skip_absent(&t, t.history_extent().start, end, 8192);
            if soft {
                assert!(skip.is_none());
            } else {
                let (_, work) = skip.expect("a hard line break rules out the crossing");
                assert_eq!(work.rows, SEARCH_ROWS);
                assert_eq!(work.scan_bytes, expected_bytes);
                assert_eq!(cursor.newer_prefix, &page[..query.len() - 1]);
            }
            assert_eq!(compare(&t, query, 8192), 0);
            assert_eq!(compare(&t, "!2026", 8192), usize::from(soft));
        }
    }
}

#[test]
fn shifted_windows_keep_byte_charges_and_utf8_seams_after_eviction() {
    for soft in [false, true] {
        let mut t = Terminal::new(1, 16).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.set_history_row_limit(256);
        for i in 0..256 {
            match i % SEARCH_ROWS {
                0 => t.feed("中文 e\u{301} row\r\n".as_bytes()).unwrap(),
                63 if i < 255 && soft => t.feed(b"abcdefghijklmXYZ").unwrap(),
                63 => t.feed(b"abcdefghijklmXYZ\r\n").unwrap(),
                _ => t
                    .feed(format!("R{i:04} {}\r\n", "x".repeat(i % 7)).as_bytes())
                    .unwrap(),
            };
        }
        assert_eq!(t.history_rows(), 256);
        seed(&t);
        let first_end = t.history_extent().end;
        for delta in 1..SEARCH_ROWS {
            t.feed(format!("new {delta}\r\n").as_bytes()).unwrap();
            let end = t.history_extent().end;
            assert_eq!(end, first_end + delta as u64);
            let (_, reference) = t.history_search_text(128..192, true, 8192).unwrap();
            let audit = |cap| {
                t.history_hints().excluded_bytes(
                    end - 64,
                    true,
                    cap,
                    "absent search subject",
                    "newer",
                )
            };
            assert_eq!(
                audit(reference.len()),
                Some(reference.len()),
                "shift {delta}"
            );
            assert_eq!(audit(reference.len() - 1), None);
            assert_eq!(compare(&t, "XYZ中文", 8192), 3 * usize::from(soft));
            for needle in [
                "absent search subject",
                "中",
                "界",
                "中文 e\u{301}",
                "xxx",
                "R0187",
                "abcdefghijklmXYZ",
                "new ",
            ] {
                compare(&t, needle, 8192);
            }
            compare(&t, "nomatch", 135);
        }
    }
}

#[test]
fn soft_join_preserves_hits_with_mixed_sampling() {
    let string = "mixed 😀 👩\u{200d}🔬 abc界e\u{301}X123 hello world --- 来自中文";
    // Keep the actual join and queries small. Padding only the far ends
    // avoids automatic full indexing even when both sides contain Unicode.
    let padding = "x".repeat(FILTER_BITS * 8);
    let variants = |end, text: &str| {
        let sampled =
            Entry::build(end, true, text, RowWidths::default(), IndexFor::Longer).unwrap();
        assert!(sampled.coverage != Coverage::Full);
        let mut refined = sampled;
        refined.refine(text);
        assert!(refined.coverage == Coverage::Full);
        [sampled, refined]
    };
    for split in string.char_indices().map(|(i, _)| i).skip(1) {
        let (left, right) = string.split_at(split);
        let older = variants(64, &format!("{padding}{left}"));
        let newer = variants(128, &format!("{right}{padding}"));
        for phase in 0..4 {
            let older = &older[phase & 1];
            let newer = &newer[phase >> 1];
            for (begin, _) in string.char_indices() {
                for end in begin + MIN_QUERY..=string.len() {
                    if string.is_char_boundary(end) {
                        let query = &string.as_bytes()[begin..end];
                        assert!(
                            !older.excludes(query, b"", Some(newer)),
                            "{phase} {split} {begin} {end}"
                        );
                    }
                }
            }
        }
    }
}

fn scalar_trigrams(text: &[u8]) -> [u64; WORDS] {
    let mut bits = [0; WORDS];
    for bytes in text.windows(MIN_QUERY) {
        let (slot, bit) = Entry::position(bytes);
        bits[slot] |= bit;
    }
    bits
}

#[test]
fn paired_trigrams_match_scalar_windows_at_every_byte_boundary() {
    let text = "abcdef巾é👩\u{200d}💻\nX\0xyzzz".repeat(3);
    let bytes = text.as_bytes();
    // Reused suffixes can begin or end in the middle of a scalar.
    for start in 0..=bytes.len() {
        for end in start..=bytes.len() {
            let part = &bytes[start..end];
            let mut flags = [0u8; FILTER_BITS];
            Entry::mark_trigrams(&mut flags, part);
            assert_eq!(
                Entry::pack_bytes::<WORDS>(&flags),
                scalar_trigrams(part),
                "{start}..{end}"
            );
        }
    }
}

#[test]
fn suffix_reuse_preserves_every_three_byte_word() {
    for n in 0..384 {
        let mut widths = RowWidths::default();
        let mut text = String::new();
        for row in 0..SEARCH_ROWS {
            let start = text.len();
            let length = match n % 5 {
                0 => 1 + n % 7,
                1 => 16 * (n % 15 + 1),
                2 => 127 + row % 3,
                3 => 255,
                _ => 1 + (n + 73 * row) % 255,
            };
            let change = match n % 4 {
                0 => 0,
                1 => row % length,
                2 => length - 1,
                _ => (n * 61 + row * 127) % length,
            };
            text.extend(std::iter::repeat_n(
                (b'A' + (row % 26) as u8) as char,
                change,
            ));
            let remaining = length - change;
            text.push_str(&"界 ".repeat(remaining / 4));
            text.extend(std::iter::repeat_n('X', remaining % 4));
            widths.record(row, text.len() - start, 0);
        }
        let mut fast = Entry {
            widths,
            ..Entry::default()
        };
        fast.index_rows::<false>(text.as_bytes());
        assert_eq!(fast.bits, scalar_trigrams(text.as_bytes()), "sample {n}");
        fast.index_short_bytes(text.as_bytes());
        let mut both = Entry {
            widths,
            ..Entry::default()
        };
        both.index_rows::<true>(text.as_bytes());
        assert_eq!(both.bits, fast.bits, "combined sample {n}");
    }
}

#[test]
fn periodic_rows_include_the_join_and_keep_non_periodic_tails() {
    for width in 1..=u8::MAX {
        let n = usize::from(width);
        let row: Vec<u8> = (0..width).map(|b| b.wrapping_mul(47)).collect();
        let mut text = row.repeat(SEARCH_ROWS);
        let mut entry = Entry {
            widths: RowWidths([width; SEARCH_ROWS]),
            ..Entry::default()
        };
        for tweak in [None, Some(n - 1), Some(n), Some(text.len() - 1)] {
            if let Some(i) = tweak {
                text[i] ^= 1;
            }
            entry.index_rows::<false>(&text);
            assert_eq!(entry.bits, scalar_trigrams(&text));
            entry.index_short_bytes(&text);
            let mut both = Entry {
                widths: entry.widths,
                ..Entry::default()
            };
            both.index_rows::<true>(&text);
            assert_eq!(entry.bits, both.bits);
            if let Some(i) = tweak {
                text[i] ^= 1;
            }
        }
    }
}

#[test]
fn uncertain_widths_cannot_shift_the_search_window() {
    let hints = WindowHints::default();
    let miss = "not present here";
    let first = "message\n".repeat(SEARCH_ROWS);
    let widths = RowWidths([8; SEARCH_ROWS]);
    hints.remember(64, true, &first, widths, miss.len());
    let mut end = 128;
    for (size, pending) in [(0, 0), (256, 0), (7, 1)] {
        let mut partial = widths;
        partial.record(17, size, pending);
        hints.remember(end, true, &first, partial, miss.len());
        assert_eq!(hints.excluded_bytes(end - 1, true, 1024, miss, ""), None);
        assert_eq!(
            hints.excluded_bytes(end, true, 1024, miss, ""),
            Some(first.len())
        );
        end += 64;
        hints.remember(end, true, &first, widths, miss.len());
        assert_eq!(hints.excluded_bytes(end - 1, true, 1024, miss, ""), None);
        end += 64;
    }
}
