# Hosted Kitty graphics feature queries

Hosted inline graphics implements Kitty's metadata-only `e` feature query.
Clients receive an implemented subset of the requested options, with `OK` and
unrecognized fields omitted. Queries operate on the control metadata and
return before upload assembly, preserving pending transfers and raster data.

| Requested action | Advertised options |
| --- | --- |
| `t`, `T`, `q` image data | `f=24` or `f=100`. `o=z` for raw 24 or default 32. Positive raw `s`/`v` within 4096 and paired 4 MiB RGBA footprint. |
| `T`, `p` placement | Positive u16 `c`/`r`, `C=1`. |
| `d` deletion | Only explicit `d=i` or `d=I`. |

Direct `t=d` is the default and is omitted. External transports, animation,
virtual placement, crop/offset/layer and placement IDs are omitted. Advisory
inline `S` is not advertised as external-data support. Compressed PNG is omitted
while ordinary PNG uses the configured decoder. Actual images undergo format,
resource and placement validation.

A positive u32 `i` identifies the query. Missing/zero `i` and image-number-only
requests are silent. Duplicate IDs use the last value. Requests with positive
`i` and `I` receive `EINVAL`. Successful reports obey `q=1`/`q=2` suppression.
Defaults and `a`, `i`, `I`, `m`, `q` are excluded from capability fields.

The receipt contains seven native Kitty 0.51.1 examples and the failing/passing
Hosted GTK traces. Every returned Hosted field is checked against the reference
as a supported subset. Nine q/identifier graphics envelopes match exactly. The
DA model replies differ by terminal identity. Three
native and Hosted interleavings check `q=0/1/2` while an upload is pending, then
observe its final ACK. Engine tests exercise all byte splits and retained pixel
contents. Strict Clippy and the parent's 1473-check/GTK combined run passed.

`negative-query-chunk.json` records a real multi-APC normal query that produced
no ACK on the reference.

The included controllers preserve executed paths under `/tmp/jterm-kitty-features`.
Native executable and client identities are in the adjacent Kitty zlib receipt.
[Kitty client provenance](../kitty-graphics-zlib-20261212/implementation.json)

The later visible-image cleanup release extends deletion to default/a/A; see
`../icat-clear-20261212/implementation.json` for that capability and lifecycle.
