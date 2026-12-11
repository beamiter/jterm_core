# Crop query parity and retained archive experiments

Hosted reports raw RGB/RGBA crop fields in an inline `e=T` feature query
when paired source dimensions fit the existing limits and the offsets give
a nonempty source rectangle. Replies echo the implemented nonzero values,
including extents that the renderer clips to the image. The actual native
Kitty and GTK matrix improves from 18 to 22 exact envelopes out of 29.
The six-stage PTY witness verifies a query during upload, the finished
upload, cropped colors and their slices after scrolling.
[Crop query source and pixel receipts](../kitty-crop-query-20261212/README.md)

The remaining seven query cases lack proven source geometry or request an
empty source. Native Kitty accepts an empty actual placement and displays
zero image pixels. Hosted returns its explicit unsupported response for
that actual placement. The query's scope follows the implemented renderer.

## Cold path layout

Adding the crop calculation directly to the feature-query formatter changed
the native release placement of several hot text and archive functions. On
CPU 26, the resulting release lost 6.50% and 6.89% on two paired retained
word-diff runs. Broader retained workloads declined in the accompanying
E-core panel. A P-core word-diff repeat measured −1.27%, so the effect
varied by CPU.

The production version places only crop-field evaluation in a separate cold
helper. The same CPU 26 word-diff test loses 2.49%. The isolated E-core
styled history and changing unstyled UTF-8 controls improve 2.31% and 0.22%
versus the baseline. The query and upload tests pass with the helper. The
raw GTK and Kitty matrix records the equivalent formatter before outlining.

## Archive performance screens

The reference build and workload are the exact preceding palette certificate
freeze and the original ripgrep PTY capture. Sample addresses from that build
attribute 156 self samples to certificate extension, including 45 at the
return-value store. They attribute 74 self samples to constructing packed
named records. Address samples and the corresponding disassembly accompany
the paired receipts. Instruction samples identify experiment targets and can
include attribution skid.

| Isolated variant | Retained ripgrep | Relevant additional result |
| --- | ---: | --- |
| Omit repeat validation on the admitted palette write | +0.35% ordinary repeat | Native retained styled spans −3.34% |
| Physical ring for already written ASCII bytes | −3.52% ordinary | Ordinary no-history ripgrep −4.18% |
| SSE2 space and transition scans | +0.18% ordinary | Ordinary retained primary Git −0.33% |
| Packed scalar certificate return | −2.38% ordinary | Ordinary retained primary Git +0.09% |
| Return only the target span index | −1.67% ordinary | Ordinary no-history primary Git −2.87% |
| Span index with admitted palette input | +0.92% ordinary | Native retained ripgrep −0.14% |
| Direct allocation for completed named records | −1.28% ordinary | Ordinary retained primary Git +0.45% |
| Paint a proven suffix directly | +3.42% native | E-core retained styled spans −6.32% |
| Direct paint with admitted palette input | +2.62% native repeat | Native no-history ripgrep −5.63% repeat |
| Limit direct paint to the palette entry point | +0.18% native | Native retained primary Git +0.07% |

The production freeze contains the crop query change. Performance experiment
receipts preserve complete row and style equality, including the suffix
painting regression that checks direct and generic writes at the margin.
The experiments distinguish archive and proof behavior from instruction
layout effects, which can affect no-history redraw even when a certificate
path cannot execute.

An independent feed experiment on this exact baseline coalesced adjacent
SGR commands and kept the final SGR on the existing replay path. Its P-core
ripgrep gain came with losses on ASCII redraw, CJK and mixed emoji. Separate
oldest-slot and motion-boundary experiments found retained ripgrep changes
near zero. These source patches and measurements have their own receipts.
[Adjacent SGR experiment](../adjacent-sgr-chain-0318-20261212/README.md)
[Queue and motion boundary experiments](../scroll-queue-boundary-negative-20261212/README.md)

## Final-state verification

The ordinary release rates are median MiB per feed CPU second. The
primary comparison ran on CPU 4, ripgrep on CPU 12, and word-diff on
CPU 14. All use the same captured application bytes as the preceding
freeze. libvte timing includes GTK widget scheduling.

| Capture and history | Previous Jterm | Current Jterm | libvte 0.84.1 | Signed Ghostty tip |
| --- | ---: | ---: | ---: | ---: |
| Ripgrep, no history | 455.02 | 429.34 | 249.88 | 332.06 |
| Ripgrep, retained control | 189.32 | 186.42 | 122.09 | 382.04 |
| Primary Git, no history | 385.48 | 384.93 | 183.19 | 284.79 |
| Primary Git, 360 saved rows | 221.40 | 220.03 | 110.37 | 361.20 |
| Word-diff, no history | 412.82 | 417.71 | 143.06 | 408.27 |
| Word-diff, retained control | 285.84 | 284.38 | 110.19 | 456.65 |

Ghostty ends at 386 saved rows for ripgrep and 291 for word-diff. Jterm
and libvte end at 360. The retained comparisons validate the shared
suffix and live projections. Prior calibration on these exact captures
found close input-byte-weighted mean depths. The two Jterm builds also
match in the full history projection. The ripgrep charge remains 54,137
bytes at 360 rows and the 8 MiB pressure replay retains the same 56,297 rows.
[Ghostty artifact identities](../ghostty-tip-20261212/README.md)

The native paired real captures change by +0.37% retained ripgrep,
+1.24% retained primary Git, +0.84% retained second Git and −2.27% retained
word-diff on CPU 26. A focused ordinary CPU 12 repeat confirms −5.08%
no-history ripgrep and −1.59% retained ripgrep. Native no-history ripgrep
measures +0.71%. The E-core checksum panel matches all 29 workloads. The
largest loss there is −5.15% sustained changing styled UTF-8, and sustained
styled history gains 3.12%.

The final source passes 1,500 engine tests, seven doctests, strict Clippy,
Rust 1.86 all-target checking, 214 runtime library tests and 29 Linux PTY
tests. The GTK embedding test and all nine captured Vim checkpoints pass.

## Reproduction

The engine archive is the exact tested production source. The bundled
adapters record feed CPU and check complete text, styles, columns and cursor.
Build the engine in release and link the adapter with its resulting rlib.
Use `-C target-cpu=native` for both when recreating the native trials. The
original capture receipt includes the payload, 120×40 PTY setup and retained
depth calibration.
[Original ripgrep capture and depth calibration](../retained-utf8-ripgrep-20261212/README.md)
