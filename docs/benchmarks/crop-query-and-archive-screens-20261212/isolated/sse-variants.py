from pathlib import Path
import shutil,sys
w=Path(sys.argv[1]);f=Path('crates/jterm_engine/src/grid/compact_ascii_spans.rs')
base=(w/'base'/f).read_text()
cfg='all(target_arch = "x86_64", target_feature = "sse2")'
for name,space,transitions in [('space-sse2',True,False),('transitions-sse2',False,True),('both-sse2',True,True)]:
 d=w/name
 shutil.copytree(w/'base',d,ignore=shutil.ignore_patterns('target'))
 s=base
 if space:
  a=s.index('fn ascii_space_mask(text:')
  s=s[:a]+'''#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
fn ascii_space_mask(text: &[u8]) -> u128 {
    use core::arch::x86_64::*;
    let spaces = _mm_set1_epi8(b' ' as i8);
    let mut occupied = 0;
    let mut chunks = text.chunks_exact(16);
    for (index, chunk) in chunks.by_ref().enumerate() {
        // SAFETY: This unaligned read covers precisely the initialized 16-byte chunk.
        let input = unsafe { _mm_loadu_si128(chunk.as_ptr().cast()) };
        let matches = _mm_movemask_epi8(_mm_cmpeq_epi8(input, spaces)) as u16;
        occupied |= u128::from(matches) << (index * 16);
    }
    let tail = chunks.remainder();
    for (column, &byte) in (text.len() - tail.len()..).zip(tail) {
        occupied |= u128::from(byte == b' ') << column;
    }
    occupied
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
'''+s[a:]
 if transitions:
  start=s.index('    let mut left =',s.index('fn smaller_than_legacy'))
  stop=s.index('    runs += left\n        .remainder()',start)
  s=s[:start]+'''    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    let width = 16;
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
    let width = 8;
    let mut left = text[..text.len() - 1].chunks_exact(width);
    let mut right = text[1..].chunks_exact(width);
    for (left, right) in left.by_ref().zip(right.by_ref()) {
        runs += character_changes(left, right);
        if runs > limit {
            return true;
        }
    }
'''+s[stop:]
  a=s.index('fn archived_spaces')
  s=s[:a]+'''#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[inline]
fn character_changes(left: &[u8], right: &[u8]) -> usize {
    use core::arch::x86_64::*;
    debug_assert_eq!(left.len(), 16);
    debug_assert_eq!(right.len(), 16);
    // SAFETY: Both unaligned reads cover exact 16-byte chunks of initialized ASCII.
    let (left, right) = unsafe {
        (_mm_loadu_si128(left.as_ptr().cast()), _mm_loadu_si128(right.as_ptr().cast()))
    };
    let same = _mm_movemask_epi8(_mm_cmpeq_epi8(left, right)) as u16;
    (!same).count_ones() as usize
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
#[inline]
fn character_changes(left: &[u8], right: &[u8]) -> usize {
    let difference = u64::from_le_bytes(left.try_into().unwrap())
        ^ u64::from_le_bytes(right.try_into().unwrap());
    // All bytes are ASCII. Adding 127 sets the high bit exactly for a
    // nonzero XOR byte without carrying to a neighboring byte.
    let high = difference.wrapping_add(0x7f7f_7f7f_7f7f_7f7f) & 0x8080_8080_8080_8080;
    high.count_ones() as usize
}

'''+s[a:]
 (d/f).write_text(s)
