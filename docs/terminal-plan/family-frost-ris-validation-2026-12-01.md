# Frost synchronized-output reset release

Frost `4adb5bbac1855ae3c2e85524f637fa07fd37a36a` is published on `master` through
GitHub Git Data. All five production repositories still use shared core
`b7154e35ee5b35ee79d29e214ce9cc7e7d67617a`. [Exact source and lock manifest](family-candidate-frost-ris-2026-12-01.json)

The previous release continued returning PTY queries after RIS but left
the old synchronization hold and timer active. The fix retires both
after the existing reset and archive decisions. The independent literal
RIS test, frozen reset witness, exact watchdog oracle and historical
parser tests passed.

The exact native binary SHA-256 is `69935360f2f7ee4d701aa2ee8e3de93704a4c69598c1db1ed64b030cdfb304c3`.
The software X11 GL fixture saw the post-RIS C frame in 40.009 ms. The
one-second watchdog for a repeated begin, explicit releases, resize, and
late-end behavior stayed correct. Ordinary close reaped the exact child.
The separate Vim9 workbench fixture passed file save/undo, completion,
fractional wheel motion in both modes and normal quit.
[Native synchronization evidence](evidence/frost-ris-sync-native-2026-12-01.tar.gz)

Clean installation, upgrade from f95495fe and rollback passed.
The current Frost package SHA-256 is `574ffcac8f788c5686e1b74ec793501d8cd308e1420dcd879d0f2d8c7a778dae`.
The other four packages retain their verified bytes from the previous
stage. [Previous family evidence](family-ember-witness-validation-2026-12-01.md)

Archive SHA-256 `0e0b6c1fd2d4d8353873bbc551364e28df041e88d9cc0d458842df28c908e567`. [Build, package and workbench evidence](evidence/frost-ris-sync-release-2026-12-01.tar.gz)
