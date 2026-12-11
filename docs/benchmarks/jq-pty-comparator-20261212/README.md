# Peer comparison for colored jq output

The installed jq 1.6 executable pretty-prints a deterministic 256-event
telemetry fixture through a 120×40 PTY with normal ONLCR and the C.UTF-8 locale.
The capture uses `jq --color-output --sort-keys . input.json` with `JQ_COLORS`
unset. Its 290,638 bytes include 5,893 CRLFs and strings with CJK, Greek,
combining marks, emoji, escapes and long wrapped messages. The fixture,
command, executable identity and exact emitted bytes are archived together.
[Application capture](application-capture.zip)

The ordinary and native Jterm adapters use the frozen packed-selector
release. The native adapter links the same library as that release's native
ingest example. The Ghostty adapter uses the signed 1.1.1-dev+90c6085 VT
artifact. VTE uses a realized 0.84.1 GTK3 widget on a private Xvfb display.
[Jterm source](../packed-narrow-selectors-20261212/final-engine.tar.gz)
[Ghostty build identities](../ghostty-tip-20261212/README.md)

## Matched projections and retained depth

Each of 12 rotated trials replays the capture 29 times in 4,096-byte chunks,
for 8,428,502 input bytes. Projection happens after the timed feed. Every
no-history run matches the complete live text, physical nonblank columns and
cursor. The two Jterm adapters and Ghostty also match styles, decorated
blanks and background columns.

In retained mode both Jterm adapters and VTE save 360 rows. Ghostty saves
504 with a request of 550. The shared 360 rows plus the 40 live rows match
on text, columns and cursor across all peers. Styles and backgrounds also
match across Jterm and Ghostty. VTE contributes text, physical columns and
cursor to the projection check.

Depth probes sample after each 4,096-byte chunk. Jterm's 360-row request
averages 359.626 saved rows, weighted by input bytes. Ghostty's 550-row
request averages 357.491. A Ghostty request of 360 averages 191.758 and
ends with 121 saved rows. The raw traces show each engine's eviction schedule.
[Jterm depth trace](jterm-depth-360.csv) and [Ghostty depth sweep](ghostty-trajectories.json)

## Feed throughput

The table shows median MiB per process CPU second. The P- and E-core panels
include ordinary Jterm, native-tuned Jterm, Ghostty and the VTE widget.

| CPU and history | Jterm ordinary | Jterm native | Ghostty tip | VTE 0.84.1 |
| --- | ---: | ---: | ---: | ---: |
| P-core 8, disabled | 219.82 | 223.04 | 233.82 | 73.09 |
| P-core 8, retained control | 108.31 | 107.56 | 261.70 | 98.14 |
| E-core 18, disabled | 130.04 | 129.32 | 122.67 | 88.14 |
| E-core 18, retained control | 68.63 | 67.91 | 139.52 | 60.74 |

Preliminary three-engine runs measured VTE no-history throughput at 151.57
on P-core 8 and 63.47 on E-core 18. Retained VTE rates were closer across
runs. The cause of the variation is unresolved. The subsequent viewport
release repeats the E-core comparison, with 130.58, 123.48 and 88.11 for
Jterm, Ghostty and VTE with history disabled, and 69.74, 138.39 and 60.65
with history retained. [Final four-engine E-core receipt](four-peer-e18.json.gz)
[Subsequent release receipt](../direct-history-viewport-20261212/final-jq-peer-e18.json.gz)

## Feed profile

The capture uses compound `1;39`, `34;1`, `0;32`, `0;39` and `1;30`
sequences. Many lines indent before resetting their inherited rendition.
The E-core 18 feed profile replays 1,024 copies, and its final projection
matches the 29-repeat comparison. Over 4,124 samples, archive policy takes
34.5% cumulatively, row shift 12.9%, ASCII printing 17.6% and UTF-8 dispatch
4.5%. Archive compression is 29.0% cumulative within archive policy.
[Profile output](profile-cumulative.txt) and [build provenance](provenance.json)

## Reproduction

Run `python3 capture.py --output CAPTURE --jq PINNED_JQ --records 256` to
regenerate the input and captured output. Reproduce the four-engine panel on
its private X11 display with the recorded adapters.

```sh
xvfb-run -a python3 compare.py --repo REPO --payload CAPTURE/jq-output.bin \
  --jterm ORDINARY --native NATIVE --ghostty GHOSTTY_TIP --libvte VTE_PEER \
  --cpu 18 --trials 12 --mib 8 --ghostty-lines 550 --output fresh.json.gz
```

Use CPU 8 for the P-core panel. The archived Git trajectory probes use
29 repeats and limits of 360 and 550 for Jterm and Ghostty, respectively.
[Depth probe sources](../git-retention-trajectory-20261212/README.md)
