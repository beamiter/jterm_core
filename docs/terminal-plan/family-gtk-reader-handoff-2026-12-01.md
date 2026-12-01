# GTK reader handoff release

Anvil and Forge now use core `e1dcf8937fc5d8c2ba8f10f13da552ab4808107d`.
GitHub Git Data API advanced each product's `master` to the exact tested
candidate. The candidates descend from the upstream Eva composer persistence
commits. Production Cargo, Nix, Flatpak and the relevant integration locks
resolve the same Git source. Anvil passed 19 pin checks and Forge passed 22.
[Exact pins, archive identities and master refs](family-candidate-gtk-reader-handoff-2026-12-01.json)

| Product | Published `master` | Linux archive SHA-256 |
| --- | --- | --- |
| Anvil | `99d8dbd0a7ddf06b18a395683a2e8c0972a3fc4a` | `8b96428c04720956733052d5c46a453c2961a6d90799dd53f165d78f6cf185b2` |
| Forge | `857966c5d30398794657fc9b28047551bafd51de` | `84a1a580db710544ebae79a2d2fe09d2c22a8b25c8ce8a0475e67d9115d99114` |

Each published executable passed the native Wayland shared-terminal path,
including 16 literal keyboard cases, split reflow, clipboard paste and
pointer copy, and a single Chinese IME commit after focus transfer. Both
executables also preserved preedit and saved the exact Chinese text in a
real Vim9 process. The install checks reproduced each archive byte-for-byte,
verified the embedded executable and source identity, and passed clean
install, upgrade and rollback in private homes with the edited configuration
preserved.
[Anvil native records](evidence/anvil-reader-handoff-native-2026-12-01.tar.gz)
[Forge native records](evidence/forge-reader-handoff-native-2026-12-01.tar.gz)
[Build and package records](evidence/e04-gtk-reader-handoff-package-receipts-2026-12-01.tar.gz)

The release uses the separately verified reader handoff. The matched Forge
trial with diagnostics disabled completed ten controlled stops with a
22.389 ms maximum. The matched baseline completed seven and timed out in
three. The one-minute Unicode saturation comparison observed a 9.7% decrease
in fixture output. The settled idle controls observed no worker context
switches or window damage, and the reader accounted for every fixture byte
across the separate output, hide and restore exercise.
[E04 measured results and scope](execution-2026-12-01.md#e04-reader-handoff-under-unicode-saturation)
