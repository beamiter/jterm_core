# Native task handoff evidence

`rust-receiver.py` drives the local Ember/Frost receiver.
`verify-two-device-approval.py` verifies a retained Aether/Forge two-device
acceptance archive offline.

```sh
python3 tests/terminal-family/native-task-handoff/verify-two-device-approval.py /path/to/archive
```

For a trusted retained snapshot, obtain its manifest digest separately and add
`--manifest-sha256 FULL_SHA256`. The December 4 two-device acceptance manifest
has SHA-256 `4d74d78cbe0bb432beb676a0ef2fa50aa15184419778e9775ac2d54e2f380629`.
The default checks the archive's internal integrity and consistency. Supply a
trusted digest to bind the check to an independently identified snapshot.

The verifier checks complete artifact SHA coverage, safe relative references,
duplicate JSON keys, distinct machine/boot identities against the read-only SSH
receipt, running receiver executable identity, host snapshots before/during/after
the visit, unchanged pending approval, competing controller refusal and a
subsequent task-bound control token. It correlates the original Provider launch
with the official continuation identity, one recorded launch, one decline and
one follow-up, and compares the official result with its raw log. It also checks
recorded native approval and close controls, referenced local and remote PNG
files, normal receiver exit and the independent cleanup receipt. File reads
resolve inside the provided archive.

The acceptance scope is recorded private X11 GUI evidence from the scoped
Codex fixture. Approval counts come from the official fixture result and log.
Window evidence is checked through relative image paths and file hashes.

The archive layout is the retained `two-device-pending-approval-20261204` format:
`artifact-sha256.json`, raw `receiver/report.json` and UI artifacts,
`official-result.json`, `official-attempt4.log`, `final-receipt.json`,
`cleanup-verification.json`, `second-device-readonly-20261204.json`, and
`local-window-evidence.json` with its relative image references. It may be moved
to any directory without changing embedded runtime paths.

Run the mutation checks against an actual archive:

```sh
python3 tests/terminal-family/native-task-handoff/test-verify-two-device-approval.py /path/to/archive
```

These copy evidence into temporary directories and reject changed bytes,
manifest tampering, unsafe/missing references, duplicate keys, changed pending
approval, same-machine identity, replaced Provider, missing release token,
accepted competing controller, duplicate follow-up and an absolute image
reference. Semantic mutations re-seal the changed file hash in the temporary
copy and exercise cross-receipt checks.
