# Pane screen and scrollback persistence

Status: engineering spec (2026-12-20). Implements the first **From Rex 1.0** item in [Next steps](NEXT_STEPS.md): nothing lost on daemon restart. Product scope: vault `References/Rex 1.0 takeaways.md`.

## Current state on `main`

- **Workspace manifest** (`crates/compi-daemon/src/workspace_store.rs`): format 12 (`FORMAT_VERSION = 12`, protocol 47), file `workspace{instance-suffix}-v1.json` under `compi_protocol::paths::data_dir()`. [`StoredWorkspace`](../../crates/compi-daemon/src/workspace_store.rs) holds layout, surfaces, `last_directories`, and daemon-internal metadata. It does **not** store terminal screen or scrollback bytes.
- **Restart recovery**: [`recover_lost_surfaces`](../../crates/compi-daemon/src/workspace_store.rs) marks every running shell `SurfaceStatus::Lost` with "This shell ended when Compi restarted." [`RestartSurface`](../../crates/compi-daemon/src/workspace.rs) relaunches lost shells in `last_directories` when the folder still exists; the PTY starts empty.
- **Scrollback in memory**: [`terminal/mod.rs`](../../crates/compi-daemon/src/terminal/mod.rs) keeps a `History` of [`HistoryRow`](../../crates/compi-protocol/src/screen.rs) rows (compact text, style runs, wrap bit). Limits match live settings; rows evict from the front under byte and line caps.
- **Compression already in tree**: workspace `Cargo.toml` pins `flate2 = "1.1"`; the daemon uses zlib for Kitty graphics payloads in the same terminal module.
- **OSC 133**: the shell bridge emits `OSC 133;A;aid=<shell pid>` at each prompt (`assets/compi-shell.sh`, `assets/compi-shell.ps1`). The terminal parses `133;A` only to end OSC 7501 activity when `aid` matches `shell_pid` (`terminal/mod.rs`); marks are not stored on rows or in scrollback.
- **OSC 7577**: not implemented. No Program Resume Protocol records or token verifier.

## Design goal

After a daemon stop or crash (and after the user restarts a lost shell), each terminal pane should show the same scrollback and visible screen the user had, then the **new** shell output below it. A pane that sat at its prompt must not show the stale prompt or a half-typed line. A pane mid-command keeps command output and the command line in the restored history.

This matches Tern's on-disk model and restore semantics (MIT, commit `b7c6632`, `app/tern/src/daemon/state.rs`, `state/file.rs`, `seed()`), adapted to Compi's `SurfaceId`, JSON workspace file, and `HistoryRow` wire format.

## 1. Per-pane screen and scrollback persistence

### On-disk layout

Keep format-12 `workspace*-v1.json` for layout only. Add a **small manifest** and **one sidecar per terminal surface**, beside the workspace file (same `instance` suffix):

| Path | Role |
|------|------|
| `workspace{suffix}-panes-v1.json` | Manifest: format version, generation, list of live `SurfaceId`s with cols/rows, optional title, `running` flag, path to shard, content hash of last committed record |
| `workspace{suffix}-panes-v1/{surface_id}.shard` | Append-only log for that surface only |

Use a new manifest format version (start at `1`), independent of workspace format 12. Older daemons ignore unknown files; newer daemons load shards only for surfaces still referenced by the workspace layout after `recover_lost_surfaces`.

**Record format** (per append, Tern `TDP1`-style trailer simplified for Compi):

1. Magic `CMP1` (4 bytes).
2. Payload: zlib-compressed blob (`flate2`, default compression), containing bincode of a `PaneSnapshot` struct (see below).
3. Trailer: `u32` LE payload length, `u64` LE xxHash3-64 of payload, magic `CMP1` repeated (16-byte trailer).

A crash mid-append leaves the previous trailer-valid record intact. Implement compaction per shard when dead tail bytes exceed a fixed slack (1 MiB per file, same idea as Tern `PANE_SLACK`): rewrite live records to a temp file, rename over the shard.

Add `xxhash-rust` with `xxh3` feature for the trailer only (Tern uses the same family). Do not pull in Tern's protobuf or zstd stack.

### `PaneSnapshot` payload (bincode)

```text
PaneSnapshot {
  surface_id: SurfaceId,
  cols: u16,
  rows: u16,
  scrollback: Vec<HistoryRow>,   // oldest first, same type as protocol/history
  screen: Vec<HistoryRow>,        // main-grid rows, same compact encoding; or Vec<Row> if cheaper
  running: bool,                  // shell was inside OSC 133;C (command), not at prompt
  saved_at_ms: u64,
}
```

Cap total compressed bytes per surface and total across all surfaces (start with Tern-scale defaults: on the order of tens of MiB per pane and a few hundred MiB daemon-wide; exact constants beside `WorkspaceStore` with tests). When over cap, drop oldest scrollback lines first, then trim largest panes.

### Writer thread and flush policy

Mirror Tern's separation: the workspace actor must not block on disk.

- Background **pane state store** (channel + thread), owned beside `WorkspaceStore`.
- Mark a surface **dirty** when its terminal history or screen changes (coalesce with existing history delta paths in the daemon).
- **Flush dirty surfaces** on a timer: `Duration::from_secs(10)` while output flows (`SAVE_EVERY` in Tern). Skip unchanged surfaces.
- **Flush all dirty** on graceful daemon stop, workspace commit that tears down terminals, and when no client is attached and all surfaces are idle (same class of events that today commit `StoredWorkspace`).
- **Layout-only** workspace saves touch only `workspace*-v1.json`, not pane shards.
- **Delete** `{surface_id}.shard` when a surface is removed from the workspace (pane/tab/window close after commit). Prune manifest entries and orphan shards on load.

Reuse `HistoryRow::from_row` / `to_row` for capture; reuse `HistoryRow::memory` for cap accounting.

### Restore path (`seed`)

On daemon load after `recover_lost_surfaces`:

1. For each `SurfaceInfo` that is a shell and still in the layout, if a shard exists and the manifest entry matches `SurfaceId` and dimensions, read the latest valid `CMP1` record.
2. When the user triggers **RestartSurface** (or auto-relaunch policy later), spawn the PTY with cwd from `last_directories` as today, then **before** attaching the live parser stream, inject restored content into the replica:

   - Build scrollback from saved scrollback + saved screen using the same rules as Tern [`seed`](https://github.com/stencil-hq/tern/blob/b7c6632/app/tern/src/daemon/state.rs) (`prompt_start`, `command_running` / `running` flag):
     - If `running`: keep all saved rows through the last non-empty line (include active command and output).
     - If at prompt: scroll the main grid so content **above** the saved `OSC 133;A` prompt row becomes scrollback; drop the prompt row and anything below it on the saved screen (stale prompt and half-typed input).
   - Feed the combined history into the terminal replica as pre-loaded scrollback (new API on the terminal actor: `restore_history(Vec<HistoryRow>, title, running)`), not as replayed PTY bytes (avoids double parsing and OSC side effects).

3. Surface status remains `Lost` until restart; restoration applies on relaunch, not on workspace load alone (keeps current client contract).

Integration tests: restart daemon with a fixture shard; assert scrollback text and line count after `RestartSurface` match golden, for both at-prompt and mid-`sleep` cases.

## 2. OSC 133 prompt marks in scrollback

**Requirement**: persist prompt landmarks per history line so `seed` can find prompt boundaries and so Compi can implement jump-to-previous/next prompt (second Rex item).

**Current gap**: only live parsing of `133;A` for program status; no per-row mark map in `History`.

**Design**:

1. Extend internal scrollback storage (not necessarily the live protocol delta yet) with a parallel **landmark** per `HistoryRow`: `None`, `PromptStart` (`133;A` from the shell bridge `aid`), `PromptOutput` (`133;C`), `PromptSecondary` (other `133` marks). Follow the indexing model in Tern `lib/term/src/screen/scrollback.rs` (`Landmarks`, prompt bars above lines).
2. Update OSC handling in `terminal/mod.rs` when appending or scrolling lines: set marks on the row the spec associates with each `133` parameter (same semantics as Tern `prompt_start`: nearest `A` at or above cursor on the main grid while not in an alternate screen and not `command_running`).
3. Serialize landmarks inside `PaneSnapshot` (compact bitset or `Vec<Option<PromptMark>>` aligned with `scrollback` + `screen` rows). Landmarks are **not** cleared by RIS/DECSTR/alternate-buffer switches in the persisted snapshot (Tern keeps them for restore); live clear behavior stays as today until prompt navigation ships.
4. Phase 1 tests: save/load round trip preserves marks; `seed` strips only when `PromptStart` is present on the saved screen.

**Wire protocol**: optional later `HistoryRow` extension or separate history metadata channel for attached clients that want prompt navigation without reading disk; persistence does not require GUI changes in phase 1.

## 3. Phase 2: OSC 7577 Program Resume Protocol

Deferred until section 1 and 2 land. Specification: [Program Resume](https://www.superlogical.com/rex/docs/build/program-resume) (Rex). Reference implementation: Tern `lib/term/src/resume.rs` (token in `OSC7577_TOKEN`, `Verifier`, `mac` trailing SHA-256) and daemon `plan_resume()` / `ResumePlan` in `state.rs` (grace window `RESUME_EXIT_GRACE_MS` = 2s, max 64 records per pane, resume argv without shell parsing, one-time resume file or PTY exec).

**Compi plan**:

1. **Verifier** in `compi-daemon` terminal layer (or shared crate): copy the state machine from Tern's `resume.rs`; env var `OSC7577_TOKEN` on first PTY child; token never logged or snapshotted.
2. **Per-surface store** of accepted records (`pid`, `time`, `argv`, `cwd`), bounded and evicted like Tern. Reject unauthenticated clears; ignore bad `mac`/stale `time`.
3. **Persist** records in the pane manifest entry (small JSON) or inside `PaneSnapshot` when flushing; re-validate `argv`/`cwd` on load with the same `valid_argv` / `valid_cwd` rules.
4. **Resume selection** on `RestartSurface`: if an eligible record exists for the current OS user and process state (running, or exited within grace before daemon exit), prefer `plan_resume` over plain login shell: exec argv directly or hand args through a Compi-owned one-time file env (`COMPI_RESUME_FILE`), matching shell type (integrated bash/zsh, PowerShell `-Command`, WSL). Otherwise fall back to section 1 scrollback restore only.
5. **Chat agents** without OSC 7577 stay out of scope here (OMP session files, ACP vars: separate Rex follow-up).

## 4. Non-goals and license hygiene

**Non-goals** (do not port from Tern/Rex for Compi):

- Unix-only in-place daemon upgrade (`handoff.rs` / `successor.rs`); unsupported on Windows and not required for Compi's installer model.
- StencilKit, TSP, and native terminal surfaces; Compi uses GPUI + ACP for rich UI, not embedded Tern surfaces.
- `tern-lens`, extra blocks, mobile/web clients, QUIC transport.
- Idle hibernation that stops the daemon while work still runs (Rex/Tern idle stop); Compi's daemon lifecycle follows existing stop rules only.
- Tern relaunch-only **reopen closed tab** with programs still running; Compi's close semantics and undo story are separate (Rex item 4).

**License hygiene**:

- Tern application and `stencil_term` design references are **MIT** (`stencil-hq/tern`). Study and reimplement behavior in Compi code; do not copy Tern source verbatim into the repo.
- Do **not** vendor or link Tern's bundled **MPL-2.0** crates or **OFL** fonts.
- Rex protocol docs (Program Status, Program Resume) are specification references only.

## Implementation order

1. Pane store thread, `CMP1` shards, dirty flush, delete on close; restore scrollback+screen without marks (always `running=true` fallback).
2. OSC 133 landmarks + prompt-aware `seed`.
3. Jump-to-prompt UI and history wire metadata (ties to NEXT_STEPS Rex item 2).
4. OSC 7577 verifier, persistence, and `plan_resume` integration.
5. "Updates that keep shells" (qualify previous daemon when protocol and workspace format unchanged) remains separate in NEXT_STEPS; pane shards must tolerate daemon restart whether or not the workspace JSON is rewritten.

## References

| Topic | Location |
|-------|----------|
| Tern daemon state overview | `stencil-hq/tern` @ `b7c6632` `app/tern/src/daemon/state.rs` |
| Tern shard IO | `app/tern/src/daemon/state/file.rs` (`TDP1`, zstd; Compi uses zlib + bincode) |
| Tern restore | `state.rs` `seed()`, `prompt_start()` |
| Tern scrollback landmarks | `lib/term/src/screen/scrollback.rs` |
| Tern OSC 7577 | `lib/term/src/resume.rs`, `state.rs` `plan_resume()` |
| Compi workspace persistence | `crates/compi-daemon/src/workspace_store.rs` |
| Compi terminal history | `crates/compi-daemon/src/terminal/mod.rs` |
| Compi `HistoryRow` | `crates/compi-protocol/src/screen.rs` |
| Rex Program Resume | <https://www.superlogical.com/rex/docs/build/program-resume> |