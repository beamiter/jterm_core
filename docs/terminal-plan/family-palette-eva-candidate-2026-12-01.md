# Palette and workspace integration candidate

The release candidate uses core `5e8ccc642516810c90622a7f793af10a5d0a3537`.
This includes the tested GTK palette reuse change and the upstream Eva workspace
merge. The five product candidates descend from their respective upstream Eva
merges. The candidate diffs update exact dependency pins and packaging metadata.
Anvil also repairs a deferred task callback observed during native shutdown.
[Seven locked production graphs](family-candidate-palette-eva-2026-12-01.json)

| Product | Upstream merge parent | GitHub candidate |
| --- | --- | --- |
| Aether | `823a7c4` | `3a6c37ef5edd459c4aa97ee4d6500535d8142b6d` |
| Anvil | `ce35d87` | `8de347ec6692e4b022f64a8aff2ddcf78cbe5c03` |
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

The upstream Anvil baseline completed fourteen palette observations, then
aborted when a deferred `AgentTasksTick` used a closed Relm4 input channel.
The candidate switches that callback to the fallible input sender. The
matched Anvil baseline `9a2c68d` carries the same callback change and keeps
the preceding core pin. The affected Anvil comparison starts again with
those exact binaries. Forge retains its independently completed samples.
[Original native shutdown failure](evidence/anvil-deferred-task-close-panic-2026-12-01.tar.gz)

## Verified first product stage

GitHub Git Data API advanced Aether and Ember `master` after their exact
candidate gates passed. Aether passed 510 frontend tests, native Wayland
Vim9 and IME, X11 workspace ownership, two independent local PTYs and
OpenSSH recovery and reaping in distinct network namespaces. Its Debian
package passed clean installation, upgrade and rollback with the recorded
workspace and terminfo semantics.
[Aether build, native and package receipts](evidence/aether-palette-eva-delivery-2026-12-01.tar.gz)

Ember passed nine native desktop sentinels, six zero-byte Find clipboard
cases, three positive controls and real mode/split identity checks. The
new archive reproduced byte-for-byte and passed upgrade and rollback
from the preceding verified package.
[Ember build, native and package receipts](evidence/ember-palette-eva-delivery-2026-12-01.tar.gz)

| Package | SHA-256 |
| --- | --- |
| `aether-linux-amd64.deb` | `9ed643b8bef214733c97b9e15a36394bc857250b21897bc1d1059a309d5b631e` |
| `ember-linux-x86_64.tar.gz` | `1646068d0306925e59149acbb568bb20d6e08beb8481f2aec3c588921884b9a1` |
| `forge-linux-x86_64.tar.gz` | `b549c643a1c8f953137da67d7d33b5de32d868796cb5a732922c0880626d7854` |

Forge advanced to `17622daa` through the GitHub Git Data API after 20 exact
production trial processes passed. All 140 palette updates changed the
reference pixels. Across seven corpora the paired median of observed
HarfBuzz shape-thread CPU fell by 48.75–51.85%. Median combined ZWJ
shaping calls fell from 2,019 to 1,009. Forge also passed its independent
native Wayland attachment, fullscreen and Vim9 gates. Its reproducible
Linux bundle passed clean install and upgrade/rollback against its exact
upstream package. [Forge production and package receipts](evidence/forge-palette-eva-delivery-2026-12-01.tar.gz)
