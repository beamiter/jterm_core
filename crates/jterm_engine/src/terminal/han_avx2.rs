//! Decode eight validated core-Han triples per step.
use std::arch::x86_64::*;

/// # Safety
/// The current CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn decode(input: &[u8], output: &mut [char]) -> usize {
    const LEAD_MASK: i32 = 0x0249_0249;
    const CONTINUATION_MASK: i32 = 0x0db6_0db6;
    let mut count = 0;
    // Every load stays within input, including the four ignored lookahead bytes.
    while count + 8 <= output.len() && count * 3 + 28 <= input.len() {
        // SAFETY: The loop bounds cover the two unaligned 16-byte loads. AVX2 is
        // a caller precondition. Validated E4 B8 80..E9 BF BF triples decode
        // to U+4E00..U+9FFF, so all eight stored u32 lanes are valid chars.
        unsafe {
            let low = _mm_loadu_si128(input.as_ptr().add(count * 3).cast());
            let high = _mm_loadu_si128(input.as_ptr().add(count * 3 + 12).cast());
            let bytes = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(low), high);
            let continuation = _mm256_cmpeq_epi8(
                _mm256_and_si256(bytes, _mm256_set1_epi8(0xc0u8 as i8)),
                _mm256_set1_epi8(0x80u8 as i8),
            );
            if _mm256_movemask_epi8(continuation) & CONTINUATION_MASK != CONTINUATION_MASK {
                break;
            }
            let adjusted = _mm256_sub_epi8(bytes, _mm256_set1_epi8(0xe4u8 as i8));
            let leads = _mm256_cmpeq_epi8(_mm256_min_epu8(adjusted, _mm256_set1_epi8(5)), adjusted);
            if _mm256_movemask_epi8(leads) & LEAD_MASK != LEAD_MASK {
                break;
            }
            let too_low = _mm256_cmpgt_epi8(_mm256_set1_epi8(0xb8u8 as i8), bytes);
            let bad_low_han = _mm256_and_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(0xe4u8 as i8)),
                _mm256_srli_si256::<1>(too_low),
            );
            if _mm256_movemask_epi8(bad_low_han) & LEAD_MASK != 0 {
                break;
            }
            let lead = _mm256_shuffle_epi8(
                bytes,
                _mm256_broadcastsi128_si256(_mm_setr_epi8(
                    0, -128, -128, -128, 3, -128, -128, -128, 6, -128, -128, -128, 9, -128, -128,
                    -128,
                )),
            );
            let middle = _mm256_shuffle_epi8(
                bytes,
                _mm256_broadcastsi128_si256(_mm_setr_epi8(
                    1, -128, -128, -128, 4, -128, -128, -128, 7, -128, -128, -128, 10, -128, -128,
                    -128,
                )),
            );
            let tail = _mm256_shuffle_epi8(
                bytes,
                _mm256_broadcastsi128_si256(_mm_setr_epi8(
                    2, -128, -128, -128, 5, -128, -128, -128, 8, -128, -128, -128, 11, -128, -128,
                    -128,
                )),
            );
            let decoded = _mm256_or_si256(
                _mm256_slli_epi32::<12>(_mm256_and_si256(lead, _mm256_set1_epi32(15))),
                _mm256_or_si256(
                    _mm256_slli_epi32::<6>(_mm256_and_si256(middle, _mm256_set1_epi32(63))),
                    _mm256_and_si256(tail, _mm256_set1_epi32(63)),
                ),
            );
            _mm256_storeu_si256(output.as_mut_ptr().add(count).cast(), decoded);
        }
        count += 8;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference(input: &[u8], output: &mut [char]) -> usize {
        let mut count = 0;
        while count + 8 <= output.len() && count * 3 + 28 <= input.len() {
            let Ok(text) = std::str::from_utf8(&input[count * 3..count * 3 + 24]) else {
                break;
            };
            if text.chars().count() != 8
                || !text
                    .chars()
                    .all(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
            {
                break;
            }
            for (slot, ch) in output[count..count + 8].iter_mut().zip(text.chars()) {
                *slot = ch;
            }
            count += 8;
        }
        count
    }
    fn check(input: &[u8], capacity: usize) {
        let mut a = vec!['X'; capacity + 2];
        let mut b = a.clone();
        // SAFETY: Each test checks AVX2 before reaching this helper.
        let actual = unsafe { decode(input, &mut a[1..1 + capacity]) };
        let expected = reference(input, &mut b[1..1 + capacity]);
        assert_eq!(actual, expected, "input {input:?} capacity{capacity}");
        assert_eq!(a, b);
    }
    #[test]
    fn every_core_han_scalar_and_corruption_matches_standard_utf8() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        for scalar in 0x4e00..=0x9fff {
            for lane in 0..8 {
                let mut chars = ['界'; 8];
                chars[lane] = char::from_u32(scalar).unwrap();
                let mut bytes = chars.iter().collect::<String>().into_bytes();
                bytes.extend_from_slice(&[0xff, 0, 0xe4, 0xbf]);
                check(&bytes, 8);
            }
        }
        let mut bytes = "一界中鿿一界中鿿".as_bytes().to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        for position in 0..24 {
            for value in 0..=255 {
                let mut changed = bytes.clone();
                changed[position] = value;
                check(&changed, 8);
            }
        }
    }
    #[test]
    fn lengths_capacity_unaligned_windows_and_lookahead_stay_bounded() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut bytes = "一界中鿿一界中鿿".repeat(6).into_bytes();
        bytes.extend_from_slice(&[0xff, 0xe4, 0x80, 0]);
        for offset in 0..16 {
            let mut window = vec![0; offset];
            window.extend_from_slice(&bytes);
            for len in 0..=bytes.len() {
                for capacity in [0, 1, 7, 8, 9, 15, 16, 31, 42, 43, 48] {
                    check(&window[offset..offset + len], capacity);
                }
            }
        }
    }
}
