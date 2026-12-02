# Existing native Agent browser relay

An operator selects one native runtime epoch already owned by the Workspace
host. The same-user pipe client attaches to that live task and projects its
current state. It acquires the same exclusive controller lease as a native
view. The controller is bound to the pipe process and its start identity.

```sh
jterm-sessiond --jterm-browser-native "$ABSOLUTE_STATE_DIR" "$RUNTIME_EPOCH"
```

The first stdout line has `schema` set to `jterm-workspace-native/v1`, `kind`
set to `attached` and `task` containing the current projection. It includes
the runtime epoch, decimal revision, task title, provider, status, project,
branch, Agent output, follow-up readiness and pending approval summaries. The
projection also marks output and approval information that was truncated.
The host lease and the provider RPC identity stay inside the host and relay.

Each stdin line contains a strictly increasing positive `request_id` (`u32`)
and one of these operations.

| Operation | Additional fields |
| --- | --- |
| `poll` | none |
| `follow_up` | `revision` as a canonical decimal `u64` string, `text`, `consent: true` |
| `decline` | `revision` as a canonical decimal `u64` string, `approval_id` as a UUID |
| `detach` | none |

Each successful reply contains `schema`, `request_id` and `result`. Poll,
follow-up and decline return `result.kind` as `snapshot` with the current
`task`. Detach returns `result.kind` as `receipt`. A mutation receipt confirms
the host operation and its snapshot. Poll for the provider's subsequent state.

The host verifies the exact controller, runtime epoch, revision and pending
approval before reserving a decline. Follow-up uses the same revision and
readiness checks as native continuation. An input with a missing receipt must
be resolved by reattaching and inspecting the task's current state.

The relay accepts lines up to 128 KiB and emits lines up to 512 KiB. Follow-up
text is limited to 16 KiB in UTF-8. Projected output is redacted and capped at
32 KiB. Up to 16 pending approvals are returned with redacted summaries of up
to 2048 UTF-8 bytes each. Reads and writes to the existing host have three-second
socket timeouts.

An invalid request or unsuccessful operation exits with a generic error.
EOF and explicit detach release the view while the Workspace host continues
owning the same native Agent.
