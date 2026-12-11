# Archived named Kitty placements

Moving or deleting a named placement clears its old annotations from live
and retained rows. Retransmission also retires the obsolete named views.
The accounted history update preserves underlying scalar cells, styles and
other views of the same raster.

A historical edit advances the layout stamp when it actually changes an
archived row, so GTK refreshes a page already on screen. The tests cover
full and partial history, copy and projection, byte accounting, independent
resource lifetime and immutable older snapshots.

Native Kitty and GTK match the normalized image components, positions
and replies in the move, delete-while-reading and retransmit fixtures.
GTK restores the text crop byte-for-byte. Native live and history crops
have a one-level channel difference at 48 antialiased text pixels.
[Original history comparison](history-comparison.json)

The final combined GTK build repeats the delete-while-reading case. Its
replies and normalized image patches match native and the isolated fixed
build. The final receipt binds the 249 engine files and probe binary to
this run. [Final build receipt](final-rerun.json)
