# Fresh archive encoding on real Git word-diff

Exact prior complete native ELF SHA256 `4cec39636c5847b6662432dd6a79a893fc8a1eaee57628a263e44b3aaedf6c6c`, bound to `../git-feed-profile-20261211/complete-tip/reference-matrix.json.gz`. Real word-diff PTY input and its source fixture/command are retained in `../git-worddiff-20261212`. No production changes. CPU8,8192 repetitions,440,926,208 input bytes,4096-byte feeds,120×40,grapheme mode on. Both history0 and360 profiles use the established feed-window shim and unmodified ELF. Receipts show exactly two main-executable processCPU clock reads, with profiler start/stop. Projection follows timing; final states and all style/background extras equal the preceding150-repeat comparison for each native configuration.

| Sampled owner | History360 | History0 |
| --- | ---: | ---: |
| Samples |2253|1080|
| Archive policy, cumulative |42.7%|absent|
| Fresh compress_with_content_end, cumulative |37.3%|absent|
| encode_cells_into, cumulative / self |20.4% /8.7%|absent|
| compact_wide::encode, cumulative / self |9.4% /9.2%|absent|
| Template reuse, cumulative |2.9%|absent|
| memcpy, self |13.8%|6.2%|
| History queue retain_latest_line, cumulative |2.5%|absent|
| Short SGR parser, self |7.0%|12.2%|

History360 malloc/free cumulative shares are1.0%/0.4%, and compressed heap_bytes self is0.6%. Cumulative shares nest and must not be summed. Unlike the preceding full Git capture's template validation hotspot, this input spends much more of the sampled feed in fresh archive encoding.

Sampled callgrind arcs attribute208 of310 memcpy samples directly to `encode_cells_into` (~67.1% of memcpy,9.2% of the whole profile). Other immediate callers: slide_up32,write_graphic_with_nonfit_policy30,shift_rows20,compress wrapper5. `memcpy-callers.json` retains the parsed arcs and `history360.callgrind.gz` the full sampled callgraph. These are sampled callchain costs, not actual call counts or byte-volume counters.

The distinct measured next target is therefore fresh row byte encoding/copying and compact-wide encoding, rather than template equality, allocator calls or history queue bookkeeping. This identifies a hypothesis for an isolated optimization experiment; no speedup is claimed. The separately collected profiles are not paired throughput measurements. Row-source tracking is disabled in this adapter, so rowID indexing and post-feed Python comparison are outside this attribution.

Reproduce with the parent archive's validated `feed-window.c` shim and host gperftools library. Set `JTERM_CPU_PROFILE`, `JTERM_CPU_PROFILE_RECEIPT`, `CPUPROFILE_FREQUENCY=1000` and preload the shim plus libprofiler (preserve any existing preload). Invoke the exact ELF as `git-matrix-complete git-output.bin 8192 360` or the zero-history control with last argument0 under `taskset -c 8`. The shim starts/stops only around the two main-executable CPU-clock calls. Symbolize the pinned ELF with google-pprof `--text --cum`, `--text --lines`, and `--callgrind`. The parent profile archive documents the clock filtering and its limits.
