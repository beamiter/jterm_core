# Default-suffix proof for UTF-8 replay (isolated candidate)

The exact packed-narrow-selectors final source has terminal.rs SHA256 `862969e91454a0b20d4ccbd455fbb22af3fa63c42ec3876bec401380e09491d3`, identical to the current worktree at experiment start. The true sustained repeated styled UTF-8 stream changes its four-digit row prefix but repeats its styled Unicode tail. Replay already succeeds after warmup; eliminating checkpoints/decoding would not address the observed steady-state cost.

An exact feed-window gperftools profile of 4096 payload rotations on E20 attributed 10.5% self samples to can_replay_utf8_span, scanning the default cells about to be overwritten. line_feed accounted for 62.1% cumulative, including 37.7% archive and 32.0% wide reuse. The candidate keeps every geometry gate, then accepts a span beginning at or beyond the existing conservative archive_content_ends upper bound without scanning cells. Absent/stale-high bounds fall back to the original exact scan. This changes neither replay output nor archive bytes/accounting. It adds no new metadata.

| Build/CPU | Repeated styled UTF8 | Repeated plain UTF8 | Changing UTF8 | Changing styled UTF8 | Mixed emoji | ASCII redraw |
|---|---:|---:|---:|---:|---:|---:|
| Native E20 | +13.23% | +14.33% | −0.93% | +0.43% | +0.65% | −0.03% |
| Native P6 | +8.33% | +33.84% | +1.53% | −0.18% | +0.20% | −6.19% |

These twelve alternating pairs process at least 16 MiB per workload using process CPU time; all full styled projections match. A longer 96 MiB twelve-pair native P6 repeat confirms repeated styled+8.91%, changing styled+0.09%, ASCII−6.03%. A native E20 long repeat and ordinary P6 result are recorded in their raw files. The persistent P6 native ASCII regression requires combined release controls before adoption; this report does not dismiss it as noise. Existing ASCII writer/print_ascii/scroll_ascii_lines symbols retain addresses and sizes, so the result cannot be ascribed simply to those individual function sizes.

Primary real Git E30 twelve 8 MiB pairs: h0 +0.10%, h360 +0.64%; cargo-tree E20: h0 +0.27%, h360 +0.83%; exact full styled projections. These are neutral controls, not claims of a major real-app improvement.

Correctness: 695 existing engine unit tests pass. One new all-span differential witness compares this guard against a bounds-disabled clone after ordinary/tracked spaces, wide emoji/Han writes, checkpoint restoration, partial up/down shifts, raw cell mutation and resize; it passes. Valid internal callers construct col..col+captured-cell-length or col..cols with col<cols, so inverted ranges cannot occur. The proof applies only to cells; existing geometry checks still reject wrap/copy padding/resize/underline/annotations.

The method-only previous module-layout experiment is separate (utf8-dispatch-layout-20261212) and not used here. No shared production source was edited by this experiment. `extent.patch` contains the complete narrow implementation and focused test, frozen before parent integration. Provenance includes exact source/archive/executable hashes. Native/ordinary builds use the same adapter and matching optimized rustc flags; no binaries are checked in. Runners contain local scratch paths and must be adjusted for another machine. Source base is the sibling packed-narrow-selectors final-engine archive.
