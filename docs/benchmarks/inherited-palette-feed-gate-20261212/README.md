# Inherited-palette feed gate

The panel uses the exact inherited-palette source, SHA `36171075851c1de1cbc13eff76795132b9f4319e2710f5c9b3b8a5425dbe92de`,
and its ordinary release binary, SHA `73001badb0eb26c2f4eee2cf34ac5704f9afae2e305ca1222278deb4cabd96a6`.
The preceding binary has SHA `8a43c143446e7dd1fb89ebcae08959e4e1edca104965b830b6f8055ea21ec17a`.
The assayed binaries were copied and verified against their frozen build
identities before timing. [Release provenance](provenance.json)

The panel replays actual jq, primary and second Git, word-diff, ripgrep and
cargo-tree captures with history disabled and with 360 saved rows. All
three arms produce the same complete terminal, history and style projection.
Each ordinary release panel uses twelve rotated trials of about 8 MiB per
sample at 120×40 in 4,096-byte chunks. Timings cover feed process CPU time on
P-core 8 and E-core 18.

## Confirmed release measurements

With history disabled, the preceding-to-final jq comparison measures a
paired decline of 4.68% on P-core 8 and 3.44% on E-core 18. Median P-core
rates are 218.50 and 208.39 MiB per CPU second. E-core rates are 131.85 and
126.91. With history retained, the medians increase from 107.67 to 146.74
on P-core 8 and from 71.43 to 91.96 on E-core 18.

A separate ordinary E-core 18 primary-Git retained comparison gives about
−12.3% initially. A focused repeat of 24 alternating 16 MiB pairs confirms
−12.15% with exact styled projections. On P-core 8 the corresponding
medians are 224.19 and 224.63 MiB per CPU second. The raw arrays preserve
these separate CPU and build scopes.

## Feed specialization probe

The candidate selects inherited-entry eligibility once per feed. The
external history-limit setter defines whether the const-generic dispatcher
compiles the inherited entry into the current feed. The history-enabled
instance retains the existing runtime guards. Palette parsing, scroll
batching, grid and graphics code use their original paths.

| Candidate versus final | P-core 8 | E-core 18 |
| --- | ---: | ---: |
| Actual jq, history disabled | +0.86% | +1.11% |
| Actual jq, 360 rows | +0.49% | +3.02% |
| Primary Git, 360 rows | −2.51% | +11.15% |
| Second Git, 360 rows | −1.61% | +11.66% |
| Word-diff, 360 rows | −2.22% | See raw receipt |
| Cargo tree, 360 rows | −1.70% | +6.17% |

The probe recovers about 1% on no-history jq, with declines in the P-core
retained controls. The release keeps the existing dispatch gate. The typed
oracle changes history limits between feeds and compares cells, history,
pen, REP and ordered replies through UTF-8 carry, RIS and command
observation. The oracle and 16 selected palette tests pass.

Extract `base-engine.tar.gz`, apply `rejected.patch` and build the candidate
with ordinary release flags in an independent target directory. Link
`adapter.rs` against the respective engine rlib and extract `fixtures.zip`.

```sh
python3 replay.py --baseline BASELINE --candidate CANDIDATE --fixtures FIXTURE_DIRECTORY \
  --cpu 18 --mib 8 --trials 12 --output fresh.json.gz
```

The reproduction command measures pairs. The original actual-capture panel
rotates three images, and the focused primary-Git retained repeat uses 24
pairs at 16 MiB. Source and binary identities are pinned in provenance.
