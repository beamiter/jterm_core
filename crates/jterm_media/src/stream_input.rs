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

use super::{Stream, StreamIngressStats};

const MAX_PACKET: usize = 32768;
const READ_TIMEOUT: Duration = Duration::from_millis(100);

enum Rejection {
    Sequence,
    PacketSize,
    Overflow([usize; 2]),
}

struct Buffer {
    bytes: VecDeque<u8>,
    capacity: usize,
    high_water: usize,
    rejection: Option<Rejection>,
    // Relative to the first retained byte. None denotes an inactive reader.
    cursor: [Option<usize>; 2],
    next: Option<u32>,
}

impl Buffer {
    fn release(&mut self) {
        let Some(n) = self.cursor.iter().flatten().copied().min() else {
            // A history snapshot can keep the stream alive indefinitely.
            // With no readers left, retain only its admission and diagnostics.
            self.next = None;
            self.bytes = VecDeque::new();
            return;
        };
        if n != 0 {
            self.bytes.drain(..n);
            for offset in self.cursor.iter_mut().flatten() {
                *offset -= n;
            }
        }
        // Native decoders may retain their input handle after reading EOF.
        if self.next.is_none() && self.bytes.is_empty() {
            self.bytes = VecDeque::new();
        }
    }
}

pub(super) struct Ingress {
    buffer: Mutex<Buffer>,
    ready: Condvar,
}

impl Ingress {
    pub(super) fn open(capacity: usize) -> (Arc<Self>, StreamInput) {
        let source = Arc::new(Self {
            buffer: Mutex::new(Buffer {
                bytes: VecDeque::with_capacity(capacity),
                capacity,
                high_water: 0,
                rejection: None,
                cursor: [Some(0), None],
                next: Some(1),
            }),
            ready: Condvar::new(),
        });
        (source.clone(), StreamInput { source, index: 0 })
    }

    pub(super) fn stats(&self) -> StreamIngressStats {
        let b = self.buffer.lock().unwrap();
        StreamIngressStats {
            high_water_bytes: b.high_water,
            capacity_bytes: b.capacity,
            rejected: b.rejection.is_some(),
            overflow_unread: match b.rejection {
                Some(Rejection::Overflow(unread)) => Some(unread),
                _ => None,
            },
        }
    }

    fn append(&self, seq: u32, data: &[u8]) -> bool {
        let Ok(mut b) = self.buffer.lock() else {
            return false;
        };
        let Some(expected) = b.next.take() else {
            return false;
        };
        // Record the first failure before either reader drains the prefix.
        // A malformed packet is not evidence of pressure, even on a full ring.
        b.rejection = if seq != expected || (seq == u32::MAX && !data.is_empty()) {
            Some(Rejection::Sequence)
        } else if data.len() > MAX_PACKET {
            Some(Rejection::PacketSize)
        } else if data.len() > b.capacity - b.bytes.len() {
            let unread = b
                .cursor
                .map(|offset| offset.map_or(0, |n| b.bytes.len() - n));
            Some(Rejection::Overflow(unread))
        } else {
            None
        };
        let valid = b.rejection.is_none();
        // Only a reader caught up to the old end can be sleeping.
        let wake = b.cursor.contains(&Some(b.bytes.len()));
        if valid && !data.is_empty() {
            b.bytes.extend(data);
            b.high_water = b.high_water.max(b.bytes.len());
            b.next = Some(seq + 1);
        } else {
            b.release();
        }
        drop(b);
        if wake {
            self.ready.notify_all();
        }
        valid
    }

    pub(super) fn close(&self) {
        if let Ok(mut b) = self.buffer.lock() {
            b.next = None;
            b.release();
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
    fn high_water_counts_retained_bytes_and_survives_clean_eof() {
        let (source, mut video) = Ingress::open(5);
        assert_eq!(source.stats().high_water_bytes, 0);
        assert!(source.append(1, b"abc"));
        video.read_exact(&mut [0; 2]).unwrap();
        assert!(source.append(2, b"defg"));
        assert!(source.append(3, b""));
        let mut rest = Vec::new();
        video.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"cdefg");
        let stats = source.stats();
        assert_eq!(stats.capacity_bytes, 5);
        assert_eq!(stats.high_water_bytes, 5);
        assert!(!stats.rejected);
        assert_eq!(stats.overflow_unread, None);
    }

    #[test]
    fn closed_ring_is_freed_when_both_readers_finish_even_if_handles_live_on() {
        for clean in [false, true] {
            let (source, mut video) = Ingress::open(4);
            let mut audio = video.audio_reader();
            assert!(source.append(1, b"data"));
            video.read_exact(&mut [0; 4]).unwrap();
            assert_eq!(source.append(2, if clean { b"" } else { b"!" }), clean);
            let stats = source.stats();
            let mut buf = [0; 4];
            audio.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"data");
            assert_eq!(source.buffer.lock().unwrap().bytes.capacity(), 0);
            assert_eq!(audio.read(&mut buf).unwrap(), 0);
            assert_eq!(video.read(&mut buf).unwrap(), 0);
            assert_eq!(source.stats(), stats);
        }
    }

    #[test]
    fn closing_an_already_drained_ring_releases_it_immediately() {
        for explicit in [false, true] {
            let (source, mut input) = Ingress::open(4);
            assert!(source.append(1, b"data"));
            input.read_exact(&mut [0; 4]).unwrap();
            assert!(source.buffer.lock().unwrap().bytes.capacity() >= 4);
            if explicit {
                source.close();
            } else {
                assert!(source.append(2, b""));
            }
            assert_eq!(source.buffer.lock().unwrap().bytes.capacity(), 0);
            assert_eq!(input.read(&mut [0]).unwrap(), 0);
        }
    }

    #[test]
    fn only_the_last_reader_frees_the_ring_and_preserves_its_stats() {
        for eof in [false, true] {
            let (source, mut video) = Ingress::open(32);
            let mut audio = video.audio_reader();
            assert!(source.append(1, b"abcd"));
            video.read_exact(&mut [0; 4]).unwrap();
            drop(video);
            assert!(source.append(2, b"ef"));
            let mut prefix = [0; 5];
            audio.read_exact(&mut prefix).unwrap();
            assert_eq!(&prefix, b"abcde");
            if eof {
                assert!(source.append(3, b""));
                audio.read_exact(&mut [0]).unwrap();
            }
            let stats = source.stats();
            assert_eq!(stats.high_water_bytes, 6);
            drop(audio);
            assert_eq!(source.buffer.lock().unwrap().bytes.capacity(), 0);
            assert!(!source.append(3, b"late"));
            assert_eq!(source.stats(), stats);
        }
    }

    #[test]
    fn malformed_packets_are_not_overflows_even_on_a_full_ring() {
        for (seq, size) in [(3, 1), (2, MAX_PACKET + 1)] {
            let (source, mut video) = Ingress::open(1);
            assert!(source.append(1, b"x"));
            assert!(!source.append(seq, &vec![0; size]));
            assert!(!source.append(2, b"y"));
            let mut rest = Vec::new();
            video.read_to_end(&mut rest).unwrap();
            assert_eq!(rest, b"x");
            assert!(source.stats().rejected);
            assert_eq!(source.stats().overflow_unread, None);
        }
    }

    #[test]
    fn overflow_snapshots_both_readers_and_rejects_the_entire_packet() {
        let (source, mut video) = Ingress::open(9);
        let mut audio = video.audio_reader();
        assert!(source.append(1, b"abcdef"));
        video.read_exact(&mut [0; 4]).unwrap();
        audio.read_exact(&mut [0]).unwrap();
        assert!(source.append(2, b"ghi"));
        assert!(!source.append(3, b"jk"));
        assert_eq!(source.stats().overflow_unread, Some([5, 8]));
        let mut rest = Vec::new();
        video.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"efghi");
        drop(video);
        rest.clear();
        audio.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"bcdefghi");
        drop(audio);
        let stats = source.stats();
        assert!(stats.rejected);
        assert_eq!(stats.high_water_bytes, 8);
        assert_eq!(stats.overflow_unread, Some([5, 8]));
    }

    #[test]
    fn reader_lag_wraparound_and_release_never_desynchronize_the_tracks() {
        let (source, mut video) = Ingress::open(64 * MAX_PACKET);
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
