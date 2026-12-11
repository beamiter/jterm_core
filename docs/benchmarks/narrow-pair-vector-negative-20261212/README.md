# Fixed narrow pair vector decode (not adopted)

The baseline is the exact palette-scroll-batches final engine archive. Neither isolated variant changes parser/replay caches, palette-line parsing, retained accounting or shared production source.

The existing try_print_following_narrow receives already validated UTF8, then decodes and classifies one two-byte scalar at a time. The probe decodes four pairs using baseline x86-64 SSE2 and proves in parallel that every pair is a two-byte sequence and every resulting scalar lies in 0x370..0x482, an existing admitted fixed-narrow range. Only then does it publish four valid char slots. Other scalars, mixed ASCII, small buffers and non-x86 platforms keep the scalar loop. A refinement rejects a vector attempt immediately when its first lead is outside 0xCD..0xD2, avoiding wasted work at the usual ASCII/Latin run termination.

Correctness passes 705 engine unit tests, including a new exhaustive 65,536 possible byte pairs in each of four lane positions. It accepts exactly one valid Unicode scalar in the admitted range, produces the same scalar in that lane and leaves the output unchanged on rejection. Existing narrow-width, split-input, parser and grapheme oracles also pass. This proves the codec condition for the pinned tables; no performance adoption follows from correctness alone.

| Variant/CPU | Changing plain UTF8 | Changing styled UTF8 | Mixed emoji history | Repeated styled UTF8 |
| --- | ---: | ---: | ---: | ---: |
| vector-e20 | +2.50% | -1.21% | +0.86% | -6.76% |
| vector-p6 | +0.47% | +0.80% | -1.46% | +0.03% |
| vector-lead-e30 | -1.07% | -1.07% | +1.40% | -6.02% |
| vector-lead-p6 | +0.90% | -1.09% | -1.56% | -3.43% |

All panels use twelve alternating native optimized pairs at least 16 MiB per workload, process CPU time and full styled state equality. Positive means greater throughput. No variant gives a material sustained repair on the requested E-core changing-styled target. The original vector version changes primary Git E30 by −0.16% h0/−1.05% h360 and held-out actual ripgrep by −1.20% h0/−0.42% h360 (twelve 8 MiB pairs), with exact full styled state. No source is adopted; the extra unsafe vector code is not justified by these results.

Native symbol sizes remain 0x1680 for dispatch_hosted_utf8_text and 0x386 for try_replay_utf8; their addresses move. try_print_following_narrow grows 0x8e0→0xa01. Original E20 repeated-styled declines 6.76% despite replay handling most complete lines. 4096-byte feed boundaries still use ordinary decoding, so this is not a zero-decoder control and does not prove layout-only causality. These observations limit attribution and reinforce the need for broad exact-build controls.

Both gz patches include the same focused test and one isolated implementation. Provenance retains exact source/archive/executable hashes and compiler identity; binaries are omitted. Reproduce against the sibling palette-scroll-batches final archive with one patch, native release RUSTFLAGS, then compile adapter.rs using matching native optimized rustc flags. Runners contain the original scratch paths and require taskset externally. Frozen scratch remains `/tmp/jterm-narrow-pairs-hcwx4rpi`. Existing scripts should be adjusted for another checkout; do not combine the two patches.
