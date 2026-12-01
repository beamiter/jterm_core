# Five-terminal byte-stream correction

All seven production lock graphs resolve shared core `b7154e35ee5b35ee79d29e214ce9cc7e7d67617a`. GitHub Git Data API updated each product's `master` after its native and package gates passed. The exact source graph lists the five product revisions and lockfile digests. [Source manifest](family-candidate-byte-stream-2026-12-01.json)

| Product | Verified master | Revalidated behavior |
| --- | --- | --- |
| Anvil | `cb495e7a52d63de53f3da5d99369f148a197b232` | Native Wayland Vim9 preedit, one UTF-8 commit and exact file save. Shared terminal split, clipboard, focus transfer and full-screen applications. |
| Forge | `07bd25234a5dc349574c95262154569f072a9edc` | Native Wayland Vim9, focus transfer, clipboard and the real Vim, Neovim, less, htop and nested tmux suite. |
| Ember | `d5fd8bb6ddaf1e2f3f87d3912da46dd059b73948` | Native X11 desktop and focused Vim completion/F5 gates. Six isolated OSC 52 checks including close while an authorized read is pending. |
| Frost | `3fdc3e3575bb5235817d2595b16ec9a69d68eff3` | Native Vim9 workbench and exact PTY wire regression. Both whole and partitioned versions of the interrupted UTF-8 fixture return CPR column 2. |
| Aether | `d68e1b869a636845d6dd3993f3cc3acde32c52be` | Native Wayland editor, save and same-process bridge-loss fallback. Independent local PTYs and OpenSSH transport recovery with the packaged helper. |

The previous Frost binary reported column 3 for a whole write and column 2 for partitioned writes of the same valid UTF-8 prefix interrupted by ESC. Bounded Frost now consumes the uninterrupted prefix as one unit before processing ESC. The historical unbounded compatibility entry point retains its prior behavior. The ten-pair parser trial recorded bounded Frost median ratios from 0.976 to 1.023 across eight workloads and chunk sizes. [Native wire and parser trial evidence](evidence/frost-byte-stream-and-e01-2026-12-01.tar.gz)

## Linux packages

Each package passed clean installation, upgrade from its immediately preceding staged package, and isolated rollback. The receipts include binary and package digests. The Aether dpkg check verified packaged terminfo and private workspace schema recovery. Ember and Frost used their real installers with private configuration and state.

| Package | SHA-256 |
| --- | --- |
| `aether-linux-amd64.deb` | `aabfe506f84dead4244b11b56319d67edd2798e4b4130b8899a6bbca2da3a5b4` |
| `anvil-linux-x86_64.tar.gz` | `0bc1e86f27e111b9a7deba488dd2736591cd6fa24bfceab845d7f8aab931f6cb` |
| `ember-linux-x86_64.tar.gz` | `6e20bba8df228ddfb2b6d87876c9e559223b97962ecb04d57de0d7dcaaa35caa` |
| `forge-linux-x86_64.tar.gz` | `6f52dca26217ad0c953dfca83b2d7aa0bc5ebf6c5c6ae3a59eb490086dd5fc7d` |
| `frost-linux-x86_64.tar.gz` | `b9e7a25334bc0d3cb208f62e49bfc8d1b4e2e2430adb5375eef45b0147cad302` |

Archive SHA-256 `83790f8bf92ab941f72fc4cafe8a77d3d7449e1eb63523a44055fad0f01ff182`. [Build, native and package receipts](evidence/family-byte-stream-validation-2026-12-01.tar.gz)

## Acceptance state

The exact Aether package passed four OpenSSH attachments at a non-loopback address across two private network namespaces on one host. The wider native remote application journey remains open. The ten real-PTY E08 runtime rounds passed. Anvil's preceding staged build also passed four 60-second frontend resource phases with distinct restored-frame readback. E04 formal pacing trials and physical presentation measurement remain open. [Component execution record](execution-2026-12-01.md) [Appendix A completion audit](case-progress-2026-12-01.json)
