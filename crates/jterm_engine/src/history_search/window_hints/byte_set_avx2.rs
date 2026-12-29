//! Collect byte and field sets for long history windows.
use std::arch::x86_64::*;

/// # Safety
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn collect(text: &[u8]) -> [u64; super::BYTE_WORDS] {
    // Transpose the byte set. The low five bits select one of 32 slots
    // and the high three bits select a flag within that slot.
    let mut slots = [0u8; 32];
    let mark = |slots: &mut [u8; 32], byte: u8| {
        slots[usize::from(byte & 31)] |= 1 << (byte >> 5);
    };
    let mut blocks = text.chunks_exact(32);
    // SAFETY: Each input block and the slots array contain exactly 32
    // readable bytes. The two half-table loads cover 16 bytes each.
    unsafe {
        let flags = _mm256_set1_epi64x(0x8040_2010_0804_0201u64 as i64);
        let mut lower = _mm256_setzero_si256();
        let mut upper = lower;
        for block in blocks.by_ref() {
            let bytes = _mm256_loadu_si256(block.as_ptr().cast());
            let low = _mm256_and_si256(bytes, _mm256_set1_epi8(31));
            let high = _mm256_and_si256(_mm256_srli_epi16::<5>(bytes), _mm256_set1_epi8(7));
            let wanted = _mm256_shuffle_epi8(flags, high);
            // A shuffle can address only 16 slots. Bit 4 selects which
            // half to use for each of the 32 independent input bytes.
            let known = _mm256_blendv_epi8(
                _mm256_shuffle_epi8(lower, low),
                _mm256_shuffle_epi8(upper, low),
                _mm256_slli_epi16::<3>(low),
            );
            let absent = _mm256_cmpeq_epi8(_mm256_and_si256(known, wanted), _mm256_setzero_si256());
            let mut missing = _mm256_movemask_epi8(absent) as u32;
            if missing != 0 {
                while missing != 0 {
                    mark(&mut slots, block[missing.trailing_zeros() as usize]);
                    missing &= missing - 1;
                }
                lower = _mm256_broadcastsi128_si256(_mm_loadu_si128(slots.as_ptr().cast()));
                upper = _mm256_broadcastsi128_si256(_mm_loadu_si128(slots.as_ptr().add(16).cast()));
            }
        }
        for &byte in blocks.remainder() {
            mark(&mut slots, byte);
        }

        // Extract one plane of 32 bytes at a time, starting with 224..=255.
        let mut bits = _mm256_loadu_si256(slots.as_ptr().cast());
        let mut seen = [0; super::BYTE_WORDS];
        for word in seen.iter_mut().rev() {
            let upper = _mm256_movemask_epi8(bits) as u32;
            bits = _mm256_add_epi8(bits, bits);
            let lower = _mm256_movemask_epi8(bits) as u32;
            *word = (u64::from(upper) << 32) | u64::from(lower);
            bits = _mm256_add_epi8(bits, bits);
        }
        seen
    }
}

/// # Safety
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn field_words(text: &[u8]) -> ([u8; super::FIELD_BYTES], u128) {
    const FALLBACK: [u8; super::FIELD_BYTES] = [u8::MAX; super::FIELD_BYTES];
    let width = text.len() / super::SEARCH_ROWS;
    if width < 32 || text.len() != super::SEARCH_ROWS * width {
        return (FALLBACK, u128::MAX);
    }
    let mut upper_pairs = 0u128;
    let mut bits = [0; super::FIELD_BYTES];
    let mut numbers = 0u128;
    let mark = |center: usize, bits: &mut [u8; super::FIELD_BYTES], numbers: &mut u128| {
        let word = &text[center - 3..center + 4];
        if let Some(digits) = text.get(center + 1..center + 6) {
            *numbers |= super::number_bit(digits);
        }
        let (slot, bit) = super::field_position(word);
        bits[usize::from(slot)] |= bit;
    };
    // Each 32-column block has 26 centers with three bytes on either
    // side. Clamp the last block to the row end and mask out any overlap.
    for start in (0..width - 6).step_by(26) {
        let offset = start.min(width - 32);
        // SAFETY: offset + 32 <= width and the first row is complete.
        let first = unsafe { _mm256_loadu_si256(text.as_ptr().add(offset).cast()) };
        let mut union = first;
        let mut common = first;
        let mut by_row = [0u32; super::SEARCH_ROWS];
        let mut fields = 0;
        for (row, mask) in text.chunks_exact(width).zip(&mut by_row) {
            // SAFETY: each row contains width bytes, including this block.
            let bytes = unsafe { _mm256_loadu_si256(row.as_ptr().add(offset).cast()) };
            union = _mm256_or_si256(union, bytes);
            common = _mm256_and_si256(common, bytes);
            let marks = _mm256_or_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'=' as i8)),
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b':' as i8)),
            );
            *mask = _mm256_movemask_epi8(marks) as u32;
            fields |= *mask;
        }
        // A separator may move to a different column on every row.
        // Reject dense punctuation only in an individual row, never
        // just because the union of the separator positions is dense.
        if fields.count_ones() > 8 && by_row.iter().any(|mask| mask.count_ones() > 8) {
            return (FALLBACK, u128::MAX);
        }
        // Equal OR and AND prove that all rows share this byte.
        let same = _mm256_movemask_epi8(_mm256_cmpeq_epi8(union, common)) as u32;
        // Every uppercase ASCII letter has bit 6 set and bit 5
        // clear. Their column masks may overestimate possible pairs.
        // Keep the proof only when every such pair is constant, and
        // no pair can start in the last column of a soft wrap.
        let upper = _mm256_movemask_epi8(_mm256_slli_epi16::<1>(union)) as u32
            & !(_mm256_movemask_epi8(_mm256_slli_epi16::<2>(common)) as u32);
        let mut starts = upper & (upper >> 1);
        if (starts | (starts << 1)) & !same != 0 || (offset == width - 32 && upper >> 31 != 0) {
            upper_pairs = u128::MAX;
        } else {
            while starts != 0 {
                let col = offset + starts.trailing_zeros() as usize;
                upper_pairs |= 1u128 << super::pair_position(&text[col..col + 2]);
                starts &= starts - 1;
            }
        }
        if start != 0 {
            fields &= u32::MAX << (start - offset + 3);
        }
        if offset != width - 32 {
            fields &= u32::MAX >> 3;
        }
        // To hash both signatures just once, all three key bytes, the
        // separator and five value bytes must agree across every row.
        // Check all nine columns, including the last two digits.
        let pairs = same & (same >> 1);
        let quads = pairs & (pairs >> 2);
        let stable = (quads & (quads >> 3) & (quads >> 5)) << 3;
        let mut fixed = fields & stable;
        while fixed != 0 {
            let column = offset + fixed.trailing_zeros() as usize;
            mark(column, &mut bits, &mut numbers);
            fixed &= fixed - 1;
        }
        // A common three-byte key and separator select one bucket,
        // even when every row has a different value. Require space for
        // all five value bytes in this block before using the column.
        let variable = fields & !stable;
        let mut common_keys = variable & (quads << 3) & (u32::MAX >> 5);
        let variable = variable & !common_keys;
        while common_keys != 0 {
            let column = offset + common_keys.trailing_zeros() as usize;
            let key = u32::from_le_bytes(text[column - 3..column + 1].try_into().unwrap());
            let bucket = super::field_bucket(key);
            let mut seen = 0u16;
            // Compare the separator and five value bytes together
            // with two constant key bytes. The separator rules out a
            // zero word, so the first value always contributes.
            let mut previous = 0;
            for row in text.chunks_exact(width) {
                let bytes = &row[column - 2..column + 6];
                let word = u64::from_le_bytes(bytes.try_into().unwrap());
                if word != previous {
                    previous = word;
                    seen |= 1 << super::field_index((word >> 16) as u32);
                    numbers |= super::number_bit(&bytes[3..]);
                }
            }
            // Other keys and columns may already use this bucket.
            bits[2 * bucket] |= seen as u8;
            bits[2 * bucket + 1] |= (seen >> 8) as u8;
            common_keys &= common_keys - 1;
        }
        // Use the row masks for moving keys and block edges. A
        // soft-wrapped field can span two rows inside the window.
        if variable != 0 {
            for (i, &mask) in by_row.iter().enumerate() {
                let mut present = mask & variable;
                while present != 0 {
                    let center = i * width + offset + present.trailing_zeros() as usize;
                    if center >= 3 && center < text.len() - 3 {
                        mark(center, &mut bits, &mut numbers);
                    }
                    present &= present - 1;
                }
            }
        }
    }
    (bits, upper_pairs | numbers)
}

/// # Safety
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn letter_runs_and_fields(
    text: &[u8],
) -> ([u8; super::RUN_BYTES], [u8; super::FIELD_BYTES]) {
    const _: () = assert!(super::RUN_LEN == 5);
    let mut bits = [0u8; super::RUN_BYTES];
    let mut mark = |word: &[u8]| {
        let (index, bit) = super::run_position(word);
        bits[usize::from(index)] |= bit;
    };
    let mut fields = [0u8; super::FIELD_BYTES];
    let mut mark_field = |word: &[u8]| {
        let (index, bit) = super::field_position(word);
        fields[usize::from(index)] |= bit;
    };
    let mut offset = 0;
    while text.len() - offset >= 32 {
        // SAFETY: the loop condition guarantees 32 readable bytes.
        let bytes = unsafe { _mm256_loadu_si256(text.as_ptr().add(offset).cast()) };
        let marks = _mm256_or_si256(
            _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'=' as i8)),
            _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b':' as i8)),
        );
        let separators = _mm256_movemask_epi8(marks) as u32;
        // Three letters before a separator qualify a field. Four
        // letters may also end a five-byte run with that separator.
        let mut keys = 0u32;
        let mut matches = 0u32;
        for a in *b"aA" {
            let lo = _mm256_cmpgt_epi8(bytes, _mm256_set1_epi8((a - 1) as i8));
            let hi = _mm256_cmpgt_epi8(_mm256_set1_epi8((a + 26) as i8), bytes);
            let letters = _mm256_movemask_epi8(_mm256_and_si256(lo, hi)) as u32;
            let pairs = letters & (letters >> 1);
            keys |= pairs & (letters >> 2);
            let four = pairs & (pairs >> 2);
            matches |= four & ((letters | separators) >> 4);
        }
        let mut starts = keys & (separators >> 3) & ((1 << 26) - 1);
        while starts != 0 {
            let start = offset + starts.trailing_zeros() as usize;
            mark_field(&text[start..start + 7]);
            starts &= starts - 1;
        }
        while matches != 0 {
            let start = offset + matches.trailing_zeros() as usize;
            mark(&text[start..start + 5]);
            matches &= matches - 1;
        }
        // Advance by all 26 complete field starts. The last two
        // five-byte runs overlap the next block. Setting bits twice
        // is harmless, including where the scalar tail takes over.
        offset += 26;
    }
    for word in text[offset..].windows(5).filter(|w| super::letter_run(w)) {
        mark(word);
    }
    for word in text[offset..]
        .windows(7)
        .filter(|w| matches!(w[3], b'=' | b':') && super::same_case(&w[..3]))
    {
        mark_field(word);
    }
    (bits, fields)
}

/// # Safety
/// The CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn pack_bytes<const N: usize>(flags: &[u8]) -> [u64; N] {
    let mut words = [0; N];
    for (word, bytes) in words.iter_mut().zip(flags.chunks_exact(64)) {
        // Each input flag is 0 or 1. Move its comparison bit directly
        // to the corresponding lane in the compact signature.
        let one = _mm256_set1_epi8(1);
        // SAFETY: the chunk holds two full 32-byte vectors.
        let (a, b) = unsafe {
            (
                _mm256_loadu_si256(bytes.as_ptr().cast()),
                _mm256_loadu_si256(bytes.as_ptr().add(32).cast()),
            )
        };
        let low = _mm256_movemask_epi8(_mm256_cmpeq_epi8(a, one)) as u32;
        let high = _mm256_movemask_epi8(_mm256_cmpeq_epi8(b, one)) as u32;
        *word = (u64::from(high) << 32) | u64::from(low);
    }
    words
}
