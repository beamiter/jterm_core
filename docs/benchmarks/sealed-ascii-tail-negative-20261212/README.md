# ASCII tail closure probes

Both prototypes use the inherited-palette-jq release, source SHA
`36171075851c1de1cbc13eff76795132b9f4319e2710f5c9b3b8a5425dbe92de`.
They retain its replay suffix proof, viewport reader and archive codecs.

The changing Unicode workload ends each hard line with a digit. A trailing
digit can form a keycap until a following control closes the grapheme. The
probes omit the provisional checkpoint when the same operation also consumes
a complete CRLF or SGR reset and clears REP.

The first version checks the final fitting literal ASCII fragment in the
UTF-8 dispatcher and uses the existing left grapheme-boundary guard. Its
geometry admits the normal charset and a fitting row at the current cursor.
The second version extends the established wide-plus-ASCII path over its
final keycap base and consumes the closing control with that write.

| Variant and CPU | Changing plain | Changing styled | Mixed emoji | Repeated styled | CJK |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sealed E20 | −6.00% | −14.37% | −2.90% | −2.99% | −2.42% |
| Sealed P6 | +8.58% | −2.58% | +0.63% | −1.87% | −3.88% |
| Fused E30 | +0.58% | −11.08% | −5.30% | +0.07% | −0.77% |
| Fused P6 | +13.21% | −1.63% | −0.29% | +0.02% | −1.00% |

Each panel uses twelve alternating native pairs of at least 16 MiB and
matches the full styled projection. The generic version changes E-core 30
primary Git by +0.72% with history disabled and −1.97% with 360 saved rows.
The fused version changes E-core 20 primary Git by −1.15% and −6.28% in
separate 8 MiB pairs. The release retains the existing ASCII closure path.

Both versions pass 701 engine unit tests. The fused version also passes an
all-split scalar oracle with widths 8, 12 and 120, small live and history
windows, DECSLRM, IRM, color and underline, charset changes, disabled
grapheme clustering, autowrap off, Prepend, selectors after reset and REP.
Every chunk checks replies, limits, frame, retained charge and depth,
parser/repeat state and the last printed character.

The native fused ELF's UTF-8 dispatcher grows from `0x1680` to `0x1841`
bytes. Its wide-plus-ASCII helper grows from `0x4dd` to `0x501`. The
following-narrow helper relocates at the same `0x8e0`-byte size. The raw
codegen and timing receipts record those source-build differences.

To reproduce, extract the sibling inherited-palette-jq engine, apply one
patch and compile the supplied adapter with the recorded native optimized
flags. The runners preserve the original CPU settings and scratch paths.
[Build provenance](provenance.json)
