# Five-terminal Vim9 viewport and wheel follow-up

The second delivery uses shared core `1637f7761970fce2f066150853e44db6ee2a6629`. All seven production lock graphs resolve this exact Git commit. The five product `master` refs were advanced through the GitHub Git Data API and checked against the manifest after publication. [Source and dependency manifest](family-candidate-vim-scroll-2026-12-01.json)

| Product | Verified master | Revalidated behavior |
| --- | --- | --- |
| Anvil | `90e70e829e88ef9a3eb1afd69f094885b7f745a6` | Native Wayland Vim9 preedit, one UTF-8 commit and exact file save. Shared terminal reflow, input, clipboard and full-screen applications. X11 Block, Chat and Unified PTY input and query replies. |
| Forge | `67bf7834fccc3351b7dc2c2bf3f8c86108693c60` | The same native Wayland editor and shared-terminal checks, as well as X11 exact PTY input and DSR for three modes. |
| Ember | `7de30d02bdbb9e6ec46248d8d5e6d0ccbc54604c` | Exclusive native/PTY wheel routing. Real Vim normal and insert gestures reached the correct three-row endpoint with semantic acknowledgements. Focused completion and the X11 desktop suite passed. |
| Frost | `785deb59aa3471a63aca53d6d73bd1844ce2290b` | The matched native Vim9 suite passed for the previous and current binaries. The successful current run verified fractional motion in both modes and closed-panel geometry restoration. An earlier tool-panel timeout is retained. |
| Aether | `6c3b0ae70d36853b8aea2ef86faa96fec5069598` | Native Wayland Vim9 composition, file save and same-process fallback at scales 1 and 2. The exact helper passed the two independent local PTY and detach gate. |

The Ember trace captured one raw wheel gesture entering both legacy PTY mouse tracking and the typed Vim scroll route. The typed request then referred to the prior viewport. Error chrome from that refusal reduced the PTY by one row. The core now refreshes the current native viewport before retiring that request. Ember grants each raw wheel batch one owner. Under matched private X11 conditions, two fresh runs passed the strict fractional check in both Vim modes. A third run reached both correct endpoints and retained semantic acknowledgements. Its Insert readback captured only near-integral positions, so the strict fractional sampling assertion remained failed.

## Verified package transition

Each current package passed installation, upgrade from its immediately preceding staged package, and rollback in an isolated installation. Anvil and Forge packages were compiled and run in the recorded Ubuntu 24.04 GTK runtime. Aether verified installed terminfo and workspace schema recovery in a private dpkg root. Ember and Frost preserved configuration and state using their real installers.

| Package | SHA-256 |
| --- | --- |
| `anvil-linux-x86_64.tar.gz` | `1f2748521cb9020ba87cc437ce5658208aacb65af879cd65f5180de40cd15437` |
| `forge-linux-x86_64.tar.gz` | `260f32f38dca9715d3d01da70f48017e2411e171bcb78927f584af0d67b59b62` |
| `aether-linux-amd64.deb` | `307b2a9248481b161aba0ba369319b47bd5ec1f40b7b6d914c60ae3811d5c930` |
| `ember-linux-x86_64.tar.gz` | `460cf23290567ac7603176ac18de1470ecbed518c463cdf552552d566333aa3a` |
| `frost-linux-x86_64.tar.gz` | `887c4001d61bf15ccd34bfcd975e4123bca54de99f852ace2aa47e332f61d8e2` |

## Acceptance state

The separately supervised 30-minute E08 soak passed with its exit code and full raw trace retained. Sixteen real PTYs ran, with one continuously producing. Final state returned to two probe threads, four FDs and zero history, frame-retention and input charges. The measured runtime and this Vim9 follow-up share byte-identical runtime and engine production source. The remaining full E08 rounds continue separately.

The earlier staged family record retains its own E02, X11 timing, Wayland composition and package evidence. Full rate-fraction flood coverage, comprehensive case-level execution and physical presentation remain open. [Prior staged family evidence](family-validation-2026-12-01.md)

The follow-up archive SHA-256 is `157373f325d5ea7212f421febffe75a6c388b5bec9c52da4107e35c0f49ad58c`. It includes tested binary identities, package receipts, safe scroll-order diagnostics, the supervised soak samples and test results. [Follow-up verification evidence](evidence/family-vim-scroll-validation-2026-12-01.tar.gz)
