# GNU grep palette output and erase to end of line

GNU grep 3.7 searches the frozen engine's Cargo manifests through a
120×40 PTY with ONLCR enabled. The capture uses the C.UTF-8 locale.

```sh
grep --color=always -nH -C 1 -E 'name|version' Cargo.toml Cargo.lock
```

The default capture contains 5,251 bytes and 450 `ESC[K` commands. A
separate invocation adds `:ne` to `GREP_COLORS` and emits 3,901 bytes.
Removing only the erase commands from the default capture yields those
same 3,901 bytes. The archive includes both original PTY outputs, the
inputs, and the exact environment and identities.
[Capture archive](application-captures.zip) · [Provenance](provenance.json)

## Peer measurements

Each run feeds 2,153 complete application copies. With retention
enabled, all three engines finish with exactly 360 saved rows. Each trial
matches the text, physical nonblank cell heads and cursor across 360
saved and 40 live rows. Jterm and Ghostty also match on projected
rendition, decorated blanks and background colors. Both grep modes
produce the same projected result in each engine.
[Endpoint sweep](endpoint.json) · [Cross-mode checks](cross-mode.json)

The table reports median MiB per feed CPU second in twelve rotated
trials. The adapters feed 4,096-byte chunks. Jterm and Ghostty use
synchronous engines. libvte 0.84.1 uses a realized GTK3 widget and a GLib
barrier. The ordinary Jterm build comes from the prior retained-row
charge release. The Ghostty adapter uses signed revision `90c6085`.
[Trial results and CPU cost per application copy](summary.json)

| Core, mode and saved rows | Jterm | Ghostty | libvte |
| --- | ---: | ---: | ---: |
| P8, default, 0 | 78.94 | 186.97 | 165.03 |
| P8, default, 360 | 64.30 | 194.94 | 109.27 |
| P8, `ne`, 0 | 323.33 | 265.61 | 205.61 |
| P8, `ne`, 360 | 160.86 | 292.66 | 113.96 |
| E18, default, 0 | 57.23 | 108.58 | 101.40 |
| E18, default, 360 | 42.45 | 113.02 | 72.22 |
| E18, `ne`, 0 | 195.22 | 157.43 | 120.76 |
| E18, `ne`, 360 | 112.91 | 172.41 | 73.34 |

Use CPU time per complete application copy to compare the two modes.
The byte rates use different capture lengths, and each mode has its own
trial panel.

## Feed profile

The profiles replay 32,768 copies of the default capture on E18. With
history disabled, control dispatch accounts for 47.5% of 2,914 samples
inclusive. Erase-span handling accounts for 23.4% inclusive, cell
erasure for 13.1% self and 15.6% inclusive, and memory copies for 12.1%
self. With 360 saved rows, control dispatch accounts for 36.5% of 3,836
samples inclusive, erase-span handling for 18.5%, and archive handling
for 14.8%.
[Profile without history](profile0-cum.txt) · [Retained profile](profile360-cum.txt)

Hosted erase cells carry the current foreground, which reverse video
can expose later. A candidate that coalesces these operations must
preserve the final blank rendition and effects on geometry, copy
provenance and wrap state. The tables above use the prior release.
