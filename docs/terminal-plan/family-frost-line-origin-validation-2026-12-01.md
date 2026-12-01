# Frost retained line-origin release

Frost `38046b4e5cecfa45b3590275870fc79c1f229bce` is on `master`,
published through the GitHub API after the exact native and package gates.
All five production products in this delivery retain shared core
`b7154e35ee5b35ee79d29e214ce9cc7e7d67617a`. [Exact family source graph](family-candidate-frost-line-origin-2026-12-01.json)

A Frost line insertion or deletion could move a finished output's stable
raw rows while leaving the recorded position stale. The current resolver
checks the fast existing position first and then searches only the live
grid for a moved start. It admits only the complete expected row
sequence, in order and without gaps. The collapse projection uses the
same resolved positions. Existing captured output remains unchanged.

The exact application passed its focused content, collapse, mode and
parser oracles. Independent native facade tests reproduced both old
movement failures, then verified the fixed relocation and explicit
partial-delete, gap, overwrite and whole-delete refusals. Native
Frost pixel and PTY erasure observations passed, and the exact
Vim9 workbench passed editing, completion, both wheel modes and normal
quit. [Independent candidate evidence](evidence/vt006-native-line-origin-2026-12-01.tar.gz)

The installed binary SHA-256 is `5d6a23bda69185f38c34aac1dc6d6ea0a6496a3d2eb325963c89253c22686f24`.
Clean installation, upgrade from 4adb5bba and rollback preserved isolated
configuration and state. The current Frost archive SHA-256 is
`e9a7a3c57d393bf6dc74dec4cf88ecbbedaad5d73c07ff30e1599a1edd678442`. The other four package archives
retain their prior verified bytes.

Archive SHA-256 `f5b456d781b05352d62c6ac7ad544f6aad70bdf3af0bab9ef46a43cb7dd4dc1e`.
[Build, package and native workbench evidence](evidence/frost-line-origin-release-2026-12-01.tar.gz)
