# Alternate real Git word-diff

Actual Git2.34.1 output captured in a normal PTY (ONLCR) from the private fixture repository retained in `../git-styled-history-20261211/application-capture.zip`. This is a separate actual application format, not ANSI stripped/recolored bytes: `git -c core.pager=cat -c color.ui=always diff --word-diff=color '--word-diff-regex=[^[:space:]]+' --color=always --histogram --no-ext-diff --no-textconv`. The same fixture's committed RGB/bold/underline Git configuration applies. `git-output.bin` is53,824 exact emitted bytes; `capture.json` pins command and digest.

CPU8,120×40,4096-byte chunks, grapheme mode on,150 repeats (8,073,600 bytes),10 rotated trials per configuration. Synchronous core feed processCPU measurement only. All state/style projection occurs after timing. Latest complete native ELF SHA256 `4cec39636c5847b6662432dd6a79a893fc8a1eaee57628a263e44b3aaedf6c6c`; source identity is shared with `../git-feed-profile-20261211/complete-tip`. Ghostty is signed1.1.0 and official signed tip1.1.1-dev+90c6085, whose VT sources are identical; see `../ghostty-tip-20261212` for acquisition/build/signature evidence.

| Regime | jterm | Signed1.1.0 | Official tip |
| --- | ---: | ---: | ---: |
| History disabled |384.22|408.96|417.46|
| Native360 / Ghostty request550 |182.65|466.01|477.47|

Median MiB per processCPU second. This alternate input exposes a no-history loss (~8.0% versus tip) as well as the larger history gap. Small stable/tip differences are not a VT algorithm improvement claim.

**Final retention is not equal in the history case:** jterm saves360 rows and both Ghostty builds save189. Complete final live40 rows and the common189 saved suffix match text, physical nonblank column heads, rendition flags/colors, decorated blanks and every physical background column, across all trials. Native's additional171 saved rows are not compared. Raw states and differences remain in `replay150.json.gz`. No-history full live-grid/style parity passes.

Exact complete-linked native count adapter independently samples the150-repeat feed trajectory: mean357.68 saved rows, range0–360, final360. Tip request550 gives sampled mean357.21, range0–550, final189. Thus this corpus happens to have close input-byte-weighted post-chunk mean depth, but different final retention and page-pruning schedules. These means are neither time-weighted residency nor memory usage. The earlier frozen native trajectory is byte-identical to the exact complete-linked control; both are retained. Count-query and CSV I/O are in separate runs and excluded from throughput measurements.

Reproduce timing using the archived `replay.py` (150 repeats):

```sh
python3 replay.py --repo REPO --native NATIVE --stable GHOSTTY_STABLE --tip GHOSTTY_TIP \
  --payload git-output.bin --cpu 8 --trials 10 --output replay150.json.gz
```

Count adapter sources are `../git-retention-trajectory-20261212/native.rs` and `ghostty.c`; link against the exact ordinary rlib and tip static library pinned in provenance, then invoke `PAYLOAD 150 360` for native or `PAYLOAD 150 550 --grapheme-mode=on` for Ghostty. No source/production semantics were changed for this probe.
