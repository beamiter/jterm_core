# Staged clipboard and primary reflow delivery

The five immutable Linux candidates build against shared core
`12644b1b42986a00c6ec238ba8e951278b409da1`. The seven production lockfiles
resolve this commit. [Exact candidate source graph](family-candidate-clipboard-reflow-2026-12-01.json)

| Product | Candidate commit | State at this stage |
| --- | --- | --- |
| Aether | `a6c118e1badfc47c8027ec0a337927b22ab3f8df` | GitHub API updated `master`. |
| Ember | `e7a8ede11f058816a53df98626a13763f3445566` | GitHub API updated `master`. |
| Frost | `fba3616d16537167ade7eab10f557c4e319fc579` | GitHub API updated `master`. |
| Anvil | `5a301e7bdba4a0d6ba4e24ea03e06d2510367aa3` | Candidate branch published. Exact build, packaging, native reflow, initial clipboard and Vim9 passed. Same-process clipboard validation continues. |
| Forge | `58b3ed109e362e8ab73e58beb07582d1277e170f` | Candidate branch published. Exact build, packaging, native reflow, initial clipboard and Vim9 passed. Same-process clipboard validation continues. |

Aether passed 502 frontend tests, the native Wayland Vim9 composition
and bridge-loss journey, and two independent native local PTYs. The
Debian package passed clean installation, upgrade and rollback with
both executable hashes and the terminfo verified. Package SHA-256
`2462c5468d680b208a802f5bac8dab627622a324fa2d26d3de78c2db2a73c94c`.
[Build, native and packaging evidence](evidence/aether-clipboard-reflow-delivery-2026-12-01.tar.gz)

Ember passed the native X11 desktop journey with nine desktop sentinels,
six zero-byte Find/clipboard cases, and three positive clipboard controls.
The rerun used the existing 3× immutable screenshot observer after the first
recognition pass missed the Settings label. Its deterministic Linux archive
passed isolated install, upgrade and rollback. Package SHA-256
`2d1d9e400a0fcff14893268c4d04e0bde40022ddf4f23b58a8185badd7ab27a3`.
[Build, native and packaging evidence](evidence/ember-clipboard-reflow-delivery-2026-12-01.tar.gz)

Frost passed 12 native X11 OpenGL paint and PTY checkpoints and the real
Vim9 workbench, including save, undo, quit and the existing completion
proof. Its deterministic Linux archive passed isolated install, upgrade
and rollback. Package SHA-256
`5fdb0f4e1808a8f18b82f1a6de34a1ba377ab493fdd21e513c588baa5e857140`.
[Build, native and packaging evidence](evidence/frost-clipboard-reflow-delivery-2026-12-01.tar.gz)

Anvil, Forge and Aether passed real PTY reflow after seeding DECSCA.
Aether used its native Copy terminal selection action to verify exact
surviving bytes. The original Anvil lost protection in the same resize
fixture. [GTK native pixel evidence](evidence/gtk-native-protected-reflow-2026-12-01.tar.gz)
[Acceptance ledger](case-progress-2026-12-01.json)
