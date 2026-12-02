# December 2 shared core candidate

Core `58843a094fb43c0c5ff322f5d01433280a646cfd` combines the guarded GTK presentation and Frost Unicode changes with the upstream Aether working-directory and clipboard transport. The `jterm_gtk_view` tree is identical to `486e634`. The immutable source manifest verifies seven production lockfiles across all five products with an empty core-mismatch set. Both GTK helper graphs independently resolved the same core.
[Verified family source and lock manifest](family-candidate-58843a0-2026-12-02.json)

The exact engine passed 1,197 tests on Rust 1.86. The Linux PTY runtime passed 202 unit checks and four integration checks on Rust 1.89, including the separately enabled terminfo check. The root session actor also passed its Rust 1.89 check.
[Core build and test evidence](evidence/family-58843a0-core-msrv-and-linux-pty-2026-12-02.tar.gz)

| Product | Candidate | Verification at this revision |
| --- | --- | --- |
| Anvil | `18fa8f03` | Locked desktop and helper graphs, host and process bundles, shared source export, Nix source hash and byte-identical Flatpak source regeneration. Optimized installation, conceal pixels, clipboard and all 17 ordinary native controls passed. |
| Forge | `bd31573b` | Locked desktop and helper graphs, host and process bundles, shared source export, Nix source hash and byte-identical Flatpak source regeneration. Optimized installation, conceal pixels, clipboard and all 17 ordinary native controls passed. |
| Ember | `21aba881` | Default and `native-rich-pango` test targets compile with locked dependencies. Ten focused input-owner checks pass, including the first ordinary Enter after typing resumes. The host bundle and shared source export pass. |
| Frost | `a4b1331e` | Default and `native-grapheme-stable` test targets compile with locked dependencies. All 33 focused checks pass across placement, original-text copy and startup. One check verifies that the released contraction route restores the original styled tail. The 35-file host bundle and shared source export pass. |
| Aether | `30700ab9` | Locked desktop, bridge and session graphs and all 34 host bundle files pass. This candidate keeps the newer committed workspace base and ports the ordinary IME request-order fix. |

[Native frontend graphs, Flatpak regeneration and component checks](evidence/family-58843a0-native-source-preflight-2026-12-02.tar.gz)
[Aether exact graph and host bundle preflight](evidence/aether-30700-release-preflight-receipt.json)

Complete installed-package, performance and release checks are still pending for the full five-product cut.

## Installed Frost on core `58843a0`

The exact optimized Frost `a4b1331e` package passed six physical wrap scenarios, the runtime-unset legacy control and two contraction journeys on private X11. Native clipboard checks matched the original cluster bytes, and the contraction route restored the styled tail. Two independent twelve-member packages were byte-identical. Private installation, upgrade and rollback kept the configuration and state. The installed package and raw results are archived with their checksums.
[Frost installed wrap and contraction receipt](evidence/jtc-uni-003-frost-58843a0-installed-combined-l2-receipt.json)

The same installed package passed two ordinary Wayland compositions across a native pane switch at software scales 1 and 1.5. The two foreground PTYs received `你za` and `你qb` respectively. Both preedits stayed out of the PTY. The provided caret rectangle matched the painted marker at scale 1 and was within 0.5 device pixels at 1.5.
[Frost installed ordinary Wayland receipt](evidence/jtc-in-003-frost-58843a0-normal-wayland-l2-receipt.json)

With the runtime grapheme profile unset, the installed package found text in a 12,001-row archive while the original PTY continued output and status replies. A second PTY received the exact 2,048-byte bracketed paste. Each of 100 native creates and closes restored the original descriptor pair. The original PTY remained interactive and its final close released those descriptors.
[Frost installed concurrent pressure and PTY lifetime receipt](evidence/jtc-res-006-frost-58843-native-pressure-100-l2-receipt.json)

In a separate package rehearsal, installed Frost `1cb4831d` saved two tabs with distinct working directories and the second tab active. Installing `a4b1331e` restored both directories in fresh foreground shells and selected the second tab. The rollback to `1cb4831d` restored the same layout with another fresh set of shells. All three instances closed normally. The configuration and application-generated snapshot were byte-identical across the sequence.
[Frost installed cross-version session restore receipt](evidence/p08-frost-58843-installed-session-restore-receipt.json)

## Installed GTK tests

On core `58843a0`, exact optimized Anvil `18fa8f03` and Forge `bd31573b` reproduced their packages and passed private installation, upgrade and rollback. Each installed binary matched all 5,670 reference pixels and copied the exact hidden text with zero PTY input. Both passed all 17 normal native controls on the first run. Optimized installed latency trials remain pending.
[Anvil installed receipt on `58843a0`](evidence/jtc-res-006-anvil-5884-installed-l1-receipt.json)
[Forge installed receipt on `58843a0`](evidence/jtc-res-006-forge-5884-installed-l1-receipt.json)

On core `486e634`, private installs of optimized Anvil `3ef88d21` and Forge `8bd38f95` passed the mixed-row conceal pixel controls and preserved hidden text when copied through the native clipboard. Package reproduction, upgrade and rollback passed for both. Each product passed all 17 ordinary native pointer and clipboard checks. The initial fixture runs remain archived. Anvil's rerun uses ordinary drag to select the intended range. Forge's rerun uses the independently painted first-cell origin to account for window decorations.
[Anvil installed receipt on `486e634`](evidence/jtc-res-006-anvil-486e-installed-l1-receipt.json)
[Forge installed receipt on `486e634`](evidence/jtc-res-006-forge-486e-installed-l1-receipt.json)

The four matched Xvfb trials each verified 12 mixed updates, 168,000 exact pixels against the independent space reference and 62,427 PTY output bytes. Each trial admitted three ordinary keys and produced 19 paint-preparation samples with a median in the 4–8 ms bucket. All 76 frames reported unavailable presentation feedback. Formal repeated performance trials remain pending.
[Anvil matched software timing and correctness receipt](evidence/jtc-res-006-anvil-matched-mixed-software-l1-receipt.json)
[Forge matched software timing and correctness receipt](evidence/jtc-res-006-forge-matched-mixed-software-l1-receipt.json)

In private software Wayland, the unchanged Forge `bd31573b` installation associated three ordinary key admissions with their foreground PTY replies, prepared GDK frames, uniquely decoded submitted pixels and compositor presentation outcomes. Admission to software presentation took 23.206, 14.908 and 5.844 ms within the single monotonic clock. The compositor reported zero hardware flags and zero refresh duration. Independent checks rejected changed pixels, a missing marker and a changed feedback time. Physical output and optical measurements remain pending.
[Forge installed software Wayland presentation evidence](evidence/e03-forge-588-installed-readonly-software-feedback-2026-12-02.tar.gz)

## Native Aether WebView cache on core `4905f359`

The Aether `cf02e6ad` source passed 670 frontend tests. Its optimized application exercised the embedded WebKit cache through real foreground PTY image uploads. The 65th small image kept the cache at 64 entries. Sustained small-image replacement reached 65 evictions and 65 Canvas resets. Supported chunked uploads of large images exercised the 32 MiB charge limit with 15 large entries and 31,461,120 charged bytes. Replacing them with fresh small images released all 31,461,120 bytes of their logical charge. With diagnostics off, ordinary image display and clear still worked. Process rendering memory remains a separate measurement.
[Direct native cache receipt](evidence/jtc-res-006-aether-direct-native-cache-caps-l2-receipt.json)

A separate monolithic large-image transfer missed its expected acknowledgement before the fixture sampled cache or paint state. Its raw result is retained with the successful chunked transfer.
[Monolithic transfer acknowledgement result](evidence/jtc-res-006-aether-monolithic-large-ack-failed-l2-receipt.json)

Follow-up Aether `f66f8001` ports the default-off diagnostics onto the `30700ab9` release source. Its three production manifests and three lockfiles are byte-identical to that frozen candidate. It passed 671 frontend checks and has its own optimized and installed test gates.
[Shared-core Aether diagnostic port and frontend results](evidence/aether-f66f800-shared-core-cache-frontend-checks-2026-12-02.tar.gz)

The exact `f66f8001` desktop and matching helper completed locked offline optimized builds on `58843a0`. The desktop embeds the checked frontend bundle. The two earlier guarded stops are retained with the successful sequential build.
[Aether optimized desktop build and capacity attempts](evidence/p08-aether-f66f800-optimized-desktop-build-2026-12-02.tar.gz)
[Aether matching optimized helper build](evidence/p08-aether-f66f800-matched-helper-build-2026-12-02.tar.gz)

The official Tauri Debian producer accepted both prebuilt executables and produced two byte-identical normalized packages. The private Debian extraction and the standard user installer both passed the `db476db8` → `f66f8001` → `db476db8` rehearsal with identical preference bytes. From the extracted package, eight local PTYs restored their own working directories and nested layout with newly created shells. The mixed workspace restored one fresh local shell and reattached both surviving SSH owners after the user selected Restore. A second run left one private remote unavailable, retained the saved checkpoint and kept the surviving SSH owner.
[Official Debian payload, installer and three native restart checks](evidence/p08-aether-f66f800-official-deb-and-native-restore-receipt.json)

That same package passed 420 literal image acknowledgement and cursor controls. Small images reached the 64-entry limit. Chunked large images exercised the 32 MiB byte limit. Replacing the large images released 31,461,120 bytes of their logical charge. The final diagnostic snapshot recorded 145 evictions and 145 Canvas resets. Snapshots stayed disabled by default and ordinary image paint and clear worked with diagnostics off.
[Aether installed native raster cache receipt on `58843a0`](evidence/jtc-res-006-aether-native-cache-f66f800-core58843-l2-receipt.json)

## Ember input diagnostics

Ember `215ec554`, based on the frozen `21aba881` candidate, changes two opt-in input-method debug messages to report UTF-8 byte counts. The probe compiled the application macro and the exact changed logging calls. It recorded 21 bytes for each mixed-script witness when debug logging was enabled. The default debug invocation and the optimized invocation emitted no messages.
[Ember IME diagnostic component checks](evidence/ember-215ec55-ime-diagnostic-component-2026-12-02.tar.gz)

The earlier `21aba881` optimized build stopped at its shared-memory capacity guard during dependency compilation. Its partial target and build output were retained for a sequential run.
[Ember interrupted build attempt](evidence/ember21-default-capacity-attempt-2026-12-02.tar.gz)

Ember follow-up `2377fc10` reads the existing Fontdue and optional Pango process ledgers from the F12 diagnostics panel. The new rows show current, peak and capacity for each retained cache. The default and rich-feature component tests exercised the exact panel rows and production budget types through admission, refusal and release. The native diagnostic workload on this follow-up remains pending.
[Ember renderer cache diagnostic component checks](evidence/ember-2377fc1-renderer-cache-charge-component-2026-12-02.tar.gz)

## Five-product `master` promotion on core `58843a0`

All five product `master` branches are now aligned on shared core `58843a094fb43c0c5ff322f5d01433280a646cfd` with verified production lockfiles and host bundles, preserving prior local `master` fixes:

| Product | Promoted `master` | Verification in this promotion pass |
| --- | --- | --- |
| Anvil | `18fa8f03` | Fast-forward to verified `58843a0` candidate (includes native wheel modifier fix); 41-file host bundle verified. |
| Forge | `bd31573b` | Fast-forward to verified `58843a0` candidate (includes native wheel modifier fixes); 41-file host bundle verified. |
| Ember | `1e28d944` | Promoted `2377fc10` (`58843a0` + byte-count IME debug logs + F12 Fontdue/Pango cache ledgers) with local mouse edge-coordinate (`d73f5c5`) and single-cell drag (`1e28d94`) fixes; 35-file host bundle verified; 2,550 binary tests and 20/20 `native-rich-pango` focused checks (Fontdue/Pango cache, IME owner/Enter, mouse edge, single-cell drag) passed. |
| Frost | `c445f8f1` | Promoted verified `a4b1331e` with local mouse callback identity fence (`c6c0e86`), stale-callback gesture preservation (`93f6b40`) and empty-preedit Return guard (`c445f8f`, retaining both Escape-release and printable-text release); 35-file host bundle verified; 20/20 default and 27/27 `native-grapheme-stable` focused checks passed. |
| Aether | `455b6fb3` | Rebased `58843a0` core pin (`732392f`), IME geometry request-order fence (`006e0fd`) and opt-in WebView raster cache diagnostics (`455b6fb`) onto `01c0cfe`; 34-file host bundle verified; 705/705 frontend JS tests, 11/11 `session` and 176/176 `bridge` (plus `local_files`) Rust tests passed. |

`scripts/terminal-plan-catalog.py --verify-sources ..` passed across all five promoted `master` revisions and seven production lockfiles.

## Promotion gates

The [case ledger](case-progress-2026-12-01.json) continues to count 28 completed Appendix A cases. `JTC-IN-003` needs the remaining native ownership and physical display coverage. `JTC-RES-006` needs the remaining process rendering-cache accounting and combined pressure qualification. Exact package and installed checks belong to their own product and core revisions. Publication is a subsequent release gate.
