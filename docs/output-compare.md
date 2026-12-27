# Compare two command outputs

`output_compare` compares two **available retained snapshots**, earlier first.
It returns an owned report, so a native review window can keep the result stable
while its terminal continues working. It does not run commands or read live
terminal rows, and it adds no dependency or persistence format.

## Native integration contract

1. Resolve exactly two completed commands by the originating pane/session and
   stable record identities. Order them chronologically. Do not substitute a
   different command when one has been evicted or the focused pane has changed.
2. Capture each available output and its truncation flag. Missing output is an
   unavailable comparison, not an empty successful capture. Display the two
   commands, working directories, exit outcomes, and their identities beside
   the result so users can assess what was compared.
3. Call `compare(OutputSnapshot { text, truncated }, ...)` with plain output.
   Existing ANSI projections should be applied by their owning frontend.
   The core makes remaining control and visual-spoofing characters visible.
4. Show `summary()` and `text` in a read-only, scrollable native surface. `+`
   denotes later output, `-` denotes earlier output, and a leading space denotes
   unchanged text. CR and missing final newlines remain distinguishable.
5. Keep the report's limit notices. `is_complete()` is false if capture, input,
   alignment, or rendering limits apply. Identical partial text never proves
   that the complete executions produced identical output.

Comparison and selected export are separate read-only actions. Export must use
the exact reviewed selection, not whichever records happen to be focused when
the user finishes interacting with a dialog. An unavailable selected record must
reject that selection; an existing record with unavailable output can be exported
with its output-unavailable metadata intact. Preserve each host's existing
private-file, redaction, and bounded-snapshot behavior.

## Work and memory budgets

Each input is examined up to 256 KiB and 4096 physical lines. UTF-8 prefixes never
split a scalar. Exact common prefixes and suffixes are retained without building
an alignment matrix. Up to 1,048,576 logical cells, a bit-parallel
longest-common-subsequence search updates 64 old-line positions at a time.
Matching lines take priority and ties prefer deletion. The packed columns
use at most 160 KiB including word padding. For middle regions of at least
64 earlier and 32 later lines, an additional index maps each distinct later
line to its first column. Repeated lines share the same match mask.

For larger middles, a bounded Myers search tries up to 128 insertions and
deletions combined, with at most 1,048,576 line comparisons. It stores one
`u16` per pair of edit counts in a 129 × 129 table. A replacement counts as
one deletion and one insertion. For example, changing just the first and last
lines of a 4096-line capture keeps all 4094 intervening lines as context.

When the edit search runs out of budget, the next pass indexes the later
lines and counts equal line pairs. It first tries to match every earlier
line that occurs anywhere in the later output, in order. Success proves
that the path is optimal, since the unmatched lines have no counterpart.
This takes linear work even for thousands of identical messages.

If that pass fails, a Hunt–Szymanski LCS search handles up to 16,384
matching pairs. Each occurrence counts separately, so 128 copies of one
line on each side use the full pair budget. The search processes each
earlier line's matches in descending
order, keeping the earliest possible ending position for each subsequence
length. It releases the index before allocating the path table, which uses
at most 96 KiB (three `u16` values per pair). No matching pairs means an
exact replacement of the whole middle.

For example, if every third line starting at line one changes in a 4096-line
log with unique step numbers, the report keeps 2730 unchanged lines and
shows 1366 removals and 1366 additions.

### Repeated and reordered lines

Above the pair budget, the comparison saves one bit-parallel LCS column
every 64 columns. It then rebuilds one strip at a time in display order.
Both passes use the same recurrence and deletion-first tie rule as the
small matrix. Each distinct line stores only its nonzero mask words.
The total number of mask entries cannot exceed the earlier line count.
Within each strip, identical later lines share the mask expanded in the
leftmost occurrence's column. Processing from right to left preserves that
mask until its last use. A later line absent from the earlier output can
reuse the adjacent suffix lengths unchanged.

During replay, earlier lines already consumed by the edit script occupy
the high bits of the column. Once an entire high word has been consumed,
replay omits it. Both shift and subtraction carry toward the high words,
so dropping them preserves every remaining alignment decision.

At 4096 lines per side, 65 working columns and 64 checkpoints take 64.5 KiB.
The two passes apply at most 1,048,576 nonzero mask words and LCS recurrence
updates combined, excluding buffer clearing and checkpoint copies.
This covers every admitted pair of snapshots. A guard keeps the coarse
comparison notice available if a future change raises the input limits
without increasing the work allowance.

For example, swapping two runs of 2048 identical lines retains one run as
context. The report shows 2048 removals and 2048 additions. The previous
coarse alignment counted all 4096 lines on each side as changed.

### Rendering

The edit script uses one byte per operation, at most 8 KiB. It references the
original line arrays in order. Counts cover both bounded inputs even when
rendering stops early. The writer checks printable ASCII in 16-byte blocks
up to a backslash, control or non-ASCII character. Backslashes and unsafe characters
are escaped, and the report never splits a UTF-8 scalar.

An expanded report can use all 512 KiB. Only if another byte would exceed
that limit does the writer trim the prefix to a UTF-8 boundary to make
room for the clipping notice. The buffer stays within the same budget.
Hosts may use an existing bounded worker when appropriate.

Run focused regression coverage with:

```sh
cargo test --locked --lib output_compare
```

Coverage includes inserted lines, repeated/reordered content, reconstruction of
both sources, empty output, CRLF/final-newline differences, Unicode, upstream
truncation, input limits, the work guard, and expansion by control characters.
All three large-input paths are checked against dense LCS lengths and both
source texts for every pair of binary line sequences through length five.
Additional tests compare the exact edit order across 64-bit word and strip
boundaries and exercise a full 4096-line reversal of two repeated runs.
