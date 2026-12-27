//! Request RGBA output for simple lossless WebP without copying the payload.
use std::io::{self, BufRead, Cursor, Read, Seek, SeekFrom};

// RFC 9649 §3.4 places alpha_is_used at bit 28 after the 21-byte prefix.
// It's only a hint. image-webp uses it to choose RGB or RGBA output.
// Asking for RGBA preserves actual alpha samples and avoids a second
// full-size canvas for opaque VP8L images.
pub(super) fn rgba_reader(bytes: &[u8]) -> impl BufRead + Seek + '_ {
    let mut header = bytes
        .first_chunk::<25>()
        .copied()
        .filter(|h| &h[12..16] == b"VP8L" && h[24] & 0x10 == 0);
    if let Some(h) = &mut header {
        h[24] |= 0x10;
    }
    Input {
        data: Cursor::new(bytes),
        header,
    }
}

struct Input<'a> {
    data: Cursor<&'a [u8]>,
    header: Option<[u8; 25]>,
}

impl BufRead for Input<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let pos = self.data.position();
        if let Some(header) = self.header.as_ref().filter(|h| pos < h.len() as u64) {
            return Ok(&header[pos as usize..]);
        }
        self.data.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.data.consume(amount);
    }
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.data.seek(from)
    }
}
