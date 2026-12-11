# Real word-diff on the combined ordinary release

The final native ELF SHA-256 is `064e40dd05f37087d08a56d5ba68932ba188a38b17928a69b1ae073980672355`.
The preceding build uses ELF `4cec3963…`. The signed libghostty-vt tip
`1.1.1-dev+90c6085` has the same VT source as signed `1.1.0`. The comparison
times synchronous feed for Jterm and Ghostty. VTE 0.84.1 runs a realized GTK3
widget under private Xvfb, with ordered GLib completion and widget scheduling
included in its feed timing.
[Frozen engine source](../archive-rgb-scan-20261212/final-engine.tar.gz)
[Preceding build profile](../git-feed-profile-20261211/complete-tip/README.md)
[Ghostty reference identity](../ghostty-tip-20261212/README.md)

Each sample replays 76 copies of the captured 53,824-byte Git word-diff PTY
stream, for 4,090,624 bytes. The grid is 120×40, feeds are 4,096 bytes and
grapheme mode is on. Ten trials per regime rotate through peers on CPU 8.
The runner collects projections after timing. Rates use `peer-final.json.gz`.
During the preliminary `peer-result.json.gz` run, a charge query overlapped
the runner startup.
[PTY capture](../git-worddiff-20261212/git-output.bin)

| Regime | Frozen baseline | Combined candidate | Ghostty tip | VTE0.84.1 |
| --- | ---: | ---: | ---: | ---: |
| No history | 387.05 | 376.32 | 422.08 | 129.69 |
| Retained control | 178.85 | 224.91 | 457.23 | 109.24 |

The table reports median MiB per process CPU second. The candidate improves
retained throughput by 25.75% versus the preceding build. Throughput falls by
2.77% with history disabled.

The visible text, column heads and cursor match all peers with history disabled.
In the retained regime Jterm and VTE save 360 rows, and Ghostty saves 291 with
request 550. The two Jterm builds match on all 360 saved and 40 live rows,
including raw text, nonblank column heads, styles, decorated blanks and all
physical backgrounds. Jterm and VTE match on the full 400 rows of text, column
heads and cursor. Ghostty matches the full projected styles on the 291 shared
saved rows and the 40 live rows. The raw results include all observed rows.

Separate exact-linked count adapters sample after each 4,096-byte feed. Jterm's
retained depth trace matches the prior build at every sample, with a final depth
of 360 and byte-weighted mean of 355.415. Ghostty's sampled mean is 355.033,
with a final depth of 291 and an observed range of 0–550. Its eviction schedule
differs from Jterm's.

Separate post-feed charge adapters match their ordinary counterparts on the
full final state and styles. At 360 saved rows with 72-byte entries,
`Terminal::history_retained_bytes()` falls from 296,135 to 132,110 bytes
(−55.39%). This measures Jterm's retained-history accounting.

Run `certify.py` with the exact binaries pinned in provenance.

```sh
xvfb-run -a python3 certify.py --repo REPO --baseline BASELINE --candidate CANDIDATE \
  --ghostty GHOSTTY_TIP --libvte LIBVTE_PEER --payload git-output.bin \
  --cpu 8 --trials 10 --repeats 76 --output peer-final.json.gz
```

Compile `charge-adapter.rs` against each exact ordinary rlib with its matching
dependency directory and invoke `PAYLOAD 76 360`. The count adapters take the
same arguments, with request 550 and grapheme mode on for Ghostty.
[Count adapter sources](../git-retention-trajectory-20261212/)
