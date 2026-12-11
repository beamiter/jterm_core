# P-core ripgrep reproduction and context-output comparison

The ordinary Jterm binary comes from the frozen palette-scroll-batches
release. The signed Ghostty tip uses mode 2027. VTE uses a realized 0.84.1
GTK3 widget with an ordered GLib barrier on a private Xvfb display. All
rates measure feed CPU time and exclude projection work.
[Source and binary identities](provenance.json)

## Original source-search capture

The 72,134-byte colored ripgrep capture runs on P-core 8 in sixteen rotated
trials of 119 complete copies, for 8,583,946 bytes per sample. The 120×40
adapters feed 4,096-byte chunks. With the calibrated request of 550, 119 is
the first complete replay count above 8 MiB where Ghostty ends with at
least 360 retained rows.

| P-core 8 history | Jterm | Ghostty tip | libvte 0.84.1 |
| --- | ---: | ---: | ---: |
| Disabled | 468.85 | 346.72 | 258.50 |
| Retained control | 330.34 | 399.21 | 115.45 |

Values are median MiB per feed CPU second. Jterm and VTE finish with 360
saved rows and Ghostty with 371. The shared 360 rows plus the live grid
match on text, nonblank column heads and cursor. Jterm and Ghostty also
match projected styles, decorated blanks and backgrounds. The
input-byte-weighted mean depth is 359.278 for Jterm and 358.734 for
Ghostty. The retained P-core gap is 17.3% on this capture.
[Peer receipt](peer-p8.json.gz) and [retention summary](retention-summary.json)

## Context output from Cargo manifests

The installed ripgrep 16.0.0 searches the frozen engine's Cargo manifest
and lockfile with color, line numbers, context and per-line filenames.

```sh
rg --color=always --line-number --no-heading --context 1 'name|version' Cargo.toml Cargo.lock
```

The 120×40 PTY capture uses normal ONLCR and the C.UTF-8 locale. Its exact
3,671 bytes and inputs are archived together. Each of twelve rotated trials
replays 2,286 copies and feeds 8,391,906 bytes.
[Context capture](context-capture.zip)

| CPU and history | Jterm | Ghostty tip | libvte 0.84.1 |
| --- | ---: | ---: | ---: |
| P-core 8, disabled | 346.62 | 287.52 | 211.56 |
| P-core 8, retained control | 397.05 | 312.80 | 89.56 |
| E-core 18, disabled | 212.70 | 163.06 | 122.33 |
| E-core 18, retained control | 239.45 | 174.30 | 70.80 |

The shared 360 saved rows and the live grid match on text, column heads and
cursor. Ghostty and Jterm also match styles and backgrounds on this shared
projection. Ghostty ends with 414 saved rows. The input-byte-weighted mean
depths are 359.486 for Jterm and 358.575 for Ghostty. On this capture Jterm
retained throughput is 27% higher on P-core 8 and 37% higher on E-core 18.
[P-core receipt](context-peer-p8.json.gz) and [E-core receipt](context-peer-e18.json.gz)

## Original capture profile

The exact P-core 8 feed-window profile replays 8,192 copies with 360 saved
rows. Its full projected state matches the 119-repeat peer receipt. Of
1,955 samples, 12.9% are self samples in the palette scroll planner, 10.2%
in the certified painter, 6.0% in the named encoder, 6.3% in the named
writer and 5.8% in libc memcpy. Retained row admission accounts for 6.1%
self and 11.3% cumulative.

The sampled libc memcpy callers account for 44 samples in certified row
scroll, 20 in slide-up, 18 in row shift and 12 in the terminal planner.
The planner self samples also include scanning and inlined moves. The
callgraph records sampled costs and caller attribution.
[Profile](profile-cumulative.txt) and [Memcpy callers](memcpy-callers.json)

## Reproduction

```sh
xvfb-run -a python3 compare.py --repo REPO --payload CAPTURE --jterm JTERM \
  --ghostty GHOSTTY_TIP --libvte VTE_PEER --cpu 8 --repeats 119 --trials 16 --output fresh.json.gz
```

Use 2,286 repeats and twelve trials for the context capture on CPUs 8 and
18. Extract `context-capture.zip` and run
`capture-context.py --inputs inputs --output OUTPUT --rg PINNED_RG` to
regenerate its bytes. The exact depth links use limits of 360 for Jterm and
550 for Ghostty. [Depth probe sources](../git-retention-trajectory-20261212/README.md)
