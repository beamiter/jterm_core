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

When the edit search runs out of budget, a Hunt–Szymanski LCS search can
still align logs with many distinct lines. It first counts equal line pairs
using an index of the later lines. Each occurrence counts separately, so
128 copies of one line on each side use the full 16,384-pair budget. Up to
that limit, the search processes each earlier line's matches in descending
order, keeping the earliest possible ending position for each subsequence
length. It releases the index before allocating the path table, which uses
at most 96 KiB (three `u16` values per pair). No matching pairs means an
exact replacement of the whole middle.

For example, if every third line starting at line one changes in a 4096-line
log with unique step numbers, the report keeps 2730 unchanged lines and
shows 1366 removals and 1366 additions. If the pair count exceeds the budget,
the comparison keeps the common prefix and suffix and shows the entire middle
as removed and added with a coarse-alignment notice.

The edit script uses one byte per operation, at most 8 KiB. It references the
original line arrays in order. Counts cover both bounded inputs even when
rendering stops early. Printable ASCII runs can be copied directly up to a
backslash, control or non-ASCII character. Backslashes and unsafe characters
are escaped, and the report never splits a UTF-8 scalar.

Expanded display text is capped at 512 KiB, including its clipping notice.
The writer limits buffer growth to the same budget. Hosts may use an existing
bounded worker when appropriate.

Run focused regression coverage with:

```sh
cargo test --locked --lib output_compare
```

Coverage includes inserted lines, repeated/reordered content, reconstruction of
both sources, empty output, CRLF/final-newline differences, Unicode, upstream
truncation, input limits, coarse fallback, and expansion by control characters.
Both large-input paths are checked against dense LCS lengths and both source texts
for every pair of binary line sequences through length five.
