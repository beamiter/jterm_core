Hosted now honors id-less default/`d=a`/`d=A` Kitty visible-image cleanup.
`implementation.json` is the frozen release receipt; `research.json` preserves
the earlier native audit and deferred design.

Stock Kitty 0.51.1 `kitten icat --clear --transfer-mode=stream` exits 0 and emits
two id-less `a=d,d=A` commands. Native image pixels disappear (4096→0), old
Hosted leaves them (5184→5184), and final Hosted removes them (5184→0).
Initial footprints differ because widget image scaling is an existing policy.
The client stream and actual foreground PTY runs are captured independently.

Selection is limited to represented Kitty placements present in the active live
grid. Unplaced stored data, wholly historical placements, the other screen and
host-owned previews remain. A selected partial-history placement is removed
from both live and current historical annotation rows. Independent historical
placements sharing its raster keep the reusable data binding. Lowercase soft
delete retains data; uppercase releases its binding/upload owner when there is
no such semantic reference. Immutable published readers remain unchanged and
keep their backing charged until release.

Historical cleanup scans sparse annotation headers once and clones/replaces only
matching rows. It does not decode/re-encode cells or alter style, text clusters,
underline colors, row identities, wrap/copy/reflow geometry. Replacements cannot
grow retained cost and use accounted RetainedHistory::replace. Current history
viewport caches are invalidated. No-visible-placement cleanup returns early.
Existing non-feature cancellation retires an unfinished upload.

The final partial-history GTK capture shows 324 image pixels before cleanup,
zero live pixels afterward, and zero after viewing history. A revealed white
text marker and no forwarded key bytes verify that the historical view actually
appeared. Native partial-placement screenshots independently show removal from
both live and historical views.

Six clear tests cover split packets, lifecycle/ownership, styled history and
snapshot/accounting/cache behavior, unsupported transport/data controls and the
conservative feature report. All 63 graphics tests, strict Clippy and the parent's
combined engine/PTY/GTK/MSRV checks passed. Existing Hosted missing-image Put
errors remain EINVAL; native Kitty uses ENOENT. The receipt compares missing
resource semantics and actual paint rather than claiming those error strings
match. Unsupported deletion selectors and public/native legacy policy remain.

Native executable pins are in the adjacent Kitty graphics zlib research receipt.
Included controllers preserve paths under `/tmp/jterm-icat-clear`; no reference
binary or upstream implementation is checked in.

The subsequent positive missing-Put response release aligns ENOENT; its exact
quiet/client recovery proof is in `../kitty-put-missing-20261212/provenance.json`.
