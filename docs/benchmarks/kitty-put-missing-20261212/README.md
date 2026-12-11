Hosted positive image-ID Put now returns Kitty's exact missing-resource ENOENT
response. That result matters to Kitty's actual ImageManager client: its
handle_response method schedules re-transmission for ENOENT, while the previous
EINVAL discarded the placement without scheduling recovery.

The patch uses private EditOutcome/status handling for only a=p lookup absence
or expired raster backing. The public Error enum, raw data, geometry, transport,
quota and delete response policies retain their previous behavior. q=1 still
reports errors; q=2 suppresses them. Existing successful q=1 remains silent.

`provenance.json` records the release marker and exact source hash, native
Kitty 0.51.1 traces, failing Hosted baseline and final actual GTK foreground PTY
captures. Nine in-scope graphics envelopes match byte-for-byte, including max
positive ID, quiet modes and after-uppercase/soft-clear lifecycles. DA model
responses are retained separately. The actual bundled ImageManager method is
also run on the recorded replies with only its resend callback instrumented:
old response schedules zero calls, final/native response one call.

Two focused tests check all feed splits and unchanged frame/error contexts;
an expired-raster unit checks the second missing path. Six prior icat-clear
and three feature-query tests pass, with only four absent-Put expectation
prefixes updated. All 64 graphics tests and strict Clippy pass. No budget or
public/native parser policy changes were made.

`related-delete-research.json` is independent evidence: native successful and
unknown-ID deletions are silent where Hosted currently emits OK at q=0.
That behavior is explicitly excluded from this patch and remains for a separate
continuation. Reference binary and client source pins are in the adjacent
Kitty graphics zlib research receipt. No upstream implementation is included.
