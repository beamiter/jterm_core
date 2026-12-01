# December 2 shared core candidate

Core `58843a094fb43c0c5ff322f5d01433280a646cfd` combines the guarded GTK presentation and Frost Unicode changes with the upstream Aether working-directory and clipboard transport. The `jterm_gtk_view` tree is identical to `486e634`. The immutable source manifest verifies seven production lockfiles across all five products with an empty core-mismatch set. Both GTK helper graphs independently resolved the same core.
[Verified family source and lock manifest](family-candidate-58843a0-2026-12-02.json)

The exact engine passed 1,197 tests on Rust 1.86. The Linux PTY runtime passed 202 unit checks and four integration checks on Rust 1.89, including the separately enabled terminfo check. The root session actor also passed its Rust 1.89 check.
[Core build and test evidence](evidence/family-58843a0-core-msrv-and-linux-pty-2026-12-02.tar.gz)

| Product | Candidate | Verification at this revision |
| --- | --- | --- |
| Anvil | `18fa8f03` | Locked desktop and helper graphs, host and process bundles, shared source export, Nix source hash and byte-identical Flatpak source regeneration. |
| Forge | `bd31573b` | Locked desktop and helper graphs, host and process bundles, shared source export, Nix source hash and byte-identical Flatpak source regeneration. |
| Ember | `21aba881` | Default and `native-rich-pango` test targets compile with locked dependencies. Ten focused input-owner checks pass, including the first ordinary Enter after typing resumes. The host bundle and shared source export pass. |
| Frost | `a4b1331e` | Default and `native-grapheme-stable` test targets compile with locked dependencies. All 33 focused checks pass across placement, original-text copy and startup. One check verifies that the released contraction route restores the original styled tail. The 35-file host bundle and shared source export pass. |
| Aether | `30700ab9` | Locked desktop, bridge and session graphs and all 34 host bundle files pass. This candidate keeps the newer committed workspace base and ports the ordinary IME request-order fix. |

[Native frontend graphs, Flatpak regeneration and component checks](evidence/family-58843a0-native-source-preflight-2026-12-02.tar.gz)

Installed-package checks for this exact five-product cut remain release gates.

## Installed GTK tests on core `486e634`

Private installs of the exact optimized Anvil `3ef88d21` and Forge `8bd38f95` packages passed the mixed-row conceal pixel controls and preserved hidden text when copied through the native clipboard. Package reproduction, upgrade and rollback passed for both. Each product passed all 17 ordinary native pointer and clipboard checks. The initial fixture runs remain archived. Anvil's rerun uses ordinary drag to select the intended range. Forge's rerun uses the independently painted first-cell origin to account for window decorations.
[Anvil installed receipt](evidence/jtc-res-006-anvil-486e-installed-l1-receipt.json)
[Forge installed receipt](evidence/jtc-res-006-forge-486e-installed-l1-receipt.json)

## Promotion gates

The [case ledger](case-progress-2026-12-01.json) continues to count 28 completed Appendix A cases. `JTC-IN-003` needs the remaining native ownership and physical display coverage. `JTC-RES-006` needs direct Aether WebView cache measurements and the remaining process rendering-cache accounting. Exact package and installed checks belong to their own product and core revisions. The local source freeze has no publication receipt.
