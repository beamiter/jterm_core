# Stationary named Kitty placements

Hosted supports stationary named placements (`p>0`, `C=1`) at
non-overlapping positions. Views share the original raster. Reusing a name
moves only that view. Placement-scoped deletion preserves the other views
and retains the stored resource until its last view is released.
Targeted named edits apply to the live grid. Global `a/A` cleanup also
purges the accounted historical image annotations.

Named views preserve underlying scalar cells and rendition. Overlapping
images and destinations with wide cells or grapheme annotations return
an error with the prior display intact. The limits are 32 represented views
per image and 128 globally, within the existing pixel and resource budgets.

The isolated Hosted build and the exact final Hosted build match native
Kitty on ten lifecycle replies, nine additional placement-ID replies and
all nine painted 64×64 components and relative positions. Underlying styled
text is restored byte-for-byte on each frontend. Seven new regressions
exercise move and delete, resource lifetime, raster sharing, placement
conflicts, chunked requests, quiet replies, count bounds and archive
projection.

The final rerun records the exact combined source and GTK probe binary.
The RGB comparison includes per-stage hashes and restoration checks.
[Final build receipt](final-rerun.json) and [RGB comparison](final-comparison.json)

Historical named replacement/deletion was subsequently addressed in [the named-history receipt](../kitty-named-history-20261212/README.md). This older receipt retains its original source hashes and original limitation statement.
