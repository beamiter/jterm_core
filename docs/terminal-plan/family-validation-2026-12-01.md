# December 1 family validation

The staged Linux family uses shared core `b6838ae6baeb93700ba21f58455ef8c813328ec0`. All seven Cargo production graphs resolve that exact Git revision. The native evidence and package rehearsal use the frontend commits in the table. GitHub Git Data API updates advanced each `master` to its verified candidate without a forced update. [Source and dependency manifest](family-candidate-2026-12-01.json)

| Product | Master commit | Native evidence |
| --- | --- | --- |
| Anvil | `fd8dc522caee1e41a88a6a862eb818687c6aeb69` | 12 X11 cells across Block, Chat and Unified at four GTK font DPI settings. Real keystrokes produced exact Chinese PTY bytes and DSR replies. |
| Forge | `bec2fa44191d2f8da10c436238ccaec92f19a4d1` | 12 X11 cells across the same three modes and four font DPI settings, with exact PTY bytes and DSR replies. |
| Ember | `585e82d77f26c055b53427463cb5c5be365483c0` | X11 workspace, mode changes, independent split PTY and clipboard checks passed. The focused real Vim completion journey verifies that the closed history picker now preserves native navigation keys. |
| Frost | `bda9aceca6322554ae9ebcd4810abbef60d459eb` | X11 and Wayland GL desktop flows passed across Normal, Block and Chat. The full X11 native Vim9 buffer journey passed. |
| Aether | `6b287b3ca2ffd685ada14498c0042fe1241cf732` | Six X11 TUI cases, Channel and polling recovery, history reflow and image pixels passed. Wayland terminal and Vim9 composition, restart and recovery passed. The exact helper survived a real localhost OpenSSH cut and reconnected to the same shell. |

Aether's `master` advanced independently during qualification. The final candidate includes the upstream file-preview test. Its production executables and package were rebuilt and the native, SSH and package gates were rerun.

The Ember history picker had consumed Ctrl+N, Ctrl+P, PageUp, PageDown, Ctrl+Home and Ctrl+End when closed. The failure reproduced with an X11 key event present and no corresponding PTY write. The fix preserves ordinary navigation and keeps the picker-owned Enter latch. The regression runs with a real Vim completion menu. The desktop OCR observer uses the same immutable screenshot to resolve the exact missing labels, with matching hashes and unchanged ownership checks.

## Packages and recovery

All five exact Linux packages passed isolated install, upgrade and rollback checks. Anvil and Forge repeated their package builds with identical digests and retained user configuration. Their shared core Nix source hash is `sha256-MCNWAqbpekaNfvV2ldoozPScF1vij03pcLlyKWxI+Mw=`. Aether's private dpkg root verified binaries, installed terminfo and workspace schema recovery. Ember and Frost exercised their real installer in an isolated home.

| Package | SHA-256 |
| --- | --- |
| `aether-linux-amd64.deb` | `91362b4bfbb9b4f2dde68e7c251c4e670e3e5dac60181cbe0b99f3b7495390db` |
| `anvil-linux-x86_64.tar.gz` | `8559eabf641f783c6d0caebc6d2711caa769863c976de31a286650b88cdab3d6` |
| `ember-linux-x86_64.tar.gz` | `97c87bf5c7bb03484a680818d0e799c97623304ec8e9948a5d8de4ebc7f95b89` |
| `forge-linux-x86_64.tar.gz` | `aa7302f522f7bfe4716b2361163a98dab9f6c9a7dfae9d3830546c072d6e8d8c` |
| `frost-linux-x86_64.tar.gz` | `ad90d0f5d74fba95c2f9dafcb1faaff76f749af93345014c3e0f9dd83de51f16` |

## Measured scope and remaining gates

The shared core passed nine exact engine acceptance probes. The Aether PTY roundtrip experiment completed ten matched pairs of 1,000 samples at 120×40. Its median of per-trial p95 values was 3.746 ms at the baseline and 3.133 ms at the candidate. The software X11 root readback at the same grid measured p95 14.789 to 14.521 ms in Anvil, 14.414 to 14.455 ms in Forge, and 47.392 to 46.076 ms in Aether. These runs were on a shared host. Actual display presentation and optical measurements have separate gates.

Frost's default Vulkan Wayland attempt failed while creating the surface in the local software GPU driver. Its explicit Wayland GL run passed. The complete Ember fractional-wheel check remains open after timing-sensitive observations on the software renderer. The tested Wayland, IME, scaling and application journeys have separate receipts for each product. Full Appendix A coverage, additional high-refresh presentation evidence and the long resource and flooding rounds remain under validation.

The evidence archive SHA-256 is `69757d6d937dd1821356d7009bc21eb21b0eb2a7c7a26242ba3a30331416a66f`. Its internal checksum list covers the individual observations and raw samples. [Native, package and measured evidence](evidence/family-native-and-packages-2026-12-01.tar.gz)

## Supplemental Wayland and timing observations

Anvil and Forge passed the ordinary shared terminal, accessible preedit, exact PTY commit, pointer copy, clipboard paste and new-pane focus transfer on a private Wayland compositor at scales 1 and 2. Both passed native Vim9 composition and file save. Their scale-1 full-screen application suite covered Vim, Neovim, less, htop and nested tmux detach and reattach.

Ember passed Wayland Block and Chat composition with zero preedit bytes and one Chinese commit. Its pending composition was retired across both live product-mode transitions. Frost passed exact UTF-8 composition in Block and Chat and a session-switch challenge on two independent PTYs. These runs used the compositor input-method protocol and an explicit software GL renderer.

Aether passed native Vim9 composition and same-process recovery at Wayland scales 1, 1.25, 1.5 and 2. The 1.25 run extends the test harness' allowed scale values. A separate native terminal run used ordinary OpenSSH with strict host-key checking to a localhost test SSH server. It observed exact Chinese input, disabled echo, a DSR reply and a compatible installed terminfo entry. A real fzf interaction returned the exact UTF-8 selection.

The GTK adapter captured two nonzero GDK presentation samples on each private headless Wayland output configured at 60, 120 and 144 Hz. This verifies feedback plumbing and refresh modes at component scope. Each capture carries a frame counter and concrete VT revision. The sample count provides a functional check of feedback availability.

E02 now includes 100,000 valid native PTY DSR samples. Each product ran ten baseline and ten candidate trials of 1,000 samples at a real 120×40 grid. Three Anvil collector attempts observed partial JSON while the writer was busy. Their completed raw files contain all 1,000 valid samples and the original collector statuses remain available. The table shows the median per-trial p95 on the shared test host.

| Product | Baseline p95 | Candidate p95 |
| --- | ---: | ---: |
| Anvil | 1.606 ms | 2.222 ms |
| Forge | 1.826 ms | 1.993 ms |
| Aether | 3.746 ms | 3.133 ms |
| Ember | 54.279 ms | 61.147 ms |
| Frost | 47.247 ms | 39.633 ms |

Ember had higher sampled CPU and barrier latency in this run. Load conditions and rendering costs remain under comparison. DSR measurements cover the terminal's response to a child PTY and carry host executable and raw timing identities.

The archive SHA-256 is `2a7482d7e2e5c42963ee82d363fd68e0ddb09c787169487bc6cf41038f00b5d6`. [Supplemental Wayland and timing observations, binary identities and raw samples](evidence/native-validation-supplement-2026-12-01.tar.gz)
