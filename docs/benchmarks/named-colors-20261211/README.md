Hosted OSC named colors now use the pinned X.Org rgb 1.1.0 database. The
lookup preserves its explicit aliases and whitespace and folds ASCII case.
The 782 names occupy 13,088 bytes plus a compile-time offset index. Original
redistribution notices accompany the data in `src/colors/X11-COPYING`.

`provenance.json` records source and executable hashes, generation rules and
commands. `xterm411-comparison.json.gz` contains 792 raw input/reply pairs from
an actual XTerm 411 PTY and the matching engine outputs. Each name is applied
after an explicit seed color, making an ignored SET distinguishable from a
successful lookup. The additional cases test strict spelling and case folding.
The XTerm build and raw reference implementation remain temporary artifacts.

The roles receipt covers foreground, background, cursor and palette colors.
`named-runtime.log.gz` reproduces its exact replies through a fresh maintained
Hosted Linux PTY using whole and bytewise child writes, and checks published
paint colors. Negative tests retain the host color-admission requirement and
legacy profile grammars. `named-before.log.gz` records the two positive tests
failing on the isolated pre-feature engine.
