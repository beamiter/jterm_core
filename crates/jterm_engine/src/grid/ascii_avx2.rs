use super::{
    Color, HyperlinkId, StyleFlags, TerminalCell, DEFAULT_COLOR_TAG, PRINTED_SPACE_BIT,
    TAB_PADDING_BIT,
};
use core::mem::{offset_of, size_of};

const CELL: usize = 16;
const CHARACTER: usize = offset_of!(TerminalCell, character);
const FLAGS: usize = offset_of!(TerminalCell, flags);
const _: () = {
    assert!(size_of::<TerminalCell>() == CELL);
    assert!(size_of::<char>() == 4 && size_of::<Color>() == 4);
    assert!(size_of::<StyleFlags>() == 2 && offset_of!(StyleFlags, 0) == 0);
    assert!(size_of::<HyperlinkId>() == 2 && HyperlinkId::NONE.as_raw() == 0);
    assert!((PRINTED_SPACE_BIT | TAB_PADDING_BIT) & 0xff == 0);
};

const fn pair_mask(pair: u8) -> [u8; 2 * CELL] {
    let mut bytes = [0x80; 2 * CELL];
    bytes[CHARACTER] = pair * 4;
    bytes[FLAGS + 1] = pair * 4 + 1;
    bytes[CELL + CHARACTER] = pair * 4 + 2;
    bytes[CELL + FLAGS + 1] = pair * 4 + 3;
    bytes
}

const MASK_01: [u8; 2 * CELL] = pair_mask(0);
const MASK_23: [u8; 2 * CELL] = pair_mask(1);
const MASK_45: [u8; 2 * CELL] = pair_mask(2);
const MASK_67: [u8; 2 * CELL] = pair_mask(3);

/// The space flags and the scalar remainder table use the same tracking mode.
///
/// # Safety
/// The current CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn write_default_cells(
    target: &mut [TerminalCell],
    bytes: &[u8],
    flags: u16,
    table: &[TerminalCell; 256],
) {
    use core::arch::x86_64::*;
    // Color has an explicit byte discriminant. Build the template without
    // reading padding or inactive enum payload bytes.
    const DEFAULT: [u8; CELL] = {
        let mut cell = [0; CELL];
        cell[offset_of!(TerminalCell, foreground)] = DEFAULT_COLOR_TAG;
        cell[offset_of!(TerminalCell, background)] = DEFAULT_COLOR_TAG;
        cell
    };
    debug_assert!(matches!(flags, PRINTED_SPACE_BIT | TAB_PADDING_BIT));
    let len = target.len().min(bytes.len());
    let target = &mut target[..len];
    let bytes = &bytes[..len];
    // SAFETY: These loads cover initialized byte arrays. Each output lane
    // has a valid scalar, two default colors, valid space flags and no link.
    // Each four-store group covers exactly eight cells of the mutable slice.
    unsafe {
        let template = _mm256_broadcastsi128_si256(_mm_loadu_si128(DEFAULT.as_ptr().cast()));
        let mask_01 = _mm256_loadu_si256(MASK_01.as_ptr().cast());
        let mask_23 = _mm256_loadu_si256(MASK_23.as_ptr().cast());
        let mask_45 = _mm256_loadu_si256(MASK_45.as_ptr().cast());
        let mask_67 = _mm256_loadu_si256(MASK_67.as_ptr().cast());
        let spaces = _mm_set1_epi8(b' ' as i8);
        let flag_bytes = _mm_set1_epi8((flags >> 8) as i8);
        let mut groups = target.chunks_exact_mut(8);
        let mut bytes = bytes.chunks_exact(8);
        for (cells, chars) in groups.by_ref().zip(bytes.by_ref()) {
            let chars = _mm_cvtsi64_si128(i64::from_le_bytes(chars.try_into().unwrap()));
            let space_flags = _mm_and_si128(_mm_cmpeq_epi8(chars, spaces), flag_bytes);
            let pairs = _mm256_broadcastsi128_si256(_mm_unpacklo_epi8(chars, space_flags));
            let cells = cells.as_mut_ptr().cast::<__m256i>();
            _mm256_storeu_si256(
                cells,
                _mm256_or_si256(template, _mm256_shuffle_epi8(pairs, mask_01)),
            );
            _mm256_storeu_si256(
                cells.add(1),
                _mm256_or_si256(template, _mm256_shuffle_epi8(pairs, mask_23)),
            );
            _mm256_storeu_si256(
                cells.add(2),
                _mm256_or_si256(template, _mm256_shuffle_epi8(pairs, mask_45)),
            );
            _mm256_storeu_si256(
                cells.add(3),
                _mm256_or_si256(template, _mm256_shuffle_epi8(pairs, mask_67)),
            );
        }
        for (target, &byte) in groups.into_remainder().iter_mut().zip(bytes.remainder()) {
            *target = table[usize::from(byte)];
        }
    }
}

/// # Safety
/// The CPU must support AVX2 and both colors must be RGB. The space flags
/// may differ from the ordinary flags only in their high byte.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn write_rgb_cells(
    target: &mut [TerminalCell],
    bytes: &[u8],
    mut rendition: TerminalCell,
    space_flags: StyleFlags,
) {
    use core::arch::x86_64::*;
    let delta = rendition.flags.0 ^ space_flags.0;
    debug_assert!(delta & 0xff == 0);
    debug_assert!(
        matches!(rendition.foreground, Color::Rgb(..))
            && matches!(rendition.background, Color::Rgb(..))
    );
    rendition.character = '\0';
    let len = target.len().min(bytes.len());
    let target = &mut target[..len];
    let bytes = &bytes[..len];
    // Both RGB values occupy four initialized bytes, and the remaining
    // fields fill the cell without padding. The caller checked AVX2.
    unsafe {
        let template =
            _mm256_broadcastsi128_si256(_mm_loadu_si128(core::ptr::from_ref(&rendition).cast()));
        let mask_01 = _mm256_loadu_si256(MASK_01.as_ptr().cast());
        let mask_23 = _mm256_loadu_si256(MASK_23.as_ptr().cast());
        let spaces = _mm_set1_epi8(b' ' as i8);
        let flag_bytes = _mm_set1_epi8((delta >> 8) as i8);
        let mut groups = target.chunks_exact_mut(4);
        let mut bytes = bytes.chunks_exact(4);
        for (cells, chars) in groups.by_ref().zip(bytes.by_ref()) {
            let chars = _mm_cvtsi32_si128(i32::from_le_bytes(chars.try_into().unwrap()));
            let space_flags = _mm_and_si128(_mm_cmpeq_epi8(chars, spaces), flag_bytes);
            let pairs = _mm256_broadcastsi128_si256(_mm_unpacklo_epi8(chars, space_flags));
            let cells = cells.as_mut_ptr().cast::<__m256i>();
            _mm256_storeu_si256(
                cells,
                _mm256_xor_si256(template, _mm256_shuffle_epi8(pairs, mask_01)),
            );
            _mm256_storeu_si256(
                cells.add(1),
                _mm256_xor_si256(template, _mm256_shuffle_epi8(pairs, mask_23)),
            );
        }
        for (target, &byte) in groups.into_remainder().iter_mut().zip(bytes.remainder()) {
            *target = TerminalCell {
                character: char::from(byte),
                flags: StyleFlags(rendition.flags.0 ^ (delta * u16::from(byte == b' '))),
                ..rendition
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_writes_preserve_rendition_and_toggle_only_space_flags() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let bytes: Vec<u8> = (0..96)
            .map(|i| if i % 5 == 2 { b' ' } else { b'!' + i % 93 })
            .collect();
        let sentinel = TerminalCell::default();
        for ordinary_flags in [0x0001, 0x6dff, 0x1000, 0x2000] {
            let pen = TerminalCell {
                character: '界',
                foreground: Color::Rgb(19, 200, 117),
                background: Color::Rgb(237, 19, 53),
                flags: StyleFlags(ordinary_flags),
                hyperlink_id: HyperlinkId::from_raw(513),
            };
            for delta in [
                0,
                PRINTED_SPACE_BIT,
                TAB_PADDING_BIT,
                PRINTED_SPACE_BIT | TAB_PADDING_BIT,
            ] {
                let space_flags = StyleFlags(ordinary_flags ^ delta);
                for start in 0..4 {
                    for len in 0..=bytes.len() {
                        let mut actual = vec![sentinel; start + len + 2];
                        let mut expected = actual.clone();
                        for (cell, &byte) in expected[start..start + len].iter_mut().zip(&bytes) {
                            *cell = TerminalCell {
                                character: char::from(byte),
                                flags: if byte == b' ' { space_flags } else { pen.flags },
                                ..pen
                            };
                        }
                        // SAFETY: AVX2 was checked and the pen has two RGB colors.
                        unsafe {
                            write_rgb_cells(
                                &mut actual[start..start + len],
                                &bytes,
                                pen,
                                space_flags,
                            )
                        };
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn writes_match_typed_ascii_cells_across_group_boundaries() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        for flags in [PRINTED_SPACE_BIT, TAB_PADDING_BIT] {
            let table = std::array::from_fn(|byte| TerminalCell {
                character: char::from(byte as u8),
                flags: StyleFlags(if byte == usize::from(b' ') { flags } else { 0 }),
                ..TerminalCell::default()
            });
            let bytes: Vec<u8> = (b' '..=b'~').chain(b' '..=b'~').collect();
            let sentinel = TerminalCell {
                character: '界',
                foreground: Color::Rgb(3, 5, 7),
                background: Color::Indexed(12),
                flags: StyleFlags(3),
                hyperlink_id: HyperlinkId::from_raw(5),
            };
            for offset in 1..=4 {
                for len in 0..=bytes.len() {
                    let mut expected = vec![sentinel; offset + len + 1];
                    let mut actual = expected.clone();
                    for (target, &byte) in expected[offset..offset + len].iter_mut().zip(&bytes) {
                        *target = table[usize::from(byte)];
                    }
                    // SAFETY: The test checked AVX2.
                    unsafe {
                        write_default_cells(
                            &mut actual[offset..offset + len],
                            &bytes[..len],
                            flags,
                            &table,
                        );
                    }
                    assert_eq!(actual, expected, "offset={offset} len={len}");
                }
            }
        }
    }
}
