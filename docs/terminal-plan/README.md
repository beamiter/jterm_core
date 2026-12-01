# Terminal core implementation and acceptance

This directory tracks `jterm_core_detailed_plan_20261130.pdf`. The plan file's digest and recorded source references are in [capabilities.json](capabilities.json). The December 2 source inventory follows the frozen `58843a0` candidate. Every inventory row names an immutable revision. The family lock verifier resolves the manifest and lockfile at that revision.

```sh
python3 scripts/terminal-plan-catalog.py --verify-sources ..
python3 scripts/terminal-plan-catalog.py --format markdown
```

Python 3.11 or later is required. Supply the directory containing the six sibling Git checkouts to verify source anchors and production dependency identities. The two inputs are [capabilities.json](capabilities.json) and the [30 Appendix A cases](acceptance-cases.json). The [December 1 execution record](execution-2026-12-01.md) links the component trials. The [provider-sync family validation record](family-provider-sync-validation-2026-12-01.md) identifies the five-product cut. The later [GTK reader handoff cut](family-gtk-reader-handoff-2026-12-01.md) records the released Anvil and Forge revisions, packages and native checks. The [30-case completion audit](case-progress-2026-12-01.json) records each case's observed execution and open evidence. The source inventory contains engine implementation state and frontend enablement. Native and package acceptance are tracked separately. The [November 26 family release](../architecture/family-release-2026-11-26.json) retains its own source and receipt identities.

The [unified candidate record](family-unified-validation-2026-12-01.md) tracks prior product results. The [December 2 shared-core candidate](family-58843a0-validation-2026-12-02.md) names the latest local source freeze, exact product results and open promotion gates.

## Production ownership

| Lane | VT and presentation | PTY authority and effect routing |
| --- | --- | --- |
| Anvil and Forge shared GTK route | Hosted `Terminal` and `VtState`. GTK projects live or historical frames through `jterm_gtk_view`. | `RuntimeShell` and its owned PTY drive path handle ordered input and terminal replies. The GTK pane owns platform input, display and clipboard policy. An idle or detached observer has read-only access. |
| Ember | Shared `NativeTerminal::feed_ember` with Ember profile. The egui adapter projects native grid, history and overlays. | Native session owns write admission and wait. The Ember owner applies ordered engine effects, including query replies and host metadata. |
| Frost | Shared `NativeTerminal::feed_frost` with FrostLegacy profile. The Iced adapter projects native grid, history and overlays. | Native session owns write admission and wait. The Frost owner applies ordered engine effects and retains its history and presentation policy. |
| Aether local | Hosted VT and exact-base frames. Tauri Channel publishes to the WebView canvas. | Local session owns the PTY and replies. The Channel consumer acknowledges frame acceptance. |
| Aether SSH helper | Hosted VT runs on the remote helper. Relay polling carries frame, epoch, resize and recovery information. | The helper owns the remote PTY and replies. Each attachment owns only its current authorized input route. |
| Ordinary OpenSSH | The selected terminal's local VT owner processes output from the ssh client. | Local PTY launches the ssh client. Remote application input and echo travel through OpenSSH. |
| Workspace remote observation | The Workspace client observes a named remote host and task. | Authentication and task identity come from the Workspace link. Observation does not own the remote PTY. |

The engine defines VT, histories, input encoding and immutable projections. The runtime owns PTY I/O, bounded queues and exit. The protocol crate validates wire frames and identities. Product persistence, permission and Vim9 editor integration live above those layers. See [profile policies](profiles.md) for compatibility details.

## Record a case execution

Append an independent receipt for each case, level, product, profile and platform. Run `python3 scripts/terminal-plan-catalog.py --receipt PATH --verify-artifacts docs/terminal-plan` to check its structure and hash the raw artifacts. Use an execution ID unique across reruns. Record the reason and whether the case is release-required when its state is `blocked`, `skipped` or `not_run`.

A passed or failed receipt needs its exact core commit, lockfile hash, harness hash, binary hash, command, expected and actual result, environment, configuration, inputs and SHA-256 of each raw artifact. Native and application results also name the frontend commit and display configuration. Use separate receipts for component tests, native journeys and package operations. The original benchmark, log or screenshot remains the evidence.

Use the [engine acceptance harness](../../tests/terminal-family/README.md), [xterm differential corpus](../../tests/terminal-family/differential/README.md) and [performance tools](../../scripts/terminal-performance/README.md) where their execution scope matches the case. The current entry points for product workflows and packaging are listed in the generated capability table.

## GTK runtime timing

Set `JTERM_GTK_TIMING=1` before starting Anvil or Forge on the shared GTK route. Each released owner emits a bounded `JTERM_GTK_TIMING` JSON record on stderr. Retain stderr with the binary digest, display details and workload. The record separates worker lock wait and hold, PTY drive, snapshot capture, view preparation and GDK software presentation feedback. GDK samples require completed timings and nonzero feedback. Missing feedback is counted, and the software measurements do not report input-to-photon latency.

GTK uses half the monitor-reported refresh period to decide whether to replace a pending viewport with a newer snapshot. It refreshes the value when mapping and after normal paints. When the monitor cannot report its rate, the budget is 8 ms. Timing does not schedule extra GTK frames.
