# Native GTK attachment descriptions after remap

GitHub Git Data API advanced Anvil and Forge `master` after the exact
release binaries exposed every attachment transition. All seven product
lock graphs continue to resolve `12644b1b42986a00c6ec238ba8e951278b409da1`.
[Source revisions and lockfile digests](family-candidate-gtk-accessibility-2026-12-01.json)

| Product | Verified `master` | Linux package SHA-256 |
| --- | --- | --- |
| Anvil | `837b9b348c3ef73fdf5c0f99b81bd786a4243f76` | `ce65d8d6e1804ee285e0a3a6d1037867ebbcb56dea7222135de8dde4ccfddb83` |
| Forge | `49d2df3caa571b46de95810477200844ea95c3ec` | `a6e1d8c79e0973d2956ac90e45ad011168f27a4735ef2ebc5833d50221fdc8ca` |

Plain GTK reproduced the missing description when a Stack child was mapped
a second time. On remap, the repair invalidates any queued callback from an
earlier mapping. A new idle callback checks the live widget, attachment
ticket, state and child before resetting and applying the accessible
description. The minimal GTK fixture covered rapid transitions, same-ticket
window remaps and widget replacement.
[Native source and minimal remap proof](evidence/gtk-remap-accessibility-source-2026-12-01.tar.gz)

The strict Wayland gate observed all four generations 2, 3, 4 and 5. Each
product passed 33 literal OSC 52 controls on the same PTY. Runtime fullscreen
and native Vim9 file save passed as separate launches. Both Linux archives
reproduced byte-for-byte and passed installation, upgrade from the previous
production package and rollback with the edited configuration preserved.
[Strict native results and earlier failure](evidence/gtk-remap-accessibility-native-2026-12-01.tar.gz)
[Install, upgrade and rollback receipts](evidence/gtk-remap-accessibility-packages-2026-12-01.tar.gz)

The preceding five-product release documents the Aether, Ember and Frost
packages included in this delivery. Their commits and package digests still
match the earlier receipts. The broader OSC 52 confirmation, reconnect
and timeout matrix remains in the acceptance ledger.
[Prior five-product release](family-clipboard-reflow-validation-2026-12-01.md)
[Acceptance ledger](case-progress-2026-12-01.json)
