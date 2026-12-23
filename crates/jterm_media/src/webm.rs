//! Finite WebM clips with one VP8 video track and unlaced SimpleBlocks.
//! Iterate bounded slices at fixed nesting depths. Never seek to offsets in
//! the file, recurse on an unknown element or allocate by a declared size.
use super::{video::Clip, MAX_MEDIA_FRAMES};

fn uint(bytes: &[u8]) -> Option<u64> {
    if !(1..=8).contains(&bytes.len()) {
        return None;
    }
    let mut buf = [0; 8];
    buf[8 - bytes.len()..].copy_from_slice(bytes);
    Some(u64::from_be_bytes(buf))
}

fn vint(input: &mut &[u8], id: bool) -> Option<u64> {
    let n = input.first()?.leading_zeros() as usize + 1;
    if n > if id { 4 } else { 8 } {
        return None;
    }
    let value = uint(input.get(..n)?)?;
    *input = &input[n..];
    if id {
        return Some(value);
    }
    let mask = (1_u64 << (7 * n)) - 1;
    let value = value & mask;
    (value != mask).then_some(value) // unknown-length streams are not clips
}

fn elements<'a>(
    mut input: &'a [u8],
    mut visit: impl FnMut(u64, &'a [u8]) -> Option<()>,
) -> Option<()> {
    while !input.is_empty() {
        let id = vint(&mut input, true)?;
        let n = usize::try_from(vint(&mut input, false)?).ok()?;
        visit(id, input.get(..n)?)?;
        input = &input[n..];
    }
    Some(())
}

fn field(bytes: &[u8], wanted: u64) -> Option<&[u8]> {
    let mut found = None;
    elements(bytes, |id, payload| {
        if id == wanted && found.replace(payload).is_some() {
            return None;
        }
        Some(())
    })?;
    found
}

#[cfg(all(feature = "ffmpeg", target_os = "linux"))]
pub(super) fn single_track(bytes: &[u8]) -> bool {
    // field() rejects duplicates, including a second TrackEntry.
    field(bytes, 0x18538067)
        .and_then(|segment| field(segment, 0x1654ae6b))
        .and_then(|tracks| field(tracks, 0xae))
        .is_some()
}

pub(super) fn parse(bytes: &[u8]) -> Option<Clip<'_>> {
    if field(field(bytes, 0x1a45dfa3)?, 0x4282)? != b"webm" {
        return None;
    }
    let segment = field(bytes, 0x18538067)?;
    let mut tick_ns = 1_000_000;
    elements(field(segment, 0x1549a966)?, |id, data| {
        if id == 0x2ad7b1 {
            tick_ns = uint(data)?;
        }
        Some(())
    })?;
    let mut video = None;
    elements(field(segment, 0x1654ae6b)?, |id, track| {
        if id == 0xae && uint(field(track, 0x83)?)? == 1 {
            if video.is_some() || field(track, 0x86)? != b"V_VP8" {
                return None;
            }
            let dimensions = field(track, 0xe0)?;
            let width = u32::try_from(uint(field(dimensions, 0xb0)?)?).ok()?;
            let height = u32::try_from(uint(field(dimensions, 0xba)?)?).ok()?;
            video = Some((uint(field(track, 0xd7)?)?, (width, height)));
        }
        Some(())
    })?;
    let (track, size) = video?;
    if track == 0 || tick_ns == 0 {
        return None;
    }
    let mut packets = Vec::new();
    elements(segment, |id, cluster| {
        if id != 0x1f43b675 {
            return Some(());
        }
        let base = uint(field(cluster, 0xe7)?)?;
        elements(cluster, |id, mut block| {
            if id == 0xa0 {
                return None;
            } // BlockGroup
            if id != 0xa3 || vint(&mut block, false)? != track {
                return Some(());
            }
            let [hi, lo, flags, data @ ..] = block else {
                return None;
            };
            if flags & 0x06 != 0 || packets.len() >= MAX_MEDIA_FRAMES {
                return None;
            }
            let offset = i16::from_be_bytes([*hi, *lo]);
            let timestamp = base.checked_add_signed(i64::from(offset))?;
            packets.push((timestamp, data));
            Some(())
        })
    })?;
    Some(Clip {
        size,
        tick_ns: (tick_ns, 1),
        packets,
    })
}
