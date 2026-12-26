use super::{
    Color, HyperlinkId, StyleFlags, TerminalCell, DEFAULT_COLOR_TAG, PRINTED_SPACE_BIT,
    TAB_PADDING_BIT,
};
use core::mem::{offset_of, size_of, MaybeUninit};
use std::sync::Arc;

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

// Color has an explicit byte discriminant. Build the template without
// reading padding or inactive enum payload bytes.
const DEFAULT: [u8; CELL] = {
    let mut cell = [0; CELL];
    cell[offset_of!(TerminalCell, foreground)] = DEFAULT_COLOR_TAG;
    cell[offset_of!(TerminalCell, background)] = DEFAULT_COLOR_TAG;
    cell
};

/// Decode a plain history span straight into the immutable row allocation.
///
/// # Safety
/// Requires AVX2. The space flags may only affect the upper byte.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn archived_cells(bytes: &[u8], width: usize, flags: u16) -> Arc<[TerminalCell]> {
    debug_assert!(matches!(flags, 0 | PRINTED_SPACE_BIT | TAB_PADDING_BIT));
    let mut cells = Arc::new_uninit_slice(width);
    let slots = Arc::get_mut(&mut cells).expect("new row is unique");
    let (text, padding) = slots.split_at_mut(bytes.len());
    // SAFETY: The caller checked AVX2. DEFAULT is a complete byte template.
    let (painted, _) = unsafe { write_slots::<false>(text, bytes, DEFAULT, flags) };
    for (slot, &byte) in text[painted..].iter_mut().zip(&bytes[painted..]) {
        slot.write(super::ScrollbackLine::plain_cell_with_space(
            char::from(byte),
            flags,
        ));
    }
    padding.fill(MaybeUninit::new(TerminalCell::DEFAULT));
    // SAFETY: The vector loop initializes the first painted slots. The equal
    // length tails cover the rest of text, and fill initializes all padding.
    unsafe { cells.assume_init() }
}

/// The space flags and the scalar remainder table use the same tracking mode.
///
/// # Safety
/// The current CPU must support AVX2.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn write_default_cells<const CHECK_SPACES: bool>(
    target: &mut [TerminalCell],
    bytes: &[u8],
    flags: u16,
    table: &[TerminalCell; 256],
) -> bool {
    debug_assert!(matches!(flags, PRINTED_SPACE_BIT | TAB_PADDING_BIT));
    let len = target.len().min(bytes.len());
    let target = &mut target[..len];
    let bytes = &bytes[..len];
    // SAFETY: the caller checked AVX2. The constant is a complete cell
    // with default colors, a zero scalar and no rendition or link.
    let (painted, mut spaces) =
        unsafe { write_groups::<CHECK_SPACES>(target, bytes, DEFAULT, flags) };
    for (dst, &byte) in target[painted..].iter_mut().zip(&bytes[painted..]) {
        *dst = table[usize::from(byte)];
        spaces |= CHECK_SPACES && byte == b' ';
    }
    spaces
}

// Build the full in-memory color explicitly. Only the discriminant is
// guaranteed initialized on a named color, even when loaded from a cell.
fn color_bytes(color: Color) -> [u8; 4] {
    let tag = color.tag();
    match color {
        Color::Rgb(r, g, b) => [tag, r, g, b],
        Color::Indexed(i) => [tag, i, 0, 0],
        _ => [tag, 0, 0, 0],
    }
}

/// # Safety
/// The CPU must support AVX2. Space flags can differ only in the high byte.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn write_styled_cells(
    target: &mut [TerminalCell],
    bytes: &[u8],
    rendition: TerminalCell,
    space_flags: StyleFlags,
) {
    const FG: usize = offset_of!(TerminalCell, foreground);
    const BG: usize = offset_of!(TerminalCell, background);
    const LINK: usize = offset_of!(TerminalCell, hyperlink_id);
    let delta = rendition.flags.0 ^ space_flags.0;
    debug_assert_eq!(delta & 0xff, 0);
    let mut raw = [0u8; CELL];
    raw[FG..FG + 4].copy_from_slice(&color_bytes(rendition.foreground));
    raw[BG..BG + 4].copy_from_slice(&color_bytes(rendition.background));
    raw[FLAGS..FLAGS + 2].copy_from_slice(&rendition.flags.0.to_le_bytes());
    raw[LINK..LINK + 2].copy_from_slice(&rendition.hyperlink_id.as_raw().to_le_bytes());
    let len = target.len().min(bytes.len());
    let target = &mut target[..len];
    let bytes = &bytes[..len];
    // SAFETY: the caller checked AVX2. The byte template above has a
    // zero character and only initialized color fields and storage.
    let (painted, _) = unsafe { write_groups::<false>(target, bytes, raw, delta) };
    for (target, &byte) in target[painted..].iter_mut().zip(&bytes[painted..]) {
        *target = TerminalCell {
            character: char::from(byte),
            flags: StyleFlags(rendition.flags.0 ^ (delta * u16::from(byte == b' '))),
            ..rendition
        };
    }
}

/// # Safety
/// Requires AVX2 and a complete initialized representation of a cell with
/// a zero scalar. The only overlay outside that scalar is a space flag delta.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn write_groups<const CHECK_SPACES: bool>(
    target: &mut [TerminalCell],
    bytes: &[u8],
    raw: [u8; CELL],
    delta: u16,
) -> (usize, bool) {
    // SAFETY: MaybeUninit has the cell's alignment and layout. write_slots
    // only overwrites complete cells with initialized representations.
    unsafe {
        let slots = std::slice::from_raw_parts_mut(target.as_mut_ptr().cast(), target.len());
        write_slots::<CHECK_SPACES>(slots, bytes, raw, delta)
    }
}

/// # Safety
/// Same template and CPU requirements as write_groups. Initializes complete
/// groups of eight slots and returns the number written.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn write_slots<const CHECK_SPACES: bool>(
    target: &mut [MaybeUninit<TerminalCell>],
    bytes: &[u8],
    raw: [u8; CELL],
    delta: u16,
) -> (usize, bool) {
    use core::arch::x86_64::*;
    // SAFETY: each input covers eight bytes and four stores cover exactly
    // eight cells. Shuffle masks touch only character and space flag bytes.
    unsafe {
        let template = _mm256_broadcastsi128_si256(_mm_loadu_si128(raw.as_ptr().cast()));
        let mask_01 = _mm256_loadu_si256(MASK_01.as_ptr().cast());
        let mask_23 = _mm256_loadu_si256(MASK_23.as_ptr().cast());
        let mask_45 = _mm256_loadu_si256(MASK_45.as_ptr().cast());
        let mask_67 = _mm256_loadu_si256(MASK_67.as_ptr().cast());
        let spaces = _mm_set1_epi8(b' ' as i8);
        let flag_bytes = _mm_set1_epi8((delta >> 8) as i8);
        let len = target.len().min(bytes.len()) / 8 * 8;
        let mut found = _mm_setzero_si128();
        let groups = target.chunks_exact_mut(8);
        let bytes = bytes.chunks_exact(8);
        for (cells, chars) in groups.zip(bytes) {
            let chars = _mm_cvtsi64_si128(i64::from_le_bytes(chars.try_into().unwrap()));
            let space = _mm_cmpeq_epi8(chars, spaces);
            if CHECK_SPACES {
                found = _mm_or_si128(found, space);
            }
            let space_flags = _mm_and_si128(space, flag_bytes);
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
            _mm256_storeu_si256(
                cells.add(2),
                _mm256_xor_si256(template, _mm256_shuffle_epi8(pairs, mask_45)),
            );
            _mm256_storeu_si256(
                cells.add(3),
                _mm256_xor_si256(template, _mm256_shuffle_epi8(pairs, mask_67)),
            );
        }
        (len, CHECK_SPACES && _mm_movemask_epi8(found) != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_writes_preserve_rendition_and_toggle_only_space_flags() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let bytes: Vec<u8> = (0..96)
            .map(|i| if i % 5 == 2 { b' ' } else { b'!' + i % 93 })
            .collect();
        let sentinel = TerminalCell::default();
        for (foreground, background) in [
            (Color::Rgb(19, 200, 117), Color::Rgb(237, 19, 53)),
            (Color::Rgb(1, 0, 255), Color::Default),
            (Color::Default, Color::Rgb(3, 45, 219)),
            (Color::Indexed(0), Color::Indexed(255)),
            (Color::BrightMagenta, Color::Yellow),
            (Color::BrightBlue, Color::Default),
            (Color::Default, Color::Default),
        ] {
            for ordinary_flags in [0x0001, 0x6dff, 0x1000, 0x2000] {
                let pen = TerminalCell {
                    character: '界',
                    foreground,
                    background,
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
                            for (cell, &byte) in expected[start..start + len].iter_mut().zip(&bytes)
                            {
                                *cell = TerminalCell {
                                    character: char::from(byte),
                                    flags: if byte == b' ' { space_flags } else { pen.flags },
                                    ..pen
                                };
                            }
                            // SAFETY: AVX2 and the space delta were checked above.
                            unsafe {
                                write_styled_cells(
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
    }

    #[test]
    fn detected_spaces_cover_every_lane_and_the_scalar_tail() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        for flags in [PRINTED_SPACE_BIT, TAB_PADDING_BIT] {
            let table = std::array::from_fn(|i| TerminalCell {
                character: char::from(i as u8),
                flags: StyleFlags(if i == usize::from(b' ') { flags } else { 0 }),
                ..TerminalCell::default()
            });
            let mut cells = [TerminalCell::default(); 135];
            for len in 0..=129 {
                for space in 0..=len {
                    let mut bytes = [b'x'; 136];
                    let offset = space % 7;
                    bytes[offset + space] = b' ';
                    // SAFETY: The test checked AVX2 above.
                    let found = unsafe {
                        write_default_cells::<true>(
                            &mut cells[..len],
                            &bytes[offset..offset + len],
                            flags,
                            &table,
                        )
                    };
                    assert_eq!(found, space < len, "len={len} space={space}");
                    if found {
                        assert_eq!(cells[space], table[usize::from(b' ')]);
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
                        write_default_cells::<false>(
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
