# Native thread metadata · version 1

Use `DaemonClient::read_thread_metadata()` on an existing local daemon connection. This is a pull feed: refresh while visible, one request at a time. Replace the list on each successful response. It contains one row per saved native thread, including live work since its first send. No empty drafts, terminal programs, agent sessions outside Compi, or history of prior turns. Multiple threads in the same folder are independent. A short turn or decision can come and go between reads.

## Wire example

Compi control frames: four-byte little-endian JSON byte length (excluding the header), one byte `1`, then UTF-8 JSON (at most 8 MiB). First send `{"type":"hello","request_id":1,"protocol_version":50}`. Daemon 53 accepts 50 through 53 and echoes the selected version. Match replies by `request_id`; unrelated workspace revision notices can interleave. Send:

```json
{"type":"read_thread_metadata","request_id":2,"version":1}
```

Example reply (IDs are opaque strings):

```json
{
  "type":"thread_metadata", "request_id":2, "version":1,
  "threads":[{
    "thread_id":"chat-7", "session_id":"aab23b9d",
    "title_source":"generated", "title":"Fix sidebar crash",
    "project":"Garden", "worktree":false, "branch":"main",
    "harness":"omp", "harness_name":"OMP",
    "model_id":"google/gemini", "model_name":"Gemini",
    "created_ms":1800000000000, "updated_ms":1800000034000,
    "state":"waiting", "decision":"permission", "reply_id":"af13600c",
    "follow_up_available":false,
    "turn":{"id":"18bac80a", "started_ms":1800000020000},
    "evidence":{"workers":{"running":1,"completed":2,"failed":0,"stopped":0}}
  }]
}
```

After this turn the same row might have `state: "idle"`, no `decision`, and these fields:

```json
{
  "turn":{"id":"18bac80a","started_ms":1800000020000,"ended_ms":1800000080000,"outcome":"ended"},
  "follow_up_available":true, "reply_id":"ef0c81ae",
  "evidence":{
    "workers":{"running":0,"completed":3,"failed":0,"stopped":0},
    "changes":{"files":2,"additions":12,"deletions":3},
    "tests":{"passed":8,"failed":1,"ignored":0}
  }
}
```

Render this as **Turn ended · 2 files +12 −3 · 1 test failed**, not “Success”.

**Compatibility:** `version` is required, independent of Hello. A different metadata version returns `error` / `incompatible_protocol`. A v50 Hello alone doesn't prove support. For a v50 client, send `{"type":"get_lifecycle_status","request_id":3,"lifecycle_version":1}` and check `lifecycle_status` → `status.protocol_version` for 51 through 53 before requesting version 1. Do not forward the lifecycle response to a display. An old v50 daemon doesn't know this request. On an unsupported daemon or unknown response version, disable the feed. Never fall back to watching chats or parsing status messages. No daemon restart or upgrade is needed to probe.

## Record contract

[Wire types](../../crates/compi-protocol/src/thread_metadata.rs). Optional fields are omitted, not zero or empty strings. Ignore unknown fields. Times are Unix milliseconds. Rows sort by `updated_ms` descending, then `thread_id` ascending. This timestamp includes live activity; it isn't a revision or reply key.

- **Identity:** key by daemon instance and `thread_id`, not name, folder or PID. `session_id` (optional) represents the harness session without its raw identifier. `turn` (optional) has `id` and `started_ms`; a steer stays in the same turn, a new prompt starts a new one. `ended_ms` and `outcome` are independently optional. IDs are for equality only, not labels, resume arguments or authorization. The current/last turn survives acknowledgement and reopening. Legacy records use the latest timed send; there may be no reliable stop reason or earlier steered work. An untimed replay alone has no turn.
- **Name:** `title_source` is `user`, `harness`, `generated` or `untitled`, in priority order. `title` is optional even for a named thread. Compi chooses generated words locally from a fixed vocabulary; uncommon topics may get a broad label. The local `list_threads` also has `title_source`; absence there means old, unconfirmed text, possibly a raw prompt. That list is not privacy-filtered.
- **Location:** `project` is an optional short project name, using the parent repository for a Compi worktree. `worktree` is a boolean, not a folder. `branch` is the optional recorded worktree branch or the host checkout's current local HEAD branch, not evidence of the branch at the time of a past turn. Compi's `compi/…` names (including prompt slugs), detached HEADs and unknown branches are withheld. No Git commands or WSL starts to discover a branch.
- **Agent:** `harness` is `omp`, `claude`, `codex`, `opencode` or `pi`; `harness_name` is for display. Optional `model_id` and `model_name` are the reported selection, not proof that every turn used it.
- **State:** `starting`, `working`, `waiting`, `idle`, `failed` (agent failure), `closed` (no live chat). `decision` appears only for a pending `permission`, `question` or `sign_in`. `follow_up_available` says the live local composer can take a fresh turn now, not a steer, queued message or decision answer. It is false for a missing agent, unresolved model switch, waiting decision or queued work.
- **Reply lifetime:** `reply_id` identifies the displayed decision or available follow-up. Keep the same pending UI through changes to title, counts and progress. Invalidate it on disconnect, missing row, changed session, turn, kind or `reply_id`, or loss of availability. A decision ID cannot be used for a follow-up. Open the original thread in Compi to answer a question, approve a tool or sign in.
- **Result:** `ended` means the harness ended a turn normally, not that the task succeeded. Other `outcome` values are `failed`, `cancelled` and `interrupted` (including shutdown or an unfinished save). Acknowledging an alert does not clear the result.

`evidence` is always an object. All its members are optional; absence means unknown or not reported, never “none failed”. Only the current or latest turn is considered.

| Field | Meaning |
| --- | --- |
| `action` | While working: `reading`, `searching`, `editing`, `running_command`, `running_tests`, `fetching`, `delegating`, `waiting_for_workers`, `responding`, `working`. |
| `workers` | Counts `running` (includes pending), `completed`, `failed`, `stopped` on reported child calls. Workers can outlive a turn. |
| `changes` | `files` counts distinct reported paths on completed edits. Optional `additions` and `deletions` sum observed line changes per edit, **not** a net Git diff. Both omitted for incomplete sides or comparisons over 512 KiB or 16,384 lines. No attribution from other sessions' working tree changes. |
| `tests` | `passed`, `failed`, `ignored` summed from observed Rust test summaries in the latest direct `cargo test` invocation, including `+toolchain`. No claims from chat text, exit status alone, missing or visibly truncated output, or other runners. Counts aren't independent verification. |

Use a trusted local reader, not a network proxy for the daemon socket. The request doesn't start or resume a harness, subscribe to its events, change approvals or acknowledge alerts. It returns no chat text, reasoning, filenames, command arguments/output or error details. Labels are length- and character-limited and screened for credential patterns, paths, identifiers and prompt echoes. Human-chosen names can still carry private meaning; respect the user's notification and lock-screen privacy settings.

## Confirmed follow-up · Hello 51 through 53

The snapshot stays read-only. Use a connection with `{"type":"hello","request_id":1,"protocol_version":51}` for a follow-up. A v50 connection can still read metadata but cannot send this new request. No new access rights or remote listener are provided.

On the v51 connection, read the snapshot. Offer this action only on an `idle` row with `follow_up_available:true`, no `decision`, and both `session_id` and `reply_id`. Keep all three IDs from the row the user confirmed, not a refreshed set. Send exactly once via `DaemonClient::send_thread_follow_up(thread_id, session_id, reply_id, text)` or:

```json
{"type":"send_thread_follow_up","request_id":4,"version":1,"thread_id":"chat-7","session_id":"aab23b9d","reply_id":"ef0c81ae","text":"Please check the failed test."}
```

`session_id` is the opaque snapshot value, not the harness ID. Text must be nonblank and at most 262144 UTF-8 bytes. The daemon checks that the live thread is still ready with that exact session and reply ID under the same lock that starts one ordinary text turn. No agent start, resume, attachments, steering, queueing, or decision answers. A rename doesn't break confirmation. Even if another turn starts **and ends** between read and send, the old request fails.

```json
{"type":"chat_accepted","request_id":4}
```

This means the daemon accepted the turn, not that it finished. An `error` with `code:"invalid_request"` means stale, unavailable or invalid input; `incompatible_protocol` means the connection or request version doesn't support the operation. On failure or lost response, refresh and require fresh confirmation. Never automatically retry, substitute newer IDs, or fall back to `send_chat`.
