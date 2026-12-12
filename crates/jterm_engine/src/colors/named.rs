//! X.Org rgb 1.1.0 names, retaining explicit space-separated aliases.
//! Source: <https://www.x.org/releases/individual/app/rgb-1.1.0.tar.xz>
//! rgb.txt SHA256: 3ab43100fec61f86ae6b7abebbf62fda355dff88c7ec9f0eed332520ddbb7965
//! Redistribution terms: X11-COPYING in this directory.
use super::Rgb;

const DATA: &str = include_str!("x11-names.txt");
const COUNT: usize = {
    let bytes = DATA.as_bytes();
    let mut count = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            count += 1;
        }
        index += 1;
    }
    count
};
const OFFSETS: [u16; COUNT] = {
    let bytes = DATA.as_bytes();
    assert!(bytes.len() < u16::MAX as usize);
    let mut offsets = [0; COUNT];
    let mut record = 1;
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] == b'\n' {
            offsets[record] = (index + 1) as u16;
            record += 1;
        }
        index += 1;
    }
    offsets
};

pub(super) fn parse(spec: &str) -> Option<Rgb> {
    if !spec.is_ascii() {
        return None;
    }
    let name = spec.to_ascii_lowercase();
    let record = |index: usize| {
        let start = usize::from(OFFSETS[index]);
        let end = OFFSETS
            .get(index + 1)
            .map_or(DATA.len(), |&offset| usize::from(offset));
        &DATA[start..end - 1]
    };
    let index = OFFSETS
        .binary_search_by(|offset| {
            let tail = &DATA[usize::from(*offset)..];
            let end = tail.find('\n').unwrap();
            tail[7..end].cmp(name.as_str())
        })
        .ok()?;
    let hex = record(index).as_bytes();
    let nibble = |value: u8| {
        if value <= b'9' {
            value - b'0'
        } else {
            value - b'a' + 10
        }
    };
    let channel = |at: usize| (nibble(hex[at]) << 4) | nibble(hex[at + 1]);
    Some((channel(0), channel(2), channel(4)))
}
