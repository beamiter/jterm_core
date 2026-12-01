# Unified core candidate validation

The first local validation batch pins all seven production Cargo graphs
to core `0ba3707d0a433c3de5e2791ed045c256ae2f65f3`. This core keeps the
bounded GTK search and Frost physical history normalization, and carries
Ember's opt-in width transitions and Aether's clipboard and directory APIs.
The source manifest names immutable Git commits and lockfile hashes. A
local Git cache supplied the unpublished core objects.
[Verified family source manifest](family-candidate-unified-2026-12-01.json)

## Core gates

The independent engine passed 1,143 tests with Rust 1.86 and 1,143 with
stable. The top-level library built with Rust 1.89 and stable. The
serial stable Linux PTY suite passed 194 tests with one ignored.
The matched E05 smoke runs passed in both source orders. The reduced
sample is diagnostic and leaves the formal performance gate open.
[Core build, test and smoke evidence](evidence/p08-unified-core-component-gates-2026-12-01.tar.gz)

## Exact product results

| Product | First-batch source | Optimized build and private package evidence |
| --- | --- | --- |
| Anvil | `207c54c9` | Default build passed. Deterministic tar and installed native search passed at install, upgrade and rollback, totaling 21 controls. [Receipt](evidence/jtc-hist-004-anvil-common-core-0ba3707d-installed-lifecycle-l2-receipt.json) |
| Forge | `82f6dbbb` | Default build passed. Deterministic tar and installed native search passed at install, upgrade and rollback, totaling 21 controls. [Receipt](evidence/jtc-hist-004-forge-common-core-0ba3707d-installed-lifecycle-l2-receipt.json) |
| Ember | `4b2ccf12` | Default and rich opt-in optimized builds, repeatable tar packages, isolated clean installs, upgrade and rollback passed. Installed default X11 combination and both rich renderers passed their scoped controls. The slow process-scan issue below blocks promotion of this source. [Evidence](evidence/p08-ember-unified-release-validation-2026-12-01.tar.gz) |
| Frost | `039cccf7` | Default and opt-in optimized builds ran. The native opt-in physical reflow copied the exact joined grapheme after widening. Sealed color and title replay gates remain open. This build missed the immediate Return under active Pinyin. [Physical reflow receipt](evidence/jtc-uni-002-frost-common-core-039cccf-physical-reflow-l2-receipt.json) |
| Aether | `539e8711` | Optimized desktop and helper, Wayland IME and pane journeys, release Debian package and private installer upgrade and rollback passed. This candidate starts at committed `98ee7b7`. Its source excludes the live checkout's uncommitted work. [Evidence](evidence/p08-aether-unified-release-validation-2026-12-01.tar.gz) |

The Aether builds used Rust and Cargo 1.100 as selected by the exported
frontend. The original outer-directory version capture and the
corrected source-context receipts are retained.

## Promotion gates

The installed Ember X11 journey passed after the driver witnessed one
rendered fzf result and verified actual peer retirement and original
PTY geometry before the next command. A separate deterministic run
proved drain starvation when an empty process scan exceeds the callback
budget. Ember `d144c971` completed the same test in two callbacks with
child exit code 7. The follow-up `30bcf2b8` also checked supported
margin wrapping and unsupported wide-neighbor growth. All five app
grapheme controls passed. The exact package and native results above
belong to this first batch. Updated Ember and Frost sources need their
own optimized builds, installed native tests and package receipts.
[Slow-scan failure](evidence/jtc-res-005-ember-real-slow-scan-before-l1-receipt.json)
[Slow-scan repair](evidence/jtc-res-005-ember-real-slow-scan-fixed-l1-receipt.json)

Public release, wider desktop and physical measurement scopes, and
Frost's sealed replay controls remain open. The native and package
results are specific to the archived environments.

The sealed Frost color and title replay outputs are byte-identical
between pre-integration `eb70e1d4` and candidate `039cccf7`. Both
fail the sealed expectations. The first mismatch comes from new
frame Debug fields. A later mismatch comes from the image observer's
primary-screen filter while the fixture is in the alternate screen.
The sealed fixture bytes are unchanged.
[Read-only replay audit](evidence/p08-frost-sealed-replay-readonly-audit-2026-12-01.json)

## Follow-up source freeze

The next source set preserves the Anvil, Forge and Aether commits
above. Ember `30bcf2b8` includes the bounded drain retry repair.
Its default and opt-in optimized builds reproduced their packages
and passed the private install, upgrade and rollback checks. The
built and freshly installed default executable both retired the
sibling PTY, restored 72×24 on the original shell and returned the
next command and retained clipboard to that shell. At the same
commit, Glow and WGPU passed all six opt-in grapheme cases each.
[Ember follow-up receipt](evidence/jtc-res-005-ember-common-core-30bcf2b8-native-retirement-l1-receipt.json)

Frost `1d11bca0` preserves Escape release through the native X11
composition path and accounts for either order of Escape release
and empty preedit. Its 14 ownership and 19 native Enter component
controls passed. The exact debug binary passed the installed Fcitx
immediate-Return test while Pinyin remained active. Both optimized
profiles passed. The default repeated the literal native IME result
twice and the opt-in passed the same result. The opt-in also passed
physical reflow, the stable-width matrix and the clipboard policy
controls. The default and runtime-unset scalar controls matched.
Both package profiles reproduced independently and passed private
install, upgrade and rollback. Both sealed replay gates still apply.
[Verified follow-up source manifest](family-candidate-unified-follow-up-2026-12-01.json)
[Frost immediate-Return receipt](evidence/jtc-in-002-frost-common-core-1d11bca-immediate-return-l2-receipt.json)
[Optimized Frost IME receipt](evidence/jtc-in-002-frost-common-core-1d11bca-optimized-return-l2-receipt.json)
[Optimized Frost reflow receipt](evidence/jtc-uni-002-frost-common-core-1d11bca-optimized-reflow-l2-receipt.json)

All five applications in the follow-up source set now have optimized
binaries and passing private package lifecycles. This is a local
validation result. Formal performance, desktop coverage and public
promotion remain separate gates.

An independently released Ember search-status correction,
`42457357`, has its own native scan and match-limit receipt.
It is integrated as `42fff687` on top of the verified unified
Ember follow-up. All 29 focused search tests passed. Both optimized
profiles rebuilt, reproduced their packages and passed private
upgrade and rollback. The built default, freshly installed default
and active opt-in each distinguished both search limits on a
50,000-row real PTY and kept the terminal viewport unchanged.
[Exact Ember search-limit release](evidence/hist004-ember-real-scan-and-match-limits-release-2026-12-01.tar.gz)
[Unified Ember search tests](evidence/p08-ember-unified-search-tests-2026-12-01.log.gz)
[Unified Ember native and package receipt](evidence/jtc-hist-004-ember-unified-42fff687-installed-limit-l2-receipt.json)

Aether `dba891bb` extends committed `539e8711` with a bounded
literal search and explicit Older match continuation. Both optimized
binaries and the private Debian package are exact for the same core.
The built and installed WebKit clients repeated the complete native
search coverage. Private upgrade and rollback preserved configuration,
state, both executable identities and terminfo.
[Optimized Aether search and package receipt](evidence/jtc-hist-004-aether-native-optimized-package-l2-receipt.json)

## Unified search and sealed observer candidate

The new source freeze keeps all seven production graphs at
`0ba3707d` and includes optimized Ember `42fff687` and Aether
`dba891bb`, whose private package and installed native search
gates passed (the active opt-in Ember executable also passed
its native search control). Frost `68d8ae97` merges the bounded
Find scope with the repaired sealed observers.
[Verified updated source manifest](family-candidate-unified-search-2026-12-02.json)

The exact combined Frost default suite passed 2,407 tests with
five harness-declared ignores and zero filters. Both full sealed
replays passed. Both optimized profiles rebuilt independently,
reproduced their packages and passed private installation, upgrade
and rollback. Both installed profiles reported a partial window
of 8,192 out of 50,002 rows in literal and regex Find, preserved
reading position while editing the search and navigated on Enter.
An additional default run retired the current match after the same
foreground PTY cleared retained history.
[Combined full default test log](evidence/p08-frost-unified-search-sealed-full-default-2026-12-02.log.gz)
[Installed default receipt](evidence/jtc-hist-004-frost-unified-68d8ae97-installed-default-l2-receipt.json)
[Installed stable-width receipt](evidence/jtc-hist-004-frost-unified-68d8ae97-installed-feature-l2-receipt.json)

The installed Anvil and Forge native pointer routes also verified
the relative and cell behavior. The absolute pixel Y underflow
remains a release gate for this core pin.
[Anvil absolute-pixel evidence](evidence/jtc-in-004-anvil-native-shared-pointer-failed-l2-receipt.json)
[Forge absolute-pixel evidence](evidence/jtc-in-004-forge-native-shared-pointer-failed-l2-receipt.json)

Core `d918dcbe` corrects the affine inversion by keeping the native
event point in double precision through the coordinate transform.
Five focused numeric tests and 57 GTK library tests passed. The
component run preserves genuine fractional positions and measured
viewport clipping. Thirty-five display-dependent tests were ignored.
Optimized Anvil `752114af` on the fixed core passed 17 controls in
each of two fresh private native trials. At scale 1, the true physical
pixel `(32,23)` survived button, wheel and resize. Its staged archive
reproduced and its private upgrade and rollback passed. The equivalent
Forge candidate is tracked separately.
[GTK coordinate correction receipt](evidence/jtc-in-004-shared-gtk-affine-f64-component-l0-receipt.json)
[Installed Anvil native correction](evidence/jtc-in-004-anvil-affine-f64-native-correction-l2-receipt.json)

## Host bundle checks for release candidates

The exact frozen Anvil, Forge and Ember sources passed the host
bundle checks. The frozen Aether manifest still named the earlier
core pin. The provenance-only Aether candidate `3ebf4c3b` aligns
that manifest with the already pinned `0ba3707d` and passes all
34 file checks. Its previously built package belongs to `dba891bb`.

The frozen Frost source had one formatted vendor file whose bytes
differed from the approved hash. Frost `ea999d2` restores the exact
approved file. Follow-up `a8971b92` includes that restoration,
updates its manifest to pin `4989defc`, and passes all 35 host
bundle checks. Its optimized and package tests remain separate.
[Exact preflight and corrected source checks](evidence/p08-host-bundle-source-checks-2026-12-02.json)

Aether `50dfe536` pins the same next core `d918dcbe` in the
session, bridge and desktop graphs. Locked offline Cargo resolved
all three graphs at that exact revision and the bundle check
passed. The optimized desktop and helper built, and the private
install, upgrade and rollback preserved configuration, state and
terminfo. Normalizing the source timestamp reproduced byte-identical
Debian archives while retaining the control and payload contents.
Fresh installations from the original and normalized packages both
passed the six native WebKit history checks.
[Exact next Aether source and dependency checks](evidence/p08-aether-d918-exact-source-graphs-2026-12-02.json)
[Optimized Aether native and package receipt](evidence/jtc-hist-004-aether-precision-d918-installed-l2-receipt.json)

The next core `d918dcbe` also passed all 1,159 independent engine
unit, integration and doc tests with Rust 1.86, zero failures and
zero ignores. Ember `5a2a8b18` resolved the same exact revision in
locked offline Cargo, including its font harness. Its exported
source package verified all 689 core files and its host bundle
check passed.
[Exact engine test log](evidence/p08-d918-core-engine-rust186-2026-12-02.log.gz)
[Exact next Ember source and dependency checks](evidence/p08-ember-d918-exact-source-2026-12-02.json)

## Precision candidate source freeze

The next staged source set resolves all seven production Cargo graphs
to `d918dcbe`. It contains the exact installed Anvil pointer fix,
Frost's explicit in-row growth and selected-head clipboard policy,
and the bounded Ember and Aether search changes. The manifest
records the immutable source and lockfile identities for all five
products. Native and package evidence applies to the exact sources
named by each receipt.
[Verified precision source manifest](family-candidate-precision-2026-12-02.json)

Exact optimized Frost `e7de4e95` reproduced its optional in-row
profile package and passed private upgrade and rollback. The
installed growth, stable-width and runtime-unset controls passed
27 copy and span checks and 36 literal cursor reports. A separate
native test widened real history from 38 to 65 columns and copied
the exact expanded head and its successor. Placement immediately
after pending soft wrap still needs its own correction.
[Optimized Frost profile and package](evidence/jtc-uni-003-frost-inrow-d918-release-l2-receipt.json)
[Retained copy after widening](evidence/jtc-uni-003-frost-d918-native-physical-wrap-second-l2-receipt.json)
[First wrapped head](evidence/jtc-uni-003-frost-d918-native-physical-wrap-first-l2-receipt.json)

Exact optimized Forge `c83becd9` reproduced its portable bundle
and preserved configuration through private installation, upgrade
and rollback. Both its installed native lanes passed 17 cases
with independently fixed expected coordinates. Under the same
fixture the older frozen package failed two absolute Y cases.
The precision build returned physical pixel `(32,23)` before
and after native resize.
[Installed Forge native correction](evidence/jtc-in-004-forge-affine-f64-native-correction-l2-receipt.json)
