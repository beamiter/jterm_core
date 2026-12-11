# Scrollback space bitmap

Compact ASCII rows use a 128-bit bitmap to recover which spaces were drawn.
The encoder now stores the eight occupancy bits from each eight-byte group
directly in a byte array and forms the bitmap once. It uses the same space
test and archive encoding. The focused test checks every bit position at
every supported row length, including all partial groups and the full
128-column row.

## Original ripgrep capture

These paired runs use the ordinary release and alternate the order of the
two binaries. Each run checks the full styled projection, including the
live grid and all 360 retained rows.

| Core | Without history | With 360 saved rows |
| --- | ---: | ---: |
| E-core 22 | −1.84% | +7.35% |
| P-core 12 | −1.93% | +0.68% |

The isolated comparison at E-core 26 was +7.44% with 360 saved rows.
An SSE2 variant yielded +7.69% there, and a portable inline variant
yielded +6.52% at E-core 24. Replacing the encoded allocation alone or
combining the profitability and occupancy scans yielded smaller gains.
The release uses the outlined, portable byte assembly.

The same 8,192-copy feed window on E-core 23 takes 2,676 samples in the
baseline and 2,495 in the mask build. The samples in the named archive
writer, including its callees, drop from 462 to 320. Both binaries emit
the same styled projection. [Profile identities](profile/binding.json)

At the 8 MiB history limit, the typed history digest and memory charge
match the baseline across all 68,416 retained jq rows and all 56,297
retained ripgrep rows. The five-width viewport digests also match.
[History and viewport digests](state-checks/)

## Peer replay

The rates below are median MiB per feed CPU second across twelve rotated
trials. The supplied input is the original ripgrep capture. All three
local adapters agree on the common retained suffix, the live grid and
cursor. Jterm and Ghostty also agree on the shared styled projection.
Ghostty ends with 371 saved rows, and the table compares the same 360
saved rows. The requested Ghostty limit is 550.

| Core and history setting | Jterm | libvte 0.84.1 | Ghostty tip |
| --- | ---: | ---: | ---: |
| E-core 26, no history | 280.06 | 150.71 | 197.53 |
| E-core 26, 360 common rows | 231.10 | 82.55 | 224.86 |
| P-core 14, no history | 458.73 | 257.10 | 336.71 |
| P-core 14, 360 common rows | 334.76 | 125.49 | 387.40 |

[E-core trials](mask-release-peer-ripgrep-e26.json.gz) ·
[P-core trials](mask-release-peer-ripgrep-p14.json.gz) ·
[Source for the isolated release](mask-engine.tar.gz)

## Controls

The isolated jq replay at E-core 24 changes by +1.48% without history
and is flat with 360 saved rows. Primary Git at E-core 22 changes by
−1.03% and +2.73%, respectively. On GNU grep with its default SGR and
EL output the same comparison at E-core 27 changes by −0.69% and −3.01%.

All 31 native E-core 28 control workloads match their projected state.
Throughput changes range from −6.0% for sustained styled history to
+1.1% for retained dense styles in the isolated build.
[Native control trials](mask-release-controls-e28.json)

## Combined release candidate

The source snapshot adds the [Vim bulk fill](../vim-bulk-clear-20261212/README.md)
and retains the portable bitmap. Original ripgrep improves by 6.91% on
E-core 23 with 360 saved rows. In the E-core 26 peer comparison it reaches
229.09 MiB per feed CPU second, compared with 223.06 for Ghostty and
82.84 for libvte. On P-core 14 the rates are 336.14, 387.35 and 126.66,
respectively. The same 360 retained rows and the live projections match.

The combined ordinary-release Vim replay improves by 12.02% on P-core 6
and 11.51% on E-core 20 at the 360-row limit. Vim uses the alternate screen
and retains zero rows in this capture. All nine styled checkpoints agree.
The combined native E-core 28 controls match the projected state in all
31 workloads. Sustained styled history changes by −6.36%, retained
styled spans by −5.24% and retained dense styles by +1.99%.

The snapshot passes 1,542 engine tests, 214 runtime tests, 29 Linux PTY
tests and the GTK embedding test.
[Combined source snapshot](combined-engine.tar.gz) ·
[Combined controls and test logs](combined-controls/)

After merging upstream master, the ordinary release reaches 227.72 MiB
per feed CPU second on the E-core 26 ripgrep replay with 360 common rows.
Ghostty reaches 223.04 and libvte reaches 82.14. P-core 6 Vim improves by
10.41% at the 360-row limit, with all nine styled checkpoints matching.
The merged engine passes 1,544 tests and seven doctests. The runtime,
Linux PTY, GTK, Rust 1.86 and strict Clippy checks also pass.
[Merged peer replay](upstream-merge/ripgrep-e26.json.gz) ·
[Merged Vim replay](upstream-merge/vim-p6.json)
