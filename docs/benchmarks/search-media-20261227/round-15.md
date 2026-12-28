# Workflow ranking, chat writes, terminal scrolling and GIF rows

This round compares the changes with `673f27e`, which includes the
[previous round](round-14.md) and subsequent upstream changes.
The comparisons used Rust 1.101.0 on shared Linux x86-64 hardware,
alternating the two builds on the same logical CPU. Times below
measure thread CPU time except for the recorded terminal replay.
The tables give medians and the number of faster pairs for the new
build. Compare numbers within each row. The repository commands
exercise the same operations as the separate timing and differential
harnesses.

## Workflow ranking

The [picker](../../../src/workflows/picker.rs) keeps a heap of at most
the requested number of visible rows. The worst visible row is at the
root. Later matches with the same score cannot displace an earlier row.
Every match still sets a candidate bit, so extending the query can bring
a hidden row to the top.

For a full heap the [scorer](../../../src/picker_query.rs) can sometimes
prove that even a perfect word match would only tie the last visible
row. It then checks the full subsequence without computing the exact
score. A match starting at the first character can earn a larger bonus.
This shortcut applies only to patterns of up to 16 characters and only
when the original byte length guarantees matrix scoring. Longer text
can select a linear scorer with a different ceiling. Quick Open and the
command palette still request exact scores.

| Search over 1,024 entries | Earlier | Updated | Faster pairs |
| --- | ---: | ---: | ---: |
| Metadata, `ops` | 247 µs | 70 µs | 21/21 |
| Metadata, `build` | 44 µs | 38 µs | 19/21 |
| Metadata, `zz` miss | 34 µs | 35 µs | 5/21 |
| 1 KiB padding, `da` | 286 µs | 91 µs | 21/21 |
| 1 KiB padding, `ops` | 327 µs | 117 µs | 19/21 |
| 1 KiB padding, `data` | 375 µs | 110 µs | 21/21 |
| 1 KiB padding, `aa` | 6,200 µs | 6,317 µs | 9/21 |
| 1 KiB padding, `tt` | 4,117 µs | 4,350 µs | 6/21 |
| 8 KiB padding, `zone` | 899 µs | 956 µs | 9/21 |

The harness used the [example's library](../../../examples/workflow_picker.rs),
a limit of 15 rows and one warm-up pair. It moved both cached queries
away from the timed search before each lookup. The padding repeats
`data`. Highly ranked matches for `ops` are common across the library.
Repeated letters such as `tt` still need detailed scoring because the
visible scores leave room for improvement. Across two additional runs
of 21 pairs each, `da`, `ops` and `data` with 1 KiB of padding took
67.5–76.5% less time. The example reports wall time in nanoseconds.

In seven separate counts after two warm-ups, `da` with 1 KiB padding
went from 17 Rust allocation requests totaling 36,095 bytes to 11
totaling 3,839 bytes. The same change held for `aa` even though the
median search time rose slightly. A metadata miss still took six
requests for 154 bytes. These counts include query replacement and
temporary storage and exclude drawing the rows.

Two independent checks made 3,145,728 and 1,360,000 comparisons against
fresh Skim 0.3.7 matchers at different cutoffs. They checked every hit
and miss and exact scores above the cutoff. An additional 21,600 edits
and navigation operations on 73 entries checked 1,246,402 candidate
bits, visible order and selection against the baseline. The nine
result limits included zero, one and `usize::MAX`. There were 8,253
states with hidden matches. A separate 16,384 workflow edits agreed
with full rescoring, and the example produced identical counts and
order hashes for all 25 rows. For Quick Open, two full sorts agreed
on 102,400 rankings. Across 5,465 repository paths, `aa` held at
806 µs, `md` took 576 → 559 µs and `ww` took 278 → 304 µs over 41 pairs.

```sh
cargo test --locked --lib picker_query::tests
cargo test --locked --lib workflows::picker::tests
cargo run --locked --release --example workflow_picker
```

## Chat writes

A save needs the original message pairs to compare the incoming
snapshot with stored history. Starting a submission needs the stored
revision, draft revision, archive flag and epoch. The [store](../../../src/agent_workspace/store.rs)
now lets each operation read the validated window without building a
display snapshot or asking whether an older page exists. Both operations
still check the stored template before writing. A save reads and encodes
the resulting window before committing. A failed reply rolls back the
write.

| In-memory SQLite operation | Earlier | Updated | Faster pairs |
| --- | ---: | ---: | ---: |
| Save 100 × 32 B | 377 µs | 304 µs | 192/303 |
| Save 100 × 8 KiB | 4,224 µs | 3,376 µs | 76/93 |
| Save 12 × 256 KiB | 13,743 µs | 12,470 µs | 74/93 |
| Load 100 × 8 KiB | 1,423 µs | 1,452 µs | 48/93 |
| Edit draft with 100 × 8 KiB | 2,150 µs | 2,233 µs | 32/93 |
| Reload with template, 100 × 8 KiB | 1,958 µs | 1,959 µs | 36/93 |

Counts refer to stored messages. In the 12 × 256 KiB case the 1 MiB
read window holds four messages. The table summarizes consecutive
operations and shows medians of three run medians, each with one warm-up pair and 101 pairs for short messages
or 31 pairs for larger ones. The extracted store operations used SQLite
3.54.1 with the application's indexes and triggers, a fixed clock,
simplified workspace facts and no active job.

A second harness kept the messages fixed and reset the template,
revisions and submission fields before each operation, outside the
timer. With 100 messages of 8 KiB, saving took
5,100 → 3,244 µs and starting a submission took 2,466 → 1,542 µs.
The latter improved in 90 of 93 pairs. This harness used a fixed nonce
and simulated process ownership. In six allocation counts the same save
requested 7,582,762 → 4,634,137 bytes from Rust's allocator. Submission
requested 3,790,116 → 1,663,891 bytes. SQLite allocations are separate.

Comparisons covered 2,160 saves, 1,152 restores, 3,888 submissions,
32,238 JSON inputs, 30,064 histories and 352 snapshot combinations.
Submission checks included 64 successes and 3,824 rejections. The tests
compared replies, errors and persisted state, including rollback and
unreadable templates.

```sh
cargo test --locked --lib agent_workspace::store::tests
cargo test --locked --release --lib chat_window_benchmark -- --ignored --nocapture
```

## Terminal scrolling

After a one-row edit the [receiver](../../../crates/jterm_engine/src/frame.rs)
can own private tables of underline colors and grapheme annotations.
For a full redraw it checks whether the new entries match the previous
ones shifted up by one row. If all surviving entries share the same
allocations, the receiver rotates the private table and replaces only
the last entry. A mismatched decoration in a surviving row prevents
this shortcut for that table. A retained frame still prevents mutation.

A complete ordered list of patches also serves as its own row index.
The receiver checks every row number and width first. An irregular list
uses the general validation path, preserving duplicate and bounds errors.
On a 257-row immutable update this removed one of two allocations.

### Recorded output

The [six recordings](../recorded-frame-replay-20261227/README.md#inputs-and-reproducibility)
contain 15,380 packets when split at 64 bytes. For the first two rows
below the time is the median cost of receiving a full redraw immediately
after a one-row edit. The next two rows show the 95th percentile for a
one-row edit immediately following such a redraw.

| Packet sequence and viewport | Occurrences | Earlier | Updated | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| Redraw after one row, 40 × 120 | 3,754 | 1,672 ns | 1,164 ns | 15/15 |
| Redraw after one row, 128 × 256 | 3,604 | 5,057 ns | 3,348.5 ns | 15/15 |
| Following single row, 40 × 120 | 2,247 | 662 ns | 645 ns | 9/15 |
| Following single row, 128 × 256 | 2,159 | 1,709 ns | 1,686 ns | 11/15 |

Across all packets, receipt took 18.81 → 17.10 ms at 40 rows and
58.72 → 45.02 ms at 128 rows. Including input and frame capture,
totals were 152.30 → 151.72 ms and 275.43 → 261.39 ms. Only seven and
eight pairs improved on that measure. At 4,096 bytes per packet and 40
rows, construction and receipt took 0.615 → 0.670 ms. The larger packets
produced no single-row deltas.

The [run totals](round-15-replay.csv) use the example's wall clock
with one warm-up pair numbered zero and 15 timed process pairs per
configuration. Calculate each percentile within one process, then take
the median over processes. Sequences can overlap within a recording.
Packet sizes are fixed for comparison. They differ from the original
PTY reads and do not measure physical display time. Both builds also
matched all three published verification hashes for 1,447 packets each.

### Controlled updates

In 19 pairs of 128-row alternating updates, the median time per
full redraw and single edit went from 8.51 to 8.36 µs without a retained
snapshot. All 128 pairs of edits still needed zero allocations after
warm-up. With a retained snapshot, time went from 9.81 to 9.20 µs and
the receiver still requested 397,312 bytes in 256 allocations. At 40
rows the direction changed across runs. Without a retained snapshot,
time fell 9.3% in 19 pairs and rose 12.6% in another 23. A single plain
row at 128 rows rose from 105 to 113 ns in the first comparison.

Additional checks compared 9,984 single-edit and scroll steps with
both direct capture and immutable application. They included hyperlinks,
reordered patches, middle-row edits, retained frames and rejected
duplicate rows. Other comparisons covered 73,728 raw deltas and 4,608
alternating edits.

Extract the recordings as described above, then run from the repository
root with the same input order in both builds.

```sh
export LC_ALL=C
manifest=crates/jterm_engine/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test frame_budget
cargo run --locked --release --manifest-path "$manifest" --example actual_frame_replay -- --receiver time 64 40 120 captures/*.bin > packets.csv
JTERM_COUNT_ALLOCS=1 cargo run --locked --release --manifest-path "$manifest" --example delta_apply_baseline -- --alternating
```

## GIF row tracking

The [decoder](../../../crates/jterm_media/src/gif_animation.rs) now
tracks individual rows that could still contain pixels after disposal.
When at most half are occupied it copies contiguous runs of those rows
to a zero-initialized canvas. A full-width background clear can remove
a single row from the set. Partial clears preserve adjacent pixels.
The flags add one byte per canvas row to the existing scratch allocation,
up to 4 KiB. The previous implementation held 64 flags on the stack.
Retained pixel accounting is unchanged.

| 16 frames at 1024 × 512 | Earlier | Updated | Faster pairs | Peak RSS in KiB |
| --- | ---: | ---: | ---: | ---: |
| Scattered lines | 3.17 ms | 1.45 ms | 13/13 | 6,036 → 2,644 |
| Small image and half-height clear | 9.85 ms | 2.70 ms | 13/13 | 18,240 → 5,640 |
| Scattered kept patches | 11.20 ms | 8.54 ms | 13/13 | 21,368 → 18,432 |
| Full image and half-height clear | 12.85 ms | 13.41 ms | 7/13 | 21,084 → 21,080 |
| Full image and single-row clear | 20.26 ms | 19.53 ms | 8/13 | 34,508 → 34,520 |
| Moving patch over kept image | 1.58 ms | 1.92 ms | 3/13 | 4,672 → 4,652 |
| Moving patch on a blank canvas | 1.36 ms | 1.57 ms | 4/13 | 3,232 → 3,208 |

The [example](../../../crates/jterm_media/examples/gif_disposal.rs) adds
`lines`, which keeps 16 scattered patches of 32 × 1 pixels, and
`sparse-half`, which starts with a 42 × 24 patch. The latter clears the
middle 256 rows before displaying 14 temporary overlays. Only 24 rows
of the base image can survive. All 16 canvases still count toward the
32 MiB pixel budget.

For each case, 13 process pairs ran one warm-up decode and hashed all
pixels and delays. Each process then averaged two timed in-memory
decodes including drops. Peak RSS is the median from seven separate
processes per build. Memory use depends on how the allocator and OS
back zero pages. The example reports hashes and memory use.

In 21 further process pairs, `lines` and `sparse-half` improved by
49.7% and 71.1%. Both improved in every pair. The moving patch over
a kept image took 13.4% longer, while the blank and single-row controls
changed by less than 1%. In another 31 pairs within one process the
moving patch over a kept image took 6.6% less time. Results for these
small moving patches varied by measurement method.

Both revisions agreed on 12,288 GIFs, 98,304 frame delays and
782,069,568 bytes of RGBA. Removing the trailer, truncating at the
midpoint or reducing the pixel budget by one byte rejected each input.
An independent pixel model also checked 525,824 composition steps
across heights from 1 through 4,096. To compare the new fixtures,
copy the current `gif_disposal.rs` example into the baseline checkout
and use the same encoded input in each build.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --test gif
tmp=$(mktemp -d)
for mode in lines sparse-half keep sprite; do
  cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- encode "$mode" "$tmp/$mode.gif"
  cargo run --locked --release --manifest-path "$manifest" --example gif_disposal -- measure "$tmp/$mode.gif"
done
```
