# Existing Workspace terminal relay

Run the standalone binary to attach a pipe adapter to the existing Workspace
viewport lease.

```sh
jterm-sessiond --jterm-browser-terminal "$ABSOLUTE_STATE_DIR" "$RUNTIME_EPOCH" 24 80
```

The operator fixes the absolute state directory and exact running CLI runtime
epoch before the browser can pair. The adapter connects to an existing endpoint
owned by the same user. The current owner retains control if the lease is busy.
An attachment requires a live CLI epoch and a valid host receipt.

## JSON lines

The first stdout line has `schema` set to `jterm-workspace-terminal/v1`, `kind`
set to `attached` and `frame` containing the host's full version 3 WireFrame.
The wire epoch is generated for this view. Rust retains the host's client and
lease identity inside the attachment. The [relay](../src/agent_workspace/browser_terminal.rs)
serializes the frame directly. Parse the fields by name because their order
in a JSON object can change.

After rendering that frame, acknowledge its actual revision before sending
input. Each stdin line contains a strictly increasing positive `request_id`
(`u32`) and one operation from the following table.

| operation | Additional fields |
| --- | --- |
| `poll` | none |
| `ack` | `revision` (`u32`) |
| `key` | `name`, `shift`, `alt`, `ctrl` |
| `text` | `text` |
| `paste` | `text` |
| `resize` | `rows`, `cols` |
| `detach` | none |

The following two requests send text and Return after the initial frame has
been acknowledged.

```json
{"request_id":2,"operation":"text","text":"hello"}
{"request_id":3,"operation":"key","name":"Enter","shift":false,"alt":false,"ctrl":false}
```

Successful replies contain exactly `schema`, `request_id` and the existing
`WorkspaceViewportReply` in `result`. A receipt is `{"kind":"receipt"}`.
A poll reply is `{"kind":"polled","update":...}`. Its `update.frame` is null or
the existing `{ "kind": "snapshot" | "delta", "frame": ... }` update. The
browser should render and acknowledge offered revisions using the existing
version 3 receiver. The Workspace host retains responsibility for ANSI parsing
and input encoding.

Version 3 cells carry resolved colors. A palette edit can update a row
even when its text is unchanged. It can also produce a delta with no rows
when the edited color is unused. Apply the cursor fields and acknowledge
the new revision in both cases. A change affecting every row can arrive
as a full snapshot.

## Bounds and lifecycle

- Initial and resized grids use 1–120 rows and 1–256 columns.
- Each stdin line, including its terminating newline, is at most 32 KiB.
  If the relay reads 32 KiB without a newline it releases the view
  [without waiting for more input](benchmarks/search-media-20261227/round-26.md#browser-terminal-and-native-pipes).
- Text and paste are at most 4096 UTF-8 bytes. Key names are at most 64 bytes.
- A stdout line is at most 16 MiB. Existing host frames retain their 12 MiB cap.
- Poll status text is redacted and rendered safely within 256 UTF-8 bytes.
- Existing-only attachment socket reads and writes have finite three-second
  timeouts.

Unknown fields, selectors in stdin, invalid JSON, duplicate/out-of-order request
IDs, invalid dimensions and rejected operations end the relay. Errors write a
generic message to stderr and exit with status 1. Stdout carries successful JSON
envelopes. After a missing input receipt, reattach to inspect the resulting
terminal state before sending additional input.

EOF or explicit `detach` releases only this view. The Workspace host continues
owning and draining the same runtime. Reattachment uses the same exact epoch and
gets a fresh view generation. The relay's authorized operations are listed above.

Typed resize uses the host's existing actor and screen resize helper. Use a host
build with viewport resize support. A rejected resize closes the relay and leaves
the runtime under the host's ownership.

## Focused checks

```sh
cargo test --locked --lib --test agent_workspace_host browser_terminal -- --test-threads=1
cargo test --locked --test agent_workspace_host -- --test-threads=4
```

The real-host fixtures explicitly create one harmless local provider before
testing the relay. They verify replay, canonical text/key/paste encoding, actual
resize, unchanged PID/epoch, single provider launch, EOF/explicit detach, owner
conflicts and stale epochs. Invalid, oversized, duplicated and unacknowledged
input must retire the view while the original runtime remains alive.
