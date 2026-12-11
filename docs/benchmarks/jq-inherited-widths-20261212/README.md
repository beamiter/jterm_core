# Inherited jq rows at 80 and 160 columns

Independent ordinary-release check of the exact inherited-engine snapshot against direct-history-viewport final. The actual jq payload is unchanged from jq-pty-comparator-20261212; the terminal is deliberately replayed at two additional widths rather than recapturing jq at another width. No shared production source changes.

| CPU | Columns | History disabled | 360 saved rows |
| --- | ---: | ---: | ---: |
| P6 | 80 | -1.75% | +31.00% |
| P6 | 160 | -3.13% | +29.94% |
| E20 | 80 | -0.83% | +29.11% |
| E20 | 160 | -2.48% | +25.88% |

Each point uses twelve alternating pairs, 29 payload copies (8,428,502 bytes), process CPU time and 40 live rows. Both snapshots end with exactly 0 or 360 saved rows as requested. All complete output rows, every nonblank column observation, styles/backgrounds and cursor/pending-wrap state compare equal in every pair. Positive percentages mean greater throughput. These checks validate the inherited source at these widths; they do not include any later Kitty changes or peer measurements.

The adapter changes only the terminal column constant and the corresponding metadata declaration. The existing full-state parser is privately specialized to assert that same column count and validate column observations against it. Initial diagnostic runs used the old hardcoded 120 metadata and could not validate 160 columns; those aborted trials are excluded from final raw JSON. Corrected final trials assert actual 80/160 metadata.

Source/archive and binary SHA256 receipts are in provenance.json; no binaries or duplicated engine tarballs are checked in. Frozen scratch remains `/tmp/jterm-jq-width-ufeoyiir`. Build with ordinary optimized release flags, then link the included fixed-width adapters to each rlib. run.py retains the local marker path and extracts the shared parser with only its width assertions changed. The original payload is in the sibling jq-pty-comparator capture zip.
