Rejected archive-finisher transport probes
==========================================

No production change adopted. On the then-current ripgrep baseline, replacing the72-byte archive finisher's by-value input/return with an in-place mutable borrow measured+0.66% retained360 and−0.79% history0. Forcing that in-place helper inline removed its separate symbol but measured only+0.71% /−2.06%. All styled projections matched across12 alternating8MiB process-CPU pairs on CPU6, native optimized release. The busy-host small retained differences were not sufficient evidence for adoption.

Source freeze predates the comparator palette helper, bounded lookahead and packed named-span codec. Exact source hashes, both patches and raw times/binary hashes are retained. No broad unit/MSRV/renderer validation was pursued after the negative timing result. Other archive helpers and graphics were untouched.

Extract the source-only baseline archive and apply either patch with `patch -p3`. Build release with native CPU flags; the archived styled adapter links against the resulting rlib. From the repository root run `taskset -c6 python3 PATH/git-ab.py UNUSED BASE_BINARY CANDIDATE_BINARY 8 12 RESULT.json PAYLOAD`; payload is `../grid-shift-specialization-20261212/ripgrep-output.bin.gz`, with digest pinned in JSON. Timing fields contain processCPU ns. Original scratch `/tmp/jterm-capture-inplace-2tuv3r3a`. No binaries or signed-manifest changes.
