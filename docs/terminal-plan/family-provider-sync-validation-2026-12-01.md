# Frost provider sync verification

The exact Frost master `5e50cfd37f3065bb6edf3d7d8e3956b32632f355` passed the
release gates after the palette and workspace delivery. All seven production
Cargo graphs resolve `5e8ccc642516810c90622a7f793af10a5d0a3537`.
[Locked source graph](family-candidate-provider-sync-2026-12-01.json)

The read-only provider verifier checked 299 source inputs and two fixture
locks. Offline sync verification passed, along with the 15 source-verifier
and 19 synchronization regression tests. The exact binary passed all 12
native X11 OpenGL erase and edit steps and the full unmodified Vim9 workbench
suite. The earlier workbench input failure remains in the preceding release
archive.
[Exact Frost build, provider, package and native receipts](evidence/frost-provider-sync-verification-2026-12-01.tar.gz)

The Linux bundle reproduced byte-for-byte and passed upgrade and rollback
from the verified `d2f8edee` package. Its SHA-256 is
`f4d59deca50934163b0462829123c11f19df915739eb060cbbc0ebeef4e1b0b4`.
The four other packages carry their original verified source revisions and
digests from the palette and workspace release.
[Previous five-product release](family-palette-eva-validation-2026-12-01.md)
