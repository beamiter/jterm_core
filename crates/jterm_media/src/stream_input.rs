//! Ingress is bounded in bytes, regardless of PTY fragmentation. A single
//! consumer claims the stream. Only the built-in player can split its read
//! cursor before reading, so a blocked video pipe cannot starve the audio pipe.
use jterm_engine::terminal::RasterStream;
use std::{
    collections::VecDeque,
    io::{self, Read},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use super::Stream;

const MAX_PACKET: usize = 32768;
const CAPACITY: usize = 64 * MAX_PACKET;
const READ_TIMEOUT: Duration = Duration::from_millis(100);

struct Buffer {
    bytes: VecDeque<u8>,
    // Relative to the first retained byte. None denotes an inactive reader.
    cursor: [Option<usize>; 2],
    next: Option<u32>,
}

impl Buffer {
    fn release(&mut self) {
        let n = self
            .cursor
            .iter()
            .flatten()
            .copied()
            .min()
            .unwrap_or(self.bytes.len());
        self.bytes.drain(..n);
        for offset in self.cursor.iter_mut().flatten() {
            *offset -= n;
        }
    }
}

pub(super) struct Ingress {
    buffer: Mutex<Buffer>,
    ready: Condvar,
}

impl Ingress {
    pub(super) fn open() -> (Arc<Self>, StreamInput) {
        let source = Arc::new(Self {
            buffer: Mutex::new(Buffer {
                bytes: VecDeque::with_capacity(CAPACITY),
                cursor: [Some(0), None],
                next: Some(1),
            }),
            ready: Condvar::new(),
        });
        (source.clone(), StreamInput { source, index: 0 })
    }

    fn append(&self, seq: u32, data: &[u8]) -> bool {
        let Ok(mut b) = self.buffer.lock() else {
            return false;
        };
        let Some(expected) = b.next.take() else {
            return false;
        };
        let valid = seq == expected
            && data.len() <= MAX_PACKET
            && data.len() <= CAPACITY - b.bytes.len()
            && (data.is_empty() || seq < u32::MAX);
        if valid && !data.is_empty() {
            b.bytes.extend(data);
            b.next = Some(seq + 1);
        }
        drop(b);
        self.ready.notify_all();
        valid
    }

    pub(super) fn close(&self) {
        if let Ok(mut b) = self.buffer.lock() {
            b.next = None;
        }
        self.ready.notify_all();
    }
}

impl RasterStream for Stream {
    fn push(&self, seq: u32, data: &[u8]) -> bool {
        self.ingress.append(seq, data)
    }
}

/// Single-consumer encoded Matroska stream. Read only on a worker thread.
pub struct StreamInput {
    source: Arc<Ingress>,
    index: usize,
}

impl StreamInput {
    pub(super) fn audio_reader(&self) -> Self {
        let mut b = self.source.buffer.lock().unwrap();
        debug_assert!(self.index == 0 && b.cursor[1].is_none());
        b.cursor[1] = b.cursor[0];
        Self {
            source: self.source.clone(),
            index: 1,
        }
    }
}

impl Drop for StreamInput {
    fn drop(&mut self) {
        if let Ok(mut b) = self.source.buffer.lock() {
            b.cursor[self.index] = None;
            b.release();
            if b.cursor == [None, None] {
                b.next = None;
            }
        }
    }
}

impl Read for StreamInput {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let buffer = self.source.buffer.lock().unwrap();
        let (mut b, _) = self
            .source
            .ready
            .wait_timeout_while(buffer, READ_TIMEOUT, |b| {
                b.next.is_some() && b.cursor[self.index] == Some(b.bytes.len())
            })
            .unwrap();
        let start = b.cursor[self.index].unwrap();
        let n = (b.bytes.len() - start).min(out.len()).min(MAX_PACKET);
        if n == 0 {
            return if b.next.is_some() {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                Ok(0)
            };
        }
        let (a, z) = b.bytes.as_slices();
        let first = a.len().saturating_sub(start).min(n);
        if first != 0 {
            out[..first].copy_from_slice(&a[start..start + first]);
        }
        let right = start.saturating_sub(a.len());
        out[first..n].copy_from_slice(&z[right..right + n - first]);
        b.cursor[self.index] = Some(start + n);
        b.release();
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_lag_wraparound_and_release_never_desynchronize_the_tracks() {
        let (source, mut video) = Ingress::open();
        let mut audio = video.audio_reader();
        let mut block = [0; MAX_PACKET];
        for i in 1..=64 {
            assert!(source.append(i, &vec![i as u8; MAX_PACKET]));
            audio.read_exact(&mut block).unwrap();
            assert_eq!(block[0], i as u8);
        }
        video.read_exact(&mut block[..37]).unwrap();
        assert!(source.append(65, &[65; 37]));
        video.read_exact(&mut block).unwrap();
        assert_eq!(block[MAX_PACKET - 38], 1);
        assert_eq!(block[MAX_PACKET - 37], 2);
        drop(video);
        assert!(source.append(66, b"end"));
        source.close();
        let mut rest = Vec::new();
        audio.read_to_end(&mut rest).unwrap();
        assert_eq!(&rest[..37], &[65; 37]);
        assert_eq!(&rest[37..], b"end");
    }
}
