# Retained-row charge transfer and compact palette spans

When scrollback is at its row limit, the incoming row can reuse the byte
charge of the oldest row. The replacement checks the local byte limit and
charges only the positive difference against the process budget. A lighter
row releases the surplus. The existing eviction loop handles replacements
that need further evictions. The differential test compares row contents,
accounted bytes and peak process charges against sequential admission with
varying local and shared limits and a second history owner.

Palette-line batches stage each span as checked byte offsets and lengths,
plus foreground and rendition. The line keeps the input slice and the grid
recovers each span from it when painting. The same SGR, geometry, CRLF and
cursor checks apply before a batch can write. The outgoing rows, row
identities and archive encodings follow the existing capture path.

For an untracked scroll batch, history layout retirement and the end
coordinate update happen once for the batch. The rows enter history in
input order using per-row admission. Transcript tracking retains its
individual row updates.

## Mechanism checks and isolated measurements

The preceding E-core 26 ripgrep feed profile contains 2,784 samples. Row
admission accounts for 238 inclusive samples. In a separate untimed replay
of two captures, equal-size replacements occur 25 times among 1,333
replacements in ripgrep and 424 times among 11,419 in jq.
[Incoming and outgoing charge counts](charge-trace.json)

The charge transfer alone improves retained jq by 3.04% on P-core 14 and
4.07% on E-core 24. Retained ripgrep improves 3.40% on P-core 12 and 1.73%
on E-core 26. The compact span descriptors alone improve retained jq by
1.73% and 2.18% on P-core 14 and E-core 24, and retained ripgrep by 1.77%
on E-core 26. Every measured styled projection matches.

The streaming-credit experiment keeps reclaimed charge for later rows in
the same batch. It improves retained jq by 2.35% and 4.38% on P-core 14
and E-core 24 and retained ripgrep by 1.69% on E-core 26. The release uses
the per-row charge transfer, which releases each row's surplus as it is
replaced. [Recorded experiment results](stream-ripgrep-26.json)

## Final release

At 360 saved rows, paired ordinary-release throughput improves 4.21% for
jq on P-core 14 and 6.57% on E-core 27. The original ripgrep capture
improves 3.30% on P-core 14 and 4.59% on E-core 26. Each comparison checks
the complete live and retained styled projection. Primary Git, word-diff
and cargo tree change by −0.36%, −1.33% and +2.93% in the retained P-core
14 controls.

The peer panel uses twelve rotated trials. Values are median MiB per feed
CPU second. VTE uses a realized GTK widget and Ghostty uses its pinned
signed VT tip.

| Capture and retained setting | Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: |
| Original ripgrep, P-core 8 | 324.94 | 122.31 | 378.94 |
| Original ripgrep, E-core 26 | 211.02 | 79.95 | 215.90 |
| Ripgrep context output, E-core 18 | 257.89 | 72.95 | 170.84 |
| Colored jq, E-core 24 | 109.90 | 60.94 | 137.07 |

The peers match the full 360 shared saved rows and the live grid on text,
columns and cursor. Jterm and Ghostty also match the shared styled
projection. On the original ripgrep capture, mean sampled depths are
359.278 for Jterm and 358.734 for Ghostty, and Ghostty finishes with 371
saved rows. On context output the means are 359.486 and 358.575, and
Ghostty finishes with 414. The two formats exercise different output shapes
from the same application.
[Capture bytes and independent P/E scopes](../ripgrep-palette-parity-20261212/README.md)

At 8 MiB, the full typed history digests and charges match the preceding
release for 68,416 saved jq rows and 56,297 saved ripgrep rows. The 360-row
digests, per-chunk retention depth and five-width viewport digests also
match. The final 8,192-repeat ripgrep profile on E-core 26 has 2,616
samples and 208 inclusive admission samples. The preceding profile has
2,784 and 238, respectively, with the same projected state.
[Feed-window profiles and binary identities](profile/binding.json)

The 31-workload E-core 28 native panel matches every projected state.
Changing styled UTF-8 improves 10.49% relative to the preceding release,
and changing unstyled UTF-8 changes by −0.68%. The E-core 22 repeat
measures +9.99% and −0.82%, respectively.

## Historical Kitty placement edits

Moving or deleting an archived named placement, or retransmitting its
image, clears the obsolete annotations from retained history. The existing
retained-row accounting releases their charge. GTK refreshes the cached
history page when the layout stamp advances. The original native and GTK
fixtures exercise moving, deleting while already viewing history, and
retransmitting. The exact final build repeats the delete-in-history case.
[History lifecycle and final GTK receipt](../kitty-named-history-20261212/README.md)

The final source passes 1,540 engine tests, seven doctests, 214 runtime
tests, 29 Linux PTY tests, the GTK embedding test under Xvfb, strict Clippy
and Rust 1.86 all-target checking.

## Reproduction

Extract `final-engine.tar.gz`, build locked release and link `adapter.rs`
against the engine rlib. The earlier engine is the exact
[palette scroll batch release](../palette-scroll-batches-20261212/README.md).
The paired and peer scripts verify complete projected state. The two
history readers compare retained charge, whole raw tails and resized
viewports. Exact inputs and calibrated repeat counts are recorded in the
linked ripgrep comparison and the raw receipts.

The isolated batched layout/end update improves retained jq by 1.56% on
P-core 14 and 2.20% on E-core 24, and retained ripgrep by 1.27% on E-core
26 relative to the charge-and-span build. All measured projections agree.
