# Palette and workspace integration candidate

The release candidate uses core `5e8ccc642516810c90622a7f793af10a5d0a3537`.
This includes the tested GTK palette reuse change and the upstream Eva workspace
merge. The five product candidates descend from their respective upstream Eva
merges. The candidate diffs update exact dependency pins and packaging metadata.
[Seven locked production graphs](family-candidate-palette-eva-2026-12-01.json)

| Product | Upstream merge parent | GitHub candidate |
| --- | --- | --- |
| Aether | `823a7c4` | `3a6c37ef5edd459c4aa97ee4d6500535d8142b6d` |
| Anvil | `ce35d87` | `b1bfb803c822c4f0d47307d9a7f768bafb20cd19` |
| Ember | `cd32689` | `ea8e908888a32cca02cb30e8d52c4c60cae8b9e6` |
| Forge | `08cf4aa` | `17622daa4f52b97d03ff71f0a31c346e3c63da06` |
| Frost | `d88471c` | `d2f8edeef914eec0995666ffe4a0020daa093cb8` |

The GitHub candidate branch is `terminal-plan-20261201-palette-reuse` in each
repository. The two GTK source manifests resolve the complete Git tree with the
published NAR hash. Both native package archives derive from that same commit's
exported source subset and match byte-for-byte. Current core workspace tests
passed 35 tests with three ignored. The release verifier passed 39 tests with
one skipped. The Frost source verifier also passed 70 inputs and two fixture
locks after refreshing its production-manifest digest.

The GTK performance comparison builds both arms from their current upstream
Eva source. The baseline uses the preceding production core `12644b1b`. The
candidate uses `5e8ccc6`. The warmed comparison uses ten processes per arm and
product. Exact native product and package gates are in progress.
[Last verified five-product package release](family-gtk-accessibility-validation-2026-12-01.md)
