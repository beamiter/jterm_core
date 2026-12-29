//! Skip stores for bytes already seen in a long history window.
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
pub(super) unsafe fn field_words(text: &[u8]) -> [u8; super::FIELD_BYTES] {
    let mut bits = [0; super::FIELD_BYTES];
    if text.len() < 7 {
        return bits;
    }
    let mut mark = |i: usize| {
        let (index, bit) = super::field_position(&text[i..i + 7]);
        bits[usize::from(index)] |= bit;
    };
    // Only complete words are eligible. Offset zero in this middle
    // slice is the separator of the seven-byte word starting at zero.
    let mut offset = 0;
    let mut blocks = text[3..text.len() - 3].chunks_exact(32);
    for block in blocks.by_ref() {
        // SAFETY: Each complete chunk contains exactly 32 readable bytes.
        let bytes = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
        let mask = _mm256_or_si256(
            _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'=' as i8)),
            _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b':' as i8)),
        );
        let mut fields = _mm256_movemask_epi8(mask) as u32;
        // Long runs of punctuation are expensive to hash and unlikely
        // to help. Discard any partial index so every probe still passes.
        if fields.count_ones() > 8 {
            return [u8::MAX; super::FIELD_BYTES];
        }
        while fields != 0 {
            mark(offset + fields.trailing_zeros() as usize);
            fields &= fields - 1;
        }
        offset += 32;
    }
    for (i, &byte) in blocks.remainder().iter().enumerate() {
        if matches!(byte, b'=' | b':') {
            mark(offset + i);
        }
    }
    bits
}
