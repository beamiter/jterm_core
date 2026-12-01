# Five-terminal clipboard and primary reflow delivery

GitHub Git Data API advanced each `master` to its verified candidate. All
seven production Cargo graphs resolve core `12644b1b42986a00c6ec238ba8e951278b409da1`.
[Source revisions and lockfile digests](family-candidate-clipboard-reflow-2026-12-01.json)
[Earlier product-stage receipts](family-clipboard-reflow-staged-2026-12-01.md)

| Product | Verified `master` | Linux package SHA-256 |
| --- | --- | --- |
| Aether | `a6c118e1badfc47c8027ec0a337927b22ab3f8df` | `2462c5468d680b208a802f5bac8dab627622a324fa2d26d3de78c2db2a73c94c` |
| Anvil | `5a301e7bdba4a0d6ba4e24ea03e06d2510367aa3` | `79b61df3d9c64625d90f7cefc9908144fea9e7c63b9c3741012ff0d93d3c4842` |
| Ember | `e7a8ede11f058816a53df98626a13763f3445566` | `2d1d9e400a0fcff14893268c4d04e0bde40022ddf4f23b58a8185badd7ab27a3` |
| Forge | `58b3ed109e362e8ab73e58beb07582d1277e170f` | `b3f8fd94ecd8a00a2b833d9815f82b4fa5e748703545a30e34594936bbccd4c0` |
| Frost | `fba3616d16537167ade7eab10f557c4e319fc579` | `5fdb0f4e1808a8f18b82f1a6de34a1ba377ab493fdd21e513c588baa5e857140` |

All five packages passed isolated installation, upgrade and rollback.
Anvil and Forge retained the edited configuration and passed the native
Wayland shared-runtime, full-screen and Vim9 checks. Their package archives
reproduced byte-for-byte. Aether retained the rollback workspace and terminfo.
Frost passed its native Vim9 workbench and Ember passed its desktop clipboard
gates. [Package and native receipts by product](family-clipboard-reflow-staged-2026-12-01.md)
[Anvil and Forge package lifecycle receipts](evidence/gtk-clipboard-reflow-package-lifecycle-2026-12-01.tar.gz)

Anvil and Forge passed 102 literal OSC 52 controls across the initial and
live native Wayland runs. The same raw PTY survived two detach cycles in
each application. Native selection readback confirmed that revoked and
detached writes preserved the private selection. Both attached generation
5 views accepted writes under the renewed grant.
BEL and ST queries returned the exact empty legacy record. The fixture
sent a fresh Shift key event whenever the compositor clipboard source
was replaced. The second detached button appeared and accepted activation
with an empty custom accessibility description. Its following attached
generation was observed through the real UI.
[Native OSC 52 control and lifecycle proof](evidence/gtk-native-osc52-lifecycle-2026-12-01.tar.gz)
[Anvil receipt](evidence/jtc-res-001-anvil-native-osc52-lifecycle-l2-receipt.json)
[Forge receipt](evidence/jtc-res-001-forge-native-osc52-lifecycle-l2-receipt.json)

`JTC-VT-006` passed the independent erase and metadata gates, native
pixel checks across the five products, real resize after seeding cell
protection, and exact clipboard verification of Aether's surviving wide
and combining text. Eight of the 30 Appendix A cases are complete.
Native confirmation, reconnect and asynchronous clipboard expiry have
remaining scopes under `JTC-RES-001`. E04 paced collection and physical
presentation measurement also remain open.
[Acceptance ledger](case-progress-2026-12-01.json)
