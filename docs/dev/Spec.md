# Compi

## Status and authority

This document is Compi's authoritative product and technical baseline. It replaces the previous Windows-only contract and milestone ordering, preserved in Git history. It describes required behavior, not a claim that the behavior is already implemented.

The existing repository is the implementation starting point. Its terminal correctness, persistence, replication, rendering, and lifecycle work should be retained where it satisfies this contract. Windows-specific restrictions are not requirements to preserve.

The [README](../../README.md) distinguishes the current implementation from this baseline. [Next steps](NEXT_STEPS.md) tracks unfinished work; [completed work](COMPLETED.md) records implemented phases and dated verification evidence. Dated acceptance reports and Windows test recipes are historical implementation evidence, not authority for the new scope or proof of cross-platform qualification.

## Product

Compi is a native, cross-platform terminal workspace backed by a persistent server.

Open it on a Mac and work in a native shell. Open it on Windows and work in PowerShell or WSL. Organize work into sessions, tabs, and split panes. Close the window and leave the work running. Reopen it and return to the same workspace.

Persistence and multiplexing must feel like ordinary terminal behavior. No prefix key, terminal mode, embedded tmux interface, or mandatory management ceremony.

Windows is first-class. macOS is first-class. Windows/WSL is a deployment arrangement, not the domain model.

### Product contract

- The server owns running processes, terminal state, and the persistent workspace structure.
- The client owns its window, focus, presentation preferences, and disposable terminal replicas.
- Closing or crashing a client never implicitly terminates work.
- Normal launch restores the last viewed live workspace. It does not create an extra shell on every launch.
- A fresh installation opens one session, one tab, and one shell without configuration.
- New sessions, tabs, and panes are explicit actions.
- Every live surface is discoverable and can be explicitly terminated.
- A stopped process is never presented as live or recoverable.
- Window closure, client detachment, process termination, and workspace deletion are different operations.
- The same core behavior is available on macOS and Windows. Mac usability does not wait for Windows signing or installer qualification.

### Feel bar

The baseline must be useful for daily development, not merely demonstrate a surviving shell.

- A usable terminal appears promptly, with no installer or configuration wizard in the development loop.
- Typing, scrolling, selection, clipboard, tab switching, and pane focus remain responsive during output floods.
- Tabs and panes have room to breathe. Layout controls do not compete with terminal content.
- A narrow window remains usable through overflow handling, minimum pane dimensions, and manual sidebar collapse.
- Showing or hiding the optional workspace sidebar leaves the primary top terminal tabs available and does not change or restart the workspace.
- Native window behavior, keyboard conventions, fonts, clipboard, and DPI handling fit the host platform.
- Reattaching does not replay raw output through a second terminal parser or wait for full scrollback transfer before painting.
- Persistence is visible through restored work, not through a dashboard the user must operate.

## Baseline scope

The baseline includes:

- Native macOS and Windows GPUI clients.
- A platform-neutral server that runs without a window system.
- Native Unix process hosting on macOS and Linux.
- PowerShell (PowerShell 7 when installed, else Windows PowerShell) and optional WSL2 shell hosting for the Windows product.
- `portable-pty` for native Unix hosting; retain Windows' tested ConPTY ownership adapter until an equivalent library path is proved.
- A platform-independent terminal engine.
- A workspace actor and stable workspace identities.
- Protocol-only types and framing, independent of UI and platform code.
- Client replication isolated from rendering.
- Workspace, sessions, tabs, panes, and surfaces.
- Persisted, nested split trees with draggable dividers.
- Primary top terminal tabs, an optional resizable workspace sidebar, and tab tear-off into native windows.
- Command palette and configurable platform-aware shortcuts.
- Client-local window and presentation state.
- Server-owned terminal and workspace state.
- Shell/profile, working-directory, environment, font, and independently scoped application theme, terminal palette, and background material through TOML, Quick Appearance, and Settings.
- Discoverable detached work and explicit process-level termination.
- Headless diagnostics and cross-platform tests.

Native Linux server support is part of the foundation. Linux desktop rendering and distribution can follow the Mac/Windows baseline; they must not require a different server architecture.

## Workspace model

```text
Workspace
└── Sessions
    └── Tabs
        └── Split tree
            └── Panes
                └── Surfaces
```

### Definitions

| Term | Meaning |
|---|---|
| Server | One per-user process that owns a workspace and its live surfaces. Executable: `compi-daemon`. |
| Client | A native windowed application that presents a workspace. Executable: `compi`. |
| Workspace | All sessions, tabs, layouts, and surface records owned by one server instance. |
| Session | A named, ordered group of tabs for a body of work. It is not a PTY. |
| Tab | An ordered item in a session containing one split tree. |
| Split | A tree node with an axis, ratio, and two children. |
| Pane | A leaf of the layout tree that references one surface. It is a view location, not a process. |
| Surface | One process attached to a PTY, its authoritative terminal engine, history, graphics, and lifecycle state. |
| Replica | A client's disposable copy of the renderable state of one surface. |
| Attachment | A client's subscription to a surface. It is not the surface's lifetime. |
| Client state | Window geometry, presentation preferences, navigation, focus, and viewport state for one client instance. |

A session contains tabs. A tab contains panes. A pane displays a surface. Those identities must not be interchangeable in source code or protocol messages.

**Client terminology:** present each named server `Session` as a **Workspace**, with the user-facing hierarchy **Workspace → Terminal tabs → Panes**. The server `Workspace` root is the collection of these groups, not an additional navigation layer. Protocol IDs, persistence records, and technical terminology below retain their existing meanings; this is a UI naming contract, not a domain-model rename.

### Structural invariants

- IDs are stable opaque identifiers, never process IDs, labels, paths, or array positions.
- A tab always has a valid layout root. Its leaves reference valid panes and surface records.
- The baseline gives each surface one workspace pane. Multiple viewers of the same surface are not needed to deliver the baseline.
- Moving or reordering a pane does not respawn its surface.
- A split ratio is finite and strictly between zero and one. Rendering constrains the effective ratio by recursive minimum pane dimensions without rewriting the saved ratio.
- Removing a split leaf collapses its parent into the surviving sibling.
- A rejected split changes nothing. An accepted split commits a complete tree with a `starting` surface before launch; launch failure retains a `failed` pane, never an orphaned process or partial tree.
- Session/tab labels are editable independently of terminal-generated titles.
- Workspace mutations have a revision and are published in an ordered stream.

### Split behavior

Commands are named **Split right** and **Split down**, not ambiguous vertical/horizontal split labels.

- Splitting creates a new surface and a new pane beside the focused pane.
- The new surface inherits the current launch profile and a validated working directory, unless explicitly overridden.
- New splits start at an equal ratio.
- Splits may nest in either direction.
- Dragging a divider updates local layout immediately. PTY resize events are coalesced and the final ratio is committed on release.
- Double-clicking a divider requests an equal ratio; rendering still respects both children's recursive minimum dimensions.
- Keyboard commands move focus between panes and resize the focused split.
- Split requests that cannot satisfy minimum dimensions are disabled with an explanation.
- Closing a client preserves the complete split tree and every live surface.

## State ownership and persistence

| State                                                                | Authority       | Persistence                                                                        |
| -------------------------------------------------------------------- | --------------- | ---------------------------------------------------------------------------------- |
| Workspace sessions, tab order, labels, pane references, split ratios | Server          | Versioned workspace file                                                           |
| Process and PTY handles                                              | Server          | Never serialized as recoverable processes                                          |
| Lifecycle, exit code, last known cwd, launch description             | Server          | Versioned workspace/surface metadata                                               |
| Grid, terminal modes, cursor, history, graphics                      | Server          | In memory across client disconnects; disk terminal checkpoints are not baseline    |
| Visible terminal replicas and history cache                          | Client          | Disposable; rebuilt from server state                                              |
| Window size, position where supported, maximized state               | Client          | Per-client state file                                                              |
| Sidebar width                                                        | Client          | Per-client state file                                                              |
| Explicit per-window application/terminal themes, background opacity, and material | Client | Per-client state file |
| Sidebar visibility                                                   | Client          | Current window only; every new/relaunched window starts closed                     |
| Selected session/tab and pane focus                                  | Client          | Per-client state where meaningful                                                  |
| Scroll position and selection                                        | Client          | Keyed by server identity/generation, surface ID, and process lifetime; restored only when anchors remain valid |
| User configuration and global appearance defaults                    | User-owned file | Read on launch; explicit global appearance, favorites, and interface/terminal font changes update their relevant TOML keys atomically |

The split tree belongs to the workspace. Top terminal tabs are the primary navigation; the optional workspace sidebar supplements them. Sidebar presentation and window placement belong to the client.

Global TOML supplies appearance defaults and the terminal font size (`[font] size`, shared by every window). Explicit per-window appearance overrides in private client JSON win over those defaults; an explicit CLI theme override wins for that invocation and is never made durable implicitly. Remembered window geometry, sidebar width, and navigation remain client-owned. Direct **Global defaults** changes preserve comments and unrelated TOML keys; **This window** changes never rewrite TOML. Resetting window appearance clears its overrides and resumes inheritance.

### Durable client identity and navigation

A durable `ClientId` identifies one remembered window-state slot, scoped to the local user and server instance. It is not a PID, connection ID, attachment, or authority to take control of a surface. A new connection gets a fresh `ConnectionId`; reconnecting does not change the window's `ClientId`.

- An instance has one primary slot. Ordinary launch claims it when free; otherwise it claims the oldest unclaimed auxiliary slot, ordered by creation ordinal, or creates an auxiliary slot from configured defaults. **New window** uses the same allocation rule. Opening one window does not automatically reopen every remembered window.
- Allocation is serialized through a local registry lock. Each active window holds an OS-released exclusive slot lock until exit; a crash releases ownership without deleting remembered state. No two windows write the same state file. Lock or storage errors are surfaced, not bypassed with an unlocked writer.
- Slots use versioned atomic state files. Closing or crashing a window preserves its slot; relaunch reuses the deterministic available slot. Malformed state is quarantined with a visible recovery message and configured defaults, without changing server work. A failed save leaves the live presentation usable but explicitly unsaved.
- Each slot remembers window geometry, sidebar width, explicit appearance overrides, selected session, last selected tab per session, last focused pane per tab, a set of hidden tab IDs, and its floating panes (placement, stacking order, and whether a float owns the keyboard). Its `font_zoom` field is no longer read and stays for older clients, which require it. Sidebar visibility is transient and starts closed for every new or relaunched window, regardless of prior state or initial-layout configuration. Navigation and hidden membership are scoped by stable server/workspace identity, not server generation, so they survive a server restart.
- Hidden membership is an exclusion set: tabs not hidden in this slot are listed in server order, including newly created tabs from another window. Hiding releases this window's attachments to that tab, changes no server structure, and does not hide it in other windows. Window close releases attachments but does not add tabs to the hidden set.
- Restoring a hidden tab removes its exclusion, selects its session/tab, and attempts attachment. The workspace list and palette include hidden tabs with their actual lifecycle state. A control conflict leaves an explicit unavailable pane with retry/open-other-work actions; it never steals control, unhides other tabs, or creates a replacement shell.
- On an authoritative workspace snapshot, prune references to removed objects. Keep hidden membership and navigation during temporary disconnection. If the selected tab is removed or hidden, choose the next non-hidden tab in server order, then the previous one; if none exists, show an empty session view with create/restore actions. If a session disappears, choose its next surviving session, then the previous one; at initial restore with no valid remembered position, choose the first session and first non-hidden tab.
- Remembered focus is restored only within the selected tab; an invalid pane reference falls back to its first leaf in tree traversal order. Merely switching sessions/tabs restores their last valid navigation and releases screen/control attachments from the previous visible tab.
- If every tab is hidden, or the workspace is intentionally emptied, show the empty view. Never seed another shell to repair navigation. First-run seeding occurs exactly once for a new, uninitialized workspace and is committed durably with its initialized marker.
- CLI overrides affect only that invocation and are excluded from state saving. Reset client layout clears the slot's remembered geometry, presentation overrides, navigation, and hidden set to configured defaults; it neither deletes work nor changes another slot. Resetting window appearance clears only its appearance overrides.
- Tab tear-off uses the same exclusive slot allocation, but explicitly initializes the destination view to the transferred tab rather than restoring unrelated navigation. Other existing tabs start hidden in that destination slot and remain discoverable. Seed the resolved theme, opacity, background effect, and sidebar width from the source without durably recording CLI overrides; the new sidebar starts closed. An existing destination keeps its own presentation, including current sidebar visibility. Successful transfer hides the tab in the source slot and reveals/selects it in the destination slot; unrelated windows and the tab's session membership are unchanged.

Client-state write failures cannot change server mutation results. Per-slot serialization and revision-based server conflicts are separate mechanisms: independent windows may remember different views of the same workspace while the server remains its sole structural writer.

### Server persistence

- Persist structural and lifecycle changes through versioned, atomic writes.
- Validate loaded IDs, tree shape, references, ratios, sizes, and launch metadata.
- Preserve a recoverable backup during schema migration.
- Quarantine malformed state and report the recovery action; do not silently discard the user's workspace.
- On server restart, previously running surfaces become `lost`, with the prior launch metadata retained.
- Preserve their tab and pane positions and show an explicit restart action.
- Restart creates a new process lifetime and clearly resets unavailable terminal state. It does not claim to resume the old process.
- Do not silently execute saved commands on server startup. Initial seeding applies only to a new empty workspace.
- Do not persist terminal input or secret-bearing environment values in workspace metadata.

### Process lifetimes and terminal identity

`ServerId` is stable for an instance's persisted workspace; `ServerGeneration` is fresh for every server process. `SurfaceId` is stable across explicit restart. A fresh opaque `ProcessLifetimeId` is allocated and persisted for every accepted launch attempt, including one that fails before producing a process. IDs are never reused; restoring metadata does not restore process handles.

The terminal identity key is `(ServerId, ServerGeneration, SurfaceId, ProcessLifetimeId)`. Attach replies, snapshots, deltas, history requests/replies, lifecycle observations, and transient terminal side effects carry this key. Input, resize, and termination requests target the expected lifetime as well as the current attachment where applicable. A stale target fails explicitly rather than operating on a replacement process.

- Only exited, failed, or lost surfaces may restart, after the runtime confirms no owned descendants remain. Restart preserves session/tab/pane/surface IDs, commits a new lifetime in `starting`, then launches. An old lifetime can never become current again.
- Within a lifetime, screen sequences increase monotonically; snapshots establish a baseline and deltas name their predecessor. Starting a new lifetime resets its screen sequence to zero. Resnapshot and reconnect do not reset a lifetime's sequence.
- Accepting a new lifetime immediately invalidates the old grid, terminal modes, title derived from output, graphics, history cache, scroll/selection anchors, and pending terminal effects. User labels and validated launch metadata remain. Show `Starting…` or the explicit failure until the new snapshot is available; do not paint an old final grid as the new process.
- Delayed deltas, page responses, input acknowledgements, and clipboard/bell effects with an old key are discarded. Asynchronous image decode results are also keyed, so they cannot populate a replacement lifetime's cache. A restart revokes old control attachments; clients must attach afresh before sending input or resize.
- Ordinary exit retains the current lifetime's final readable grid and exit information in server memory. It does not reset its identity or anchors. Server restart discards every terminal replica/cache and reports formerly `starting`, `running`, or `ending` records as `lost`; saved exited/failed records retain metadata but have no recoverable terminal grid.
- Reconnect always obtains an authoritative snapshot before accepting new deltas. For an unchanged key, restore selection/scroll only if all anchors remain valid. History anchors include a history epoch and stable logical-line IDs/offsets, never raw viewport row numbers. Reflow explicitly remaps anchors or advances the epoch; eviction invalidates removed anchors. Without a proven mapping, clear selection and return to the live bottom. Invalidate outstanding history pages from an obsolete epoch.
- Disk client state may remember keyed anchors, not terminal contents. A new generation or lifetime makes those anchors unusable. No snapshot replays clipboard or bell side effects.

**Current implementation distinction:** The protocol has no history-page request/reply or history-epoch/logical-line anchor fields. It sends bounded scrollback in snapshots and deltas; client restoration checks identity, snapshot sequence, dimensions, and content fingerprint and discards uncertain viewport state. The stronger paging and anchor contract above remains a requirement, not a claim of shipped behavior.

Scrolling step 1 (source for 0.2.1) adds client-local text-and-neighbour matching during live history updates, not stable server line IDs or offline restoration. Eviction and clear/reprint preserve the reading row when it can be matched; uncertain selections are cleared. Split redraw frames may hold one visible viewport for 250 ms before an unmatched clear returns to live output. A new-lines button or typing returns to the bottom.

Scrolling step 2 (protocol 30) keeps history compactly on both sides: a `HistoryRow` holds a row's cell texts joined, cut after its last non-default cell, with per-cell lengths and widths only when a cell is not one byte by one column and styles as runs; `to_row(width)` rebuilds the full row exactly. History evicts its oldest rows past `scrollback_lines` or past `scrollback_lines × 512` bytes of `HistoryRow::memory()` (measured for 10,000 lines at 80 columns: plain text about 160 bytes a line, colored compiler and `ls` output about 320, wide CJK about 510). A delta carries `ScrollbackChange::Append { evicted, rows }` (drop `evicted` rows from the front, then push `rows`) when every appended row is still held, else `Replace` (ED 3, Clear scrollback, RIS, a column resize that rewraps history, or more scrolled in than is kept); nothing when history did not change. Counts accumulate across synchronized-output frames held over several reads; a snapshot taken mid-hold restarts them. RIS keeps the configured limits and continues the sequence. A rows-only resize appends rows leaving the top of the screen and replaces history when growing takes rows back. One appended line costs about 80–280 bytes on the wire instead of the whole history. Clients keep the same compact history, expand only rows they draw, select, capture or match (visible rows cached by stable row number, width and height), and follow an Append arithmetically: scrolled up, the reading row stays put and new lines count up; a selection shifts with eviction or drops when a selected row is evicted; a reading row that is evicted moves to the top of history. Replace and snapshots keep the step-1 text matching. Screen frames are bincode, so no `HistoryRow` field is ever skipped when empty.

### Durable workspace mutations

The actor has one durable committed workspace revision and at most one persistence commit in flight. A worker performs filesystem I/O; the actor continues handling connections and runtime observations while serializing structural commits. Admission queues are bounded; excess mutations return `Busy`, not an unbounded backlog.

Every mutation supplies `ServerId`, expected server generation, an opaque `MutationId`, and `expected_revision`. Wire request IDs correlate individual replies; mutation IDs identify the same attempted operation across reconnect. Check a duplicate mutation's receipt before checking its base revision. Otherwise validate the expected revision at execution time against the committed revision, not at queue admission; stale requests return `RevisionConflict` with the current revision and have no effects.

Commit ordering is:

1. Validate the complete proposed tree, IDs, launch metadata, operation eligibility, and any live-process confirmation against the expected revision. Reserve a candidate revision and IDs without exposing them as committed.
2. Persist the entire candidate, incremented revision, and mutation receipt as one atomic replacement. Durability requires flushing the file and completing the platform's durable replacement/directory-metadata procedure before reporting success. A storage backend that cannot provide this must fail explicitly.
3. Install the candidate as the committed actor state. Enqueue its revision event before the successful mutation reply on each affected connection; success includes the committed revision, affected IDs, and operation state. Clients tolerate reply/event duplication and recover gaps using a workspace snapshot.
4. Only after the intent is durable, dispatch its process side effect. A success reply for `starting` or `ending` acknowledges durable intent, not a successful spawn or completed termination. Runtime outcomes become later lifecycle commits.

No structural success or committed revision event is published before step 2. Workspace snapshots contain committed state only. A slow connection that cannot retain the ordered stream is marked for snapshot resynchronization, not allowed to stall commits.

Retain the most recent 1,024 committed mutation receipts with a cryptographic fingerprint of the canonical request, revision, and non-secret result in workspace state; never persist raw request environment values or terminal input in a receipt. Reusing a retained ID with a different fingerprint fails. An exact retry returns the stored result without repeating side effects, even if its base revision is now old. Without a receipt, a mutation submission follows the normal generation/revision checks; a separate read-only outcome lookup returns `OutcomeUnknown` and never submits work. Clients keep at most one unresolved mutation per window and reconcile its receipt/snapshot before issuing another. Never automatically retry uncertain work with a new ID or updated base revision: even after receipt eviction, its original base revision cannot apply twice because every successful mutation advances the revision.

Receipts survive restart for result lookup, but do not imply that a process still exists; replies include the current generation and require the client to refresh current lifecycle state. An unrecorded request targeting an old generation is rejected, never executed after restart. A crash after durable replacement but before publication is recovered by loading that committed revision and receipt.

| Operation or failure | Required outcome |
|---|---|
| Create session/tab, split, or restart | Commit a valid structure and fresh lifetime in `starting` before spawn. Launch success commits `running`; launch failure commits `failed` with an actionable reason and retains the pane. If a partial launch produced owned processes, clean them up before reporting `failed`; incomplete cleanup remains `ending` with an error and retry action. No automatic relaunch or removal. Initial seeding uses this same path. |
| Validation failure or definite write failure before replacement | No published revision, successful receipt, spawn, or termination. The previous committed workspace stays authoritative; report the failure. A rejected split leaves its original tree unchanged. |
| Ambiguous replacement/flush failure | Stop admitting mutations and dispatching new process side effects. Report persistence unavailable; reconcile the old and candidate file with the worker and complete durability before publishing either outcome. If that cannot be established, remain read-only with explicit recovery guidance; never guess that rollback occurred. |
| Rename, reorder, or final divider ratio | Persist the new structure before success. Failure restores the committed presentation; optimistic UI is visibly pending until acknowledged. Existing processes and lifetime IDs do not change. |
| End surface | Commit `ending` intent, then asynchronously terminate and verify the owned process tree. Cancel an undispatched spawn; if spawn is in flight, await its result and terminate any resulting owned tree. Do not publish completion while a launch can still produce a process. Commit `exited` only after cleanup is confirmed. Failure retains `ending` with a termination error and retry action, not a false `exited` state. |
| Remove pane/tab/session | Confirm the exact live lifetime set at the expected revision. Persist removal intent and mark its live targets `ending`, retaining all records/tree nodes during cleanup. Reject competing structural changes/restarts within that subtree until removal resolves; unrelated work remains mutable. Once all targets are confirmed stopped, commit deletion and collapse affected splits atomically. With no live targets, delete in one commit. Partial termination failure retains the complete affected structure and reports which targets remain. |
| Runtime result arrives during a commit | Queue/coalesce observations by lifetime; never apply a result to a replacement lifetime. A rapid spawn-and-exit may commit the final state directly without inventing an intervening durable `running` revision. |
| Process changes but its lifecycle write fails | Report actual runtime status as an explicitly non-durable observation, separate from the committed workspace stream. Never show a known-dead process as live or pretend termination was undone. Pause mutations/side-effect dispatch; keep consuming output from surviving work and allow existing input/read access. Resume after persisting reconciled observations. |
| Server crashes with pending launch/removal/termination | On startup, mark potentially live old lifetimes `lost` in a recovery commit before admitting mutations. Mark pending operations interrupted and release their subtree mutation reservations; retain their records and error context, not an automatically resumable removal. Do not launch saved commands or silently finish pending removals. Preserve positions and expose explicit restart or removal actions. Confirm old owned processes are absent through the platform adapter before restart; uncertainty blocks relaunch rather than duplicating work. |

A non-durable lifecycle observation carries its terminal identity key and latest committed revision, is clearly distinguished from a workspace revision, and cannot authorize structural operations. New subscribers receive current observations alongside the committed snapshot so they do not mistake stale metadata for live runtime status. On persistence recovery, fold actual runtime state into ordered durable revisions before reopening mutation admission. No automatic server shutdown is a persistence-recovery strategy: it would destroy otherwise usable live work.

For destructive confirmation and removal, a live target includes a pending spawn or any surviving owned descendant, not merely a launcher whose status is `running`. An exited launcher does not prove its process tree is gone. If cleanup state is unknown, retain the record and require verification/explicit cleanup rather than taking the no-live-target deletion path.

### Lifecycle semantics

| Action/event | Result |
|---|---|
| Close window or quit client | Detach all that client's subscriptions; keep workspace and processes. |
| Client crash | Same server behavior as disconnect; relaunch can reattach. |
| Hide/detach tab from this client | Preserve its server-owned tab, tree, and surfaces; keep it discoverable in the workspace list. |
| Switch session or tab | Change navigation and subscriptions, never process lifetime. |
| Shell exits | Retain its final readable grid and exit status while the server remains alive. |
| End surface | Explicitly terminate its owned process tree and retain an exited pane for inspection or restart. |
| Remove pane | If live, confirm termination first; then remove its record and collapse the split. |
| Remove tab/session | Confirm the affected live-process count before ending and removing its contents. |
| Server failure or shutdown | Running processes are not recoverable; next server reports them as lost. |
| WSL runtime ends | Affected surfaces end or fail; unrelated server state remains truthful. |
| Reboot/sign-out/upgrade requiring server stop | No process-survival promise; disclose loss before intentional interruption. |

Window-close controls always mean detach. Ctrl-W and the explicit hide command detach a tab while preserving its work. A tab close control requests confirmed tab removal and process termination; destructive removal stays explicitly named in its confirmation. **End surface** is explicitly named in every command surface and acts in one click, because the pane and its final grid remain.

Termination must be asynchronous, show `Ending…`, escalate after a bounded grace period, and report failure rather than falsely marking surviving descendants dead. Platform tests must verify descendant cleanup, including WSL descendants. Do not assume closing a PTY or killing a launcher is sufficient.

## Architecture

```text
Native GPUI client
  ├── workspace presentation and commands
  ├── client-local window state
  ├── terminal replicas and history cache
  └── native grid renderer
              ↕ typed local protocol
Platform-neutral server
  ├── connection handling
  ├── workspace actor
  ├── surface runtimes
  │     ├── platform-independent terminal engine
  │     └── portable-pty integration
  └── workspace persistence
              ↕ host launch adapter
       native Unix shell or WSL shell
```

### Server boundary

The server runs without GPUI, a GPU driver, a window system, a desktop app host, or an installer process. It can be launched and tested independently from the client.

Its domain operations use launch descriptions, dimensions, surface IDs, workspace IDs, and byte streams. They do not require an HWND, Windows SID, WSL distribution, named-pipe handle, or platform-specific command line.

Platform code supplies identity, storage locations, PTY/process behavior, endpoint creation, and lifecycle integration. Platform differences do not compile away the entire server or application.

### Workspace actor

One actor is the single writer of workspace structure and lifecycle metadata.

It:

- Validates and serializes workspace mutations.
- Allocates IDs and coordinates surface creation and removal.
- Commits split, ordering, naming, and lifecycle changes.
- Persists the workspace and broadcasts ordered revisions.
- Resolves concurrent requests against explicit revisions.
- Uses the durable-intent ordering and retained failed-pane policy defined in [Durable workspace mutations](#durable-workspace-mutations).

The actor must not parse terminal output, shape text, decode images, or wait synchronously for process termination or filesystem writes. Surface runtimes perform those jobs and report results through bounded channels.

### Surface runtime

Each surface owns its terminal engine and PTY lifecycle. Reader, writer, process-exit, and resize work must not hold the workspace actor hostage.

- PTY output feeds the authoritative terminal engine once.
- Engine-generated replies return to the same PTY.
- Damage produces sequenced screen updates.
- Outbound queues and retained terminal resources have explicit limits.
- A slow or disconnected client never stops the child process's output from being consumed.
- Blocking PTY I/O may use dedicated threads initially. Shared polling and thread parking are optimizations, not prerequisites for portability.

### Crate boundaries

Use a small Cargo workspace with actual dependency boundaries:

| Crate | Responsibility |
|---|---|
| `compi-protocol` | Shared process contract: IDs, wire DTOs, codecs, endpoint identity, local transport, paths, and diagnostics. No PTY or UI dependency. |
| `compi-daemon` | Workspace actor, terminal engine, surface runtimes, persistence, process supervision, and host adapters; builds `compi-daemon`. |
| `compi-client` | Daemon connection, replica recovery, interaction logic, diagnostic probe, and GPUI application; builds `compi` (and the development example `compi-probe`). |
| `compi-update` | Headless authenticated full-package updates: signed release metadata, download, activation and rollback; builds `compi-launcher`, `compi-update-worker` and `compi-release-metadata`. |

The protocol must not depend on the terminal engine implementation. Convert between engine internals and wire DTOs at the daemon boundary. Client replication consumes the wire contract, not a daemon `TerminalState` instance.

Keep PTY, terminal, transport, configuration, and platform concerns as focused modules inside their owning product crate. Extract another crate only for an independently consumed contract or shipped artifact. Installer code remains isolated from the product workspace.

## Platforms and process hosting

### Supported arrangements

| Environment | Baseline arrangement |
|---|---|
| macOS | Native GPUI client, native local server, Unix PTY, user's native shell. |
| Windows | Native GPUI client, native local server, pinned ConPTY runtime with the tested process-ownership adapter, PowerShell and WSL2 shell launch adapters. |
| Linux | Headless native server and native Unix PTYs, exercised in CI. Desktop client qualification follows. |

The current Windows product uses a native server that starts the user's PowerShell (PowerShell 7 when installed, else Windows PowerShell) on the host or, when chosen, a WSL2 shell. WSL is optional. This is a deployment choice, not a domain constraint; moving the server into WSL would be a separate decision, not a prerequisite for Mac support.

### PTY integration

Use `portable-pty` behind a narrow integration layer for native Unix spawn, read, write, resize, wait, and termination coordination. Retain the tested Windows ConPTY adapter unless a replacement proves equivalent process ownership and terminal behavior.

- Use a real PTY. Piped stdin/stdout is not a Unix implementation.
- Keep platform-specific process-group and descendant cleanup where required.
- Windows retains its suspended-before-job ConPTY backend with the pinned runtime: process-tree ownership and Kitty APC output must survive any `portable-pty` replacement. An alternative backend must implement the same host interface and pass the same behavior tests.
- Never make workspace objects conditional on the PTY backend.

### Launch contract

A launch description contains:

- Profile reference or executable and argument array.
- Working directory in the selected host's path namespace.
- Explicit environment overrides and approved inherited context.
- Initial rows and columns.
- Optional display name and non-secret process metadata.

Do not accept a single concatenated shell command as the universal launch API. Shell interpretation is explicit. Arguments and paths must survive spaces and quoting correctly.

Profiles resolve into host-specific executable, argv, cwd, and environment data at the launch boundary. The core does not inspect whether a profile is WSL or Unix to manage a session.

### Shell and environment fidelity

- macOS defaults to the user's configured native shell with platform-appropriate interactive/login behavior; it must not assume Bash.
- Windows starts the shell of Settings → General → Shell (`[shell] windows`): automatic for new installations (the daemon picks WSL for a Linux-only folder, else PowerShell, and stores the pick on the surface), WSL for installations that used Compi before it had the choice, or the one chosen. PowerShell is the user's PowerShell 7 (`pwsh.exe` on `PATH`, under `Program Files\PowerShell\7` or `7-preview`, or the Store's app alias) when installed, else Windows PowerShell. WSL uses the chosen WSL2 distribution and configured shell, Bash by default. Open shells keep theirs when the choice changes. At start the daemon warms what the workspace's shells need (WSL boot and shell bridge, PowerShell's files) in the background, and resolves each launch on its own thread so one shell waiting for WSL holds up no other.
- Linux defaults to the user's configured shell.
- Explicit profiles can choose a shell or directly launch a process without changing workspace semantics.
- Preserve shell startup files, job control, SSH agent access, credential helpers, locale, and normal environment behavior. The only startup-file edit Compi makes is the reviewed login-shell prompt block described under [shell prompt settings](#shell-prompt-settings).
- Terminal identity and required terminal variables are set deliberately and consistently with supported capabilities.
- Do not reorder PATH or inject startup commands to simulate correct cwd handling.
- On Windows, the default WSL shell replaces the Windows directories WSL appends to `PATH` (those on its drive mounts, present before startup files run) with one Compi-maintained directory of launchers for the same commands, in the same precedence. Bash otherwise searches every Windows directory through the drive bridge for each missing command and command completion. Windows programs still receive the Windows `PATH`; directories added by startup files are untouched; with `appendWindowsPath` disabled nothing changes.
- Long-lived servers receive a validated fresh launch context for new surfaces; they must not blindly reuse stale client-sensitive environment values.
- Logs and persisted state must not expose environment secrets.

### Working directories

- New surfaces inherit a valid current directory from the focused surface when available, otherwise the profile's starting directory or home.
- OSC 7 supplies cwd updates, with host/path validation and a last-known fallback.
- Resolve Windows paths to WSL paths at the WSL host boundary, using the selected distribution's `wslpath` behavior.
- `/mnt/c/...` remains a supported working location. No copy bridge, automatic repository relocation, or forced migration into a Linux filesystem.
- Mac paths remain Mac paths. Linux paths remain Linux paths.
- Invalid directories produce an actionable error or an explicitly accepted fallback, not a silent different project location.

### Shell-aware file navigation

File browsing shows the focused terminal's folder in that terminal's Files view (see Views in place below), in place of its canvas, not in the workspace sidebar. Directory listing and bounded descendant search run in the daemon using the surface's Unix/WSL path namespace; results carry folder/file distinctions and absolute shell paths. Search skips inaccessible descendants while reporting an inaccessible root. UI search is asynchronous and discards stale replies.

Default interactive Bash/Zsh launches load a bundled bridge from private shell-home files without editing user startup files. The bridge emits OSC 7 after startup and cwd changes, and `compi tree` / `compi z` request the Files view / in-pane project picker through a one-shot OSC action. Only a shell-origin request accepts a base64-encoded selected directory on its waiting TTY and invokes `builtin cd --` in that same shell; cancel sends an empty reply. `compi tree` shows the shell's folder in the terminal's Files view with **Enter folder** (also Ctrl/Cmd+Enter on a selected folder), which replies with the folder and shows the shell again; the client keeps the waiting pane (one at a time) and replies empty when the pane stops showing its Files view (flipped, closed, replaced, moved out or gone), when another shell's `compi tree` arrives, or on Esc with nothing else to dismiss. A request is handled before the window's next frame, which needs the window. Keyboard/palette browsing does not inject input into a busy terminal. Project history is bounded client state derived from reported directories; tabs and splits inherit the focused pane's latest valid cwd.

Views in place (protocol 29, `gui/workspace/views.rs`): a terminal leaf `LayoutNode::Pane` may carry one `view: PaneView { content, side }`, `content` a `PaneContent` (Files, Settings, Monitor, Browser, Chat or Review) and `side` `terminal` or `view`. The view shares the terminal's `PaneId`, so a window keeps the view's client state (editors, unsaved buffers, Settings and Monitor state) keyed by it on either side. The leaf stays a terminal: layout sizes it in cells and the PTY keeps the size of the pane whichever side shows; `has_content` and `GrowTab` ignore views. `ShowView { pane_id, content }` gives a terminal a view (replacing any) and shows it, `SetPaneSide` flips it, `CloseView` drops it, `UpdateContent` changes a view's content within its kind keeping its side, and `MoveViewToPane { pane_id, axis, geometry }` takes the view into a new content leaf placed second beside the terminal, as `OpenContent` places one; no process starts, ends or resizes, and each change is mirrored into `previous_layout` and merge records like `UpdateContent`. A shown view is drawn over the whole pane exactly like a content pane; nothing marks a hidden one. While the view shows, keys, text, IME, paste and the wheel go to it, never to the PTY, typing does not acknowledge program status, and the program hears focus-out (DECSET 1004), focus-in again when the shell shows while focused. **Toggle view** (`browse_files`, Cmd/Ctrl+Shift+E) flips a terminal with a view, and without one shows its shell's folder in a Files view. Esc that the view does not otherwise use (Files: after the editor, filter, Changes and diff; Settings: after popups, theme preview and list, highlight; Monitor: after search, selection, resource page, card highlight) flips to the shell (`escape_to_shell`). The pane menu offers, for a terminal carrying a view, **Show terminal** or **Show Files/Settings/Monitor**, **Move to its own pane** (the window moves the view's client state to the new pane and focuses it) and **Close Files/Settings/Monitor**; replacing or closing a Files view asks about its unsaved edits like closing a content pane. Workspace file format 6 adds the optional `view`; format 5 loads unchanged, and format-5 and older daemons ignore the unknown key and reach their version check, so no marking is needed.

`compi files [DIR]` and `compi edit [FILE[:LINE[:COL]]]` show folders and files from the command line in the caller's own pane. The caller is the selected pane (the shell context by default); content uses that terminal's `ContentEnvironment`. A terminal is in `wsl` when its `SurfaceInfo.distribution` (the WSL2 distribution a Windows daemon launched the shell in, recorded once it runs, also for the default distribution), else its WSL working directory's or profile's distribution, names one, and in `host` otherwise. Relative paths resolve against the calling shell's directory (`COMPI_SHELL_CWD` from the WSL bridge, the process directory on the daemon's own host, otherwise the terminal's reported cwd, or a content caller's root) and are normalised lexically in the environment's path syntax; the CLI checks no file existence. A terminal caller shows them in its Files view with one `ShowView` (`cli/content.rs` `place`): its Files view in the same environment keeps its tabs and is merged into, any other view is replaced, and nothing is sent when the view already shows exactly that. `files` makes DIR the root; `edit` adds and activates FILE's tab and keeps the root when it holds FILE, else uses the cwd when that holds FILE, else FILE's folder; an existing folder without `:LINE` browses instead. A files content-pane caller (`--pane`) gets the same change through `UpdateContent`, keeping its root for a file. It then asks the GUI host for `RevealFile` (show the view, show FILE, cursor on LINE, default 1; COL is ignored), `files` for `FocusPane`. A missing or failing GUI host never fails the command: the daemon change stands and the result reports `not shown`.

`compi settings [SECTION]` and `compi monitor [PAGE]` (`cli/view.rs`) show Settings or Monitor in the caller's own pane: a terminal gets `ShowView` (nothing is sent when it already shows exactly that), a Settings or Monitor content pane `UpdateContent`, and any other content pane exits 3 with `terminal_pane_required`. SECTION is a section label in lower case (`monitor` for the section saved as `performance`); PAGE is `overview`, `processes`, `cpu`, `memory`, `gpu`, `disk` or `network`. Without one the pane keeps the section or page its content of that kind shows, else General or Overview; an unknown name exits 2. The CLI then sends `FocusPane`; `--json` reports the `compi files` result plus `section` or `page`.

`compi command list` and `compi command run ID` (`cli/palette.rs`) reach every palette command from the registry in `commands.rs`. `list` needs no window: it reports the platform, and per command its id, label, category, effective shortcut (config overrides applied, `null` when unbound), platform default and description. `run` sends window control `RunCommand {pane_id, command}` (GUI handoff 10, which also adds `Response.disabled_reason`) to the window showing the pane's tab (`tab_not_shown` when windows are open but none shows it). The window refuses ids missing from the registry, selects the tab, focuses the pane, and runs the command through the palette's own path, so confirmations open as dialogs; a disabled command is reported with its reason and nothing is applied (`command_disabled`, exit 1); a busy window fails at once like zoom or float.

`compi monitor totals` and `compi monitor list` (`cli/metrics.rs`) open their own daemon connection and watch it like a Monitor pane, with no window: `totals` takes `WatchSystemTotals` and returns the host and either the newest sample or the `--history` span ending at it; `list` takes `WatchSystemMetrics`, waits for the first process sample with CPU values, sorts busiest first by Monitor's default, filters by `--search` and groups by app with `--group`. Either exits 1 with `no_sample` after 5 seconds without data. They do not clash with `compi monitor [PAGE]`, whose page names never include `totals` or `list`.

`compi diff [PATH[:LINE[:COL]]]` (`cli/diff.rs`) opens a changed file's diff from the command line, with the caller, environment and path resolution of `compi edit`. It reads `ReadGitChanges` for PATH's folder (Git is only read; files and the index never change); outside a work tree it exits 1 with `not_a_repository`, and a PATH listed in neither scope exits 1 with `no_changes`. The unstaged change wins over the staged one. PATH's tab is shown in Diff mode (`{"type":"file","path","diff":scope}`; a tab of the file already open switches mode in place, keeping its position) and activated in the caller's pane as `compi edit` places a file: a terminal's Files view keeps its root when it lies within the repository and holds PATH, else takes the repository's top level; a content-pane caller is used only when its root lies within the repository, otherwise the command exits 2. Without PATH, the caller's directory names the repository: a content-pane caller keeps its root, a terminal's Files view is rooted at the top level. The CLI then sends window control `RevealDiff {pane_id, path, scope, line}` (validated like `RevealFile`: line from 1, `path` a repository path) or `ShowChanges {pane_id}`, both added in GUI handoff 9. The window waits (until the deadline) to see the pane, for `RevealDiff` with the file's tab active in Diff mode at that scope, shows a terminal's view, focuses it and calls `open_diff(pane, path, Some(scope), line)`, which itself waits for a pane not yet drawn or read; `ShowChanges` waits for the pane to be drawn and switches its sidebar to Changes. `--json` reports the `compi edit` result plus `repo`, `path`, `scope` and `line` (or `repo`, `branch` and the number of `changes`).

`compi diff COMMIT [PATH[:LINE[:COL]]]` shows a past commit (protocol 31). `ReadGitCommit {environment, path, commit}` takes any revision passing `is_revision` (no leading `-`, whitespace, control characters or `:`; at most 256 bytes) and answers `GitCommitLookup`: `NotRepository`, `Unknown`, or `Found` with the full and abbreviated ids, first parent (`None` for a root commit), `merge`, summary, author, author time and its changes. The daemon resolves `rev-parse --verify --quiet --end-of-options <rev>^{commit}`, reads metadata with one `show -s`, and lists `diff-tree -r -z -M --no-ext-diff --no-textconv` name-status and numstat against the first parent (`--root` for a root commit), sorted by path and cut at `MAX_GIT_CHANGES`; each change has scope `Commit(id)` and the id as its stamp. File sides read `cat-file --filters <id>:path` (`GitRevision::Commit`) and `<id>^:path` (`GitRevision::Parent`, `Missing` for a root commit), ids checked by `is_commit_id`. A commit diff tab is the file's one tab in Diff mode with `"diff": {"commit": "<full id>"}` (validation refuses anything but a full id); it is read-only: no stage, unstage, hunk, discard or commit-box action applies. The client keeps each commit's lookup per pane, read once (commits do not change) when the window shows its section or a tab needs it, so restored tabs work after a restart; the working listing, gutter, folder-tree marks and "Changes N" count use working changes only. While shown, the commit sits above Unstaged and Staged in the Changes list as `<short> <summary>` (author and age on hover) with a × that closes the section and leaves its tabs open; the diff header shows a `<short>` chip and "`<short>` against its parent" (first parent for a merge; "the first commit" for a root). With one argument, a path listed among the working changes wins; otherwise a revision that resolves is a commit; otherwise `no_changes`. With two, COMMIT must resolve (`unknown_commit`, exit 1) and PATH must be among its changes (`no_changes`, exit 1). Placement is as for the working forms; the window gets `ShowChanges {pane_id, commit}` or `RevealDiff {pane_id, path, scope: {commit}, line}` (handoff 11). `--json` adds `repo`, `commit`, `short`, `summary` and the number of `changes`, or `path` and `line`. Workspace file format 7 writes commit diff tabs for older daemons as Edit tabs carrying `diff_commit` (ignored by format 6, so that daemon refuses the file instead of quarantining it) and restores them on load.

A content pane without an active tab shows its folder across the whole pane: a header with the folder name, an environment chip and the root path (the home folder as `~`: the client's own for a local host folder, `/home/<user>` or `/root` for WSL and remote ones; middle folders elided when long; the full path on hover), then a filter field and a lazily listed tree below the root (`ListContentDirectory` on a background thread, folders first, case-insensitive, stale replies dropped by root) with loading, empty and error states. While the pane holds the keyboard, arrows select and fold, Enter opens, and typing filters the rows to names containing the text, ignoring case, keeping the folders above each match; Backspace edits the filter and Escape clears it. The filter searches only rows already listed: it neither lists collapsed folders nor starts a search. Key hints sit in the filter field's tooltip, not a footer. Rows are compact (the terminal file tree's density) with indent guides, folder and file icons, a rounded highlight sized to the icon and name, ellipsized long names and dimmed dotfiles; the folder sidebar beside an open file shows the folder name over the same filter and tree. Clicking a file adds a `file` tab to the pane's `tabs` and makes it active through `UpdateContent`, so open tabs and the active tab persist in the daemon. With an active tab the pane shows a row of tabs (one per file, in order; a tab in Diff mode shows its change, see Changes and diffs below) (active highlighted, a dot while unsaved, a *Read-only* badge while not `writable`, × removes the file through `UpdateContent`, asking first when it is unsaved (see Unsaved edits below); the tooltip shows the full path and environment), the environment at the row's right end, a window-local folder sidebar toggled per pane and collapsed by default, and the GPUI Kit (`gpui-component`) code editor: syntax highlighting chosen by file name and extension, line numbers, built-in search (Ctrl/Cmd+F), no soft wrap, the terminal's font family and zoomed size. Environment captions (tab tooltips, tab row, folder header) read `host` or `WSL: <distro>`, prefixed with `SSH: <host>` when the window's `ConnectionTarget` is remote. The client keeps one editor per pane and open file, built when the file first shows from `ReadContentFile`. Text over 512 KiB opens with the plain-text language: with a 900 KB Rust file highlighting roughly doubled the cost of each keystroke, while a 334 KB file showed none. `too_large` and `binary` replies of kind `image` show the image, kinds `pdf`, `audio` and `video` show in a system web view page, and `too_large` text shows read-only a part at a time (all below); others show a placeholder (name, size, path, **Copy path**, and what the file is from its `FileKind`: an image larger than the 64 MiB image limit, else `Not a text file`) instead of an editor; read errors show an inline message and **Try again**. A file read as not `writable` opens a read-only editor; Ctrl/Cmd+S there writes nothing and shows a *read-only* banner offering **Save as…**.

Image files (`gui/workspace/content/image_file.rs`): a file whose read says `image` (PNG, JPEG, GIF's and WebP's first frame, BMP, ICO's largest entry, or SVG over the editor limit) and is at most 64 MiB is read whole with `ReadContentRange` in 4 MiB pieces on a background thread, failing if its length or modification time changes between pieces, and decoded there within the pasted-image limits (8192 pixels a side, 64 MiB decoded; a limit error names them, others say why). SVG is drawn by GPUI's SVG renderer at twice its own size (its `width` and `height`, px or pt, else its viewBox; 1024 px wide without either), its longest side at most 4096 px. The tab shows a bar with the pixel size (not for SVG), format, byte size and zoom, and −, Fit, 100% and + over the image, fitted to the pane but never enlarged; the wheel zooms about the pointer (about 1.2× to 1.4× a notch, 5% to 1600%) and dragging pans within the image's overhang. The inspector shares this view (`media::ZoomView`). The decoded image is the tab's while the file is open and leaves the GPU atlas with it: closing a 3000 × 2000 PNG's tab returned the preview's private memory to where it was before it opened. An SVG small enough to edit opens in the editor with **Edit / View / Diff**: View draws the editor's text (again whenever it changes, keeping the last drawing until the new one lands) and is the remembered mode as Read is for Markdown; **Read Markdown** (Ctrl/Cmd+E) toggles it, labelled View SVG / Edit SVG in the palette.

Large text (`gui/workspace/content/large_text.rs`): a `too_large` file of kind `text` (Markdown included, whatever its remembered mode) shows read-only, one part at a time, in a read-only editor (plain text, no soft wrap, selection, copy and the editor's own search within the part). A part is one `ReadContentRange` of at most 1 MiB on a background thread, cut so it holds whole lines: read forward (Start, Next) it ends after its last line break, all the way at the end of the file; read backward (Previous, End, which asks for the file's length first) it starts after its first line break, from the start at offset 0. A line longer than a part is cut before a character the read split, so the next part starts on a whole character; bytes that are not UTF-8 show as replacement characters. Only the shown part and its editor are kept. Line numbers show in the first part, where they are the file's; later parts have none. A bar says which bytes show ("1024 KB to 2.0 MB of 2.6 MB"), that the file is read-only and larger than the editor limit, *changed on disk since it opened* when a part's length or modification time differ from the first part's, and the error of a failed read; Start and Previous are disabled at the start, Next and End at the end.

Media files (`gui/workspace/browser_media.rs`): a `too_large` or `binary` file of kind `pdf`, `audio` or `video`, of any size, shows in a system web view page hosted like a Browser pane's (placed over the tab body every paint, hidden under the palette, dialogs, menus, the image inspector or a pane drag, clipped around floats above it, Compi chords forwarded) but with no toolbar and no URL in the daemon. The page loads from the `compimedia` protocol (`http://compimedia.localhost/` on Windows, `compimedia://localhost/` on macOS), which only that page answers and the page cannot leave; new windows are refused. `/file` serves the file's bytes through `ReadContentRange` on a background thread: a `Range` request (`bytes=a-b`, `a-` or `-n`; several ranges are treated as none) gets `206` with at most 4 MiB, a request without one the whole file up to 32 MiB (`200`) or its first 4 MiB (`206`), with the type from the extension, `Accept-Ranges: bytes` and `no-store`. A PDF opens `/file` in the web view's PDF viewer; audio and video open `/`, a page in the window's background and text colours with one `<audio>` or `<video>` element (`controls`, `preload=metadata`) on `/file`, which says when the web view cannot play the file. A page is created when its tab first shows as the active tab of a shown pane and stays while the file is open in that pane, hidden and paused (every `<audio>`/`<video>`) once its tab stops being active or its pane is not shown; closing the tab or the pane destroys it. A page that could not start says why in the tab (the WebView2 Runtime missing included).

Ctrl+S (Windows) or Cmd+S (macOS) saves with `WriteContentFile` and `expected` set to the version last read or saved, or none once a check found the file deleted, which creates it again; success records the new version and clears the dot unless the text changed meanwhile. `FileConflict` keeps the edits and shows a conflict banner: **Reload** reads the file again, discarding the edits (with unsaved edits it takes a second click), **Overwrite** sends `CheckContentFile` for the current version and writes expecting it (or none if it is gone), so another change in between shows the conflict again, and **Save as…** opens an inline path field filled with the file's path. Save as writes the text in the same environment without `expected`, so an existing path fails as "already exists"; on success `UpdateContent` swaps the tab to the new file, the editor moves to it once the pane lists it, and the original file is untouched. Other save failures show a dismissible message. While a file's editor is shown (the active file of a shown pane) in the active window, a watch tick sends `CheckContentFile` with the editor's version on a background thread when it comes into view or the window activates and every 2 s after, one check per file at a time and none while a save, reload or Save as move is under way; answers for an older version are dropped. `unchanged` updates only the read-only state. `changed` reads a clean editor again and replaces its text in place, keeping the cursor's line and column (clamped) and the scroll offset, with no banner; with unsaved edits, or if edits arrive during that read, a *changed on disk* banner offers **Reload** and **Keep mine**, which keeps the old version so the next save meets `FileConflict` (the same disk version does not raise the banner again). `missing` shows a *deleted on disk* banner and keeps the text. `window list` reports a content pane's files with unsaved edits (not those already discarded by **Don't save**) as `unsaved_files`, also for panes of tabs the window does not show, whose editors it keeps. Daemon I/O never runs on the UI thread.

Unsaved edits (`gui/workspace/unsaved.rs`): any action that would drop dirty editors of a window asks first, in one dialog in the confirmation style listing each file (name over folder and environment) with **Cancel**, **Don't save** and **Save**; Save has focus, so Enter saves, Esc (or the scrim or ×) cancels, Tab and the arrows move. The actions are closing a file tab, closing a content pane (no process confirmation) or a tab or workspace holding one (after *Confirm before closing* when that is on), moving a tab to another window (its editors live in the source window, which drops them after the move), and closing the window by its close button or a system request (`on_window_should_close` answers false while it asks); Quit, Restart daemon (after its own confirmation) and Settings → Updates restart cover the dirty editors of every window of the GUI host. **Save** saves each file with the normal save (`save_expected`, line endings kept) in the window that holds it; each save holds a ticket of one `SaveBatch`, and when the last ticket goes the asking window continues only if every save succeeded. A conflict, read-only file, I/O error or vanished editor cancels the action and leaves the file's banner or notice saying why; nothing waits on the UI thread. **Don't save** marks the editors discarded (excluded from prompts, `unsaved_files` and backups until edited again), deletes their backups and continues. Panes and files removed by someone else (CLI close after its own confirmation, another window) are dropped without asking and their backups deleted, unless the daemon run (`server_id`, `server_generation`) changed since the window last saw them, when the backups are kept. The `compi update` restart handoff does not ask: windows write every pending backup when the app quits, and the restored windows restore them.

Backups: each dirty editor's text is kept in the client data directory (`COMPI_DATA_DIR`, else the platform default) under `unsaved-edits-v1/<instance>/`, the instance directory named like `client-state-v1`'s (`instance-<name>`, `primary-instance` for Windows' unnamed instance, the hashed state instance of an SSH target), so `cargo dev` and the installed instance never share backups. Each (environment, path) has one JSON file named by the SHA-256 of both, holding `environment`, `path`, `base` (the `FileVersion` the edits started from), `endings`, `text` and `saved_at` (Unix seconds); a file whose content names another path is ignored. A write follows within 1 s of the first edit since the last one; one worker thread performs every write (temporary file, then rename), delete and read in order. Text over `MAX_CONTENT_FILE_BYTES` is not kept. A backup is deleted by a successful save, an undo back to the saved text, a discarding Reload and Don't save; closing windows and quitting write pending backups first. The first read of a file for a pane loads its backup on the same background thread: if it differs from the file the editor opens dirty with the backup's text and line endings and a dismissible note *Restored unsaved edits from <age>*, and if the file's version differs from `base` the editor keeps `base` as its version and shows the *changed on disk* banner; a backup equal to the file is deleted. Backups of files no pane of the instance has open are kept and listed, newest first, by palette **Recover unsaved edits…** (Files), which opens the chosen file beside the focused pane with `open_content_file`. Opening a window deletes backups older than 30 days, unreadable ones and leftover temporary files.

Keyboard ownership: a focused content pane, or a terminal showing its view, gives the keyboard to its active editor, or to the pane itself while it has no editor or after Escape or a click on its folder; Enter or a click returns to the editor. A keystroke interceptor resolves Compi shortcuts with `InputOwner::Editor` before the editor's own bindings, so every Compi command keeps its shortcut while the editor has focus, except the terminal's Copy, Paste and Select all, which the editor performs on its own text; all other keys, text input and IME belong to the editor. Content panes and shown views never register a terminal input handler or route keys to a PTY. Overlays take the keyboard back, and focusing a terminal showing its shell returns it there. `open_content_file(beside, environment, root, file, line, new_pane)` is the GUI entry for palette and link work: when `beside` is a terminal (with `new_pane`, only one carrying no view yet) the folder or file shows in its Files view, merged into a Files view of the same environment (tabs kept, the root moving to `root` or the file's folder when it does not hold the file) or replacing another view after the unsaved check; otherwise it reuses a same-environment content pane of `beside`'s tab whose root holds the file (preferring `beside`, then one with the file open, then the deepest root) unless `new_pane`, else splits `beside` with `OpenContent`; then it activates the file and puts the cursor on the 1-based line. Window control `RevealFile` waits (until its deadline) for the window to see the pane list the file, since `compi edit` sends it right after its workspace change, then shows a terminal's view, focuses the pane and reveals the line.

Files commands (palette category **Files**, `gui/workspace/files.rs`) work on the focused pane's folder in its own environment: a terminal's `ContentEnvironment::of_surface` and its directory (the latest OSC 7 report, else its WSL working directory, launch directory or profile directory; OSC 7's `/C:/…` form becomes `C:\…` for a local Windows host), normalised by `content_path::resolve`, the resolver `compi files`/`compi edit` share; or a content pane's environment and root. `CommandContext::files_reason` disables all three while a terminal's directory is unknown. **Files** (`show_files`) calls `open_content_file(beside, environment, Some(folder), None, None, false)`, so a terminal shows its folder in its Files view; in a content pane it instead shows that pane's folder (the sidebar when a file is open) and releases its editor so the folder has the keyboard. **New editor** (`new_editor`) is the same with `new_pane = true`: a terminal's Files view when it has no view yet, else a new content pane beside, also from a content pane. **Settings** and **Monitor** focus the window's existing one, showing a terminal's view that holds it, else open in the focused terminal's view. **Open file…** (`open_file`, `Ctrl+Shift+O` / `Cmd+P`) opens the palette scoped to Files (below); a chosen file calls `open_content_file(beside, environment, Some(folder), Some(file), None, false)` with the folder the palette captured when it opened, and never writes to the PTY. Search is the surface-keyed `SearchDirectory`: there is no environment-keyed search, and surface-keyed search reaches only `/` folders in the surface's distribution, so the palette uses the terminal's own surface, or for a content pane any surface whose environment matches its own. A native Windows host folder, or a content pane with no terminal of its environment, disables Open file… with `file_search_reason` and leaves the full palette without a Files group.

Terminal file links: Ctrl-click (Windows) / Cmd-click (macOS) on terminal text checks web links first (OSC 8 `http(s)` or plain URLs), then `viewport::file_link_at`: an OSC 8 `file://` hyperlink's percent-decoded path, or the whitespace-delimited word around the click on the soft-wrap-joined logical line, parsed by `file_location` as `PATH`, `PATH:LINE[:COL]` (trailing text such as `grep -n`'s is ignored) or `PATH(LINE[,COL])`, without surrounding brackets, quotes or punctuation, where the click lands on the location itself. A path needs a separator or a file extension with a letter; `://` words, colons other than a drive's, and shell metacharacters reject it. Only the syntactic check runs on press, which, like a web link, takes the click from application mouse reporting; there is no hover affordance for plain links. On release the path is resolved against the terminal's directory in its environment, `ReadContentFile` confirms a readable file on the background executor (one too large or not text opens as the editor's placeholder), and then `open_content_file(beside = the terminal pane, environment, folder if it holds the file, file, line, false)` reveals the line; an unresolvable or unreadable path only sets the window's error note.

### Content file access

Protocol 21 lets content panes browse, read, check, and save files in a `ContentEnvironment`: `host` is the daemon host's own absolute paths (Unix paths on macOS/Linux, drive or UNC paths such as `C:\project` on a Windows daemon; verbatim `\\?\` and device `\\.\` paths are rejected), and `wsl` selects a WSL2 distribution of a Windows daemon whose absolute Linux paths are reached through its `\\wsl.localhost` share with the file browser's segment validation. When the share refuses a path, because Windows cannot follow a Linux symlink there or because it denies drive mounts such as `/mnt/c`, the daemon retries on the native path `wslpath` resolves. A Unix daemon rejects `wsl`. Paths are at most 4096 bytes without NUL; the daemon does the work in its own process environment.

- `ListContentDirectory` returns the immediate children with the file browser's limits and ordering: directories first, then names.
- `ReadContentFile` replies with a `FileContent`. `text` carries UTF-8 text of at most `MAX_CONTENT_FILE_BYTES` (1 MiB), its `FileVersion` (the byte length and lowercase hex SHA-256), and `writable`. A larger file is `too_large` with its length, read no further than one byte past the limit and then its first `FILE_KIND_PROBE_BYTES` (8 KiB); bytes that are not UTF-8, or contain a NUL in the first 8 KiB, are `binary` with their length. Both carry the file's `kind` (protocol 34): `FileKind::of(path, head)` takes the extension and requires the leading bytes to agree (`image` with its `ImageFormat`, png/jpeg/gif/webp/bmp/ico/svg by signature; `pdf` by `%PDF-`; `audio` mp3/wav/flac/ogg/oga/opus/m4a/aac and `video` mp4/m4v/mov/webm/mkv/ogv/avi by container signature), else `text` when the head is UTF-8 without NUL (a character cut off at its end allowed), else `other`; a `binary` file is never `text`. Git's image sides use the same `ImageFormat` detection. Folders, special files and missing files are errors.
- `ReadContentRange { environment, path, offset, len }` (protocol 34) replies `ContentRangeRead { range }`: a `ContentRange` with the file's `len`, its modification time in nanoseconds since the Unix epoch (`modified`, 0 when unknown; with `len` it tells a reader taking several pieces whether the file changed in between), the `offset` and standard padded base64 of the bytes from there, at most `len` and `MAX_CONTENT_RANGE_BYTES` (4 MiB, about 5.3 MiB as base64 within the 8 MiB control frame), fewer at the end of the file and none from its end on. It opens the file like `ReadContentFile`, with the same errors. Measured on Windows: a 10 MiB WSL file in three pieces in about 0.85 s.
- `writable` says whether a save can replace the file, without changing anything. Unix asks `access(W_OK)`. Native Windows files, including `/mnt/<drive>` paths resolved to drive paths, report the read-only attribute; files that an ACL or sharing lock protects therefore read as writable and fail on save. The WSL share does not reflect Linux modes in attributes, so a share file is opened for writing without truncating it; Linux sees that as an open and close for writing (`IN_CLOSE_WRITE` for `inotify` watchers), which is why checks probe only when they read.
- `CheckContentFile` compares the file with the client's `known` version: `unchanged` or `changed` with the current version, both with `writable`, or `missing` when the path is gone or no longer a regular file. The daemon remembers the length, modification time, version and writability of up to 1024 recently read files, oldest evicted first; while the length and time match, a check returns the remembered version and writability without reading or probing the file, so a permission or attribute change alone shows on the next read or file change. It remembers a file only when its modification time was more than two seconds older than the read, so a same-length write within one coarse time tick (FAT's two seconds, NTFS's ~16 ms) is still caught; checks within two seconds of a save therefore read the file. A file now larger than the limit is `changed` with its length and an empty `sha256`, which no read or saved version has.
- `WriteContentFile` saves at most 1 MiB and replies with the version of the bytes written. With `expected`, the file's current bytes must still match it; otherwise, including when the file was deleted, it fails with `file_conflict` and leaves the file untouched. Without `expected`, it creates the file and fails with `file_conflict` if the path exists; a missing folder is an error. Saves within one daemon are serialized per file, so two cannot both pass the check.
- A save through a symlink writes its target and keeps the link. Read-only files fail to save rather than being replaced. Host saves write a sibling temporary file, flush it, and atomically replace the original: `rename` on Unix with the original mode (including the executable bit), and `ReplaceFileW` on Windows, which keeps attributes, ACLs, and streams. A file with several hard links, or on Unix one whose owner or group the daemon cannot reproduce, is rewritten in place instead. WSL saves always rewrite in place after the check because Windows cannot carry a Linux file's mode and owner across a rename on the share.

### Git changes

Protocol 22 lets a content pane review a repository's uncommitted changes; protocol 23 shows them as diff tabs beside file tabs. Reviewing only reads: every command runs `git --no-optional-locks -c core.quotepath=off -C <folder>` with `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0` and `GIT_LFS_SKIP_SMUDGE=1`, stdin closed and a 10-second deadline, so it never refreshes the index, takes `index.lock`, or downloads anything. `host` runs the host's `git` (without a console window on Windows); `wsl` runs `wsl.exe --distribution <name> --exec /usr/bin/env … git` inside the distribution. Protocol 24 adds explicit writes (below); protocol 25 adds the upstream with ahead/behind counts, the branch list, and switching and creating branches.

- `ReadGitChanges` takes any folder or file of the environment and replies `null` outside a Git work tree (including inside `.git`). Otherwise `GitChanges` carries the absolute top level (`rev-parse --show-toplevel`, with `\` separators for a Windows host), the branch (`null` when detached or unborn), the abbreviated `HEAD` commit (`null` before the first commit) and the changes of `status --porcelain=v2 -z --branch --untracked-files=all --renames`. The index side of a record is a `staged` change and the work-tree side an `unstaged` one, so a path can appear in both; untracked files and unmerged paths (`conflicted`) are unstaged; ignored files are left out. Line counts come from `diff --numstat -z --no-ext-diff --no-textconv -M`, with `--cached` for staged ones; binary, untracked and conflicted files have none. Unstaged changes come first, then staged, each sorted by path, at most `MAX_GIT_CHANGES` (5000) with `truncated` set when more exist or the 16 MiB listing was cut. Since protocol 25 it also carries the current branch's `upstream` (`# branch.upstream`, such as `origin/main`; `null` without one) and `ahead`/`behind`, the commits only on the branch and only on its upstream (`# branch.ab`; both 0 without an upstream or when the upstream branch is gone). The counts compare with the remote-tracking branch as last fetched: reading never fetches.
- Each change's opaque `stamp` changes whenever a side may hold different bytes: the `HEAD` and index modes and blob IDs (and the rename source) for staged changes; the index blob plus the work-tree file's length and modification time for unstaged ones, so a second edit of a modified file changes it. A client reloads only the changes whose stamp changed.
- `ReadGitFile` reads one side of `path`, relative to the top level `repo`, `/`-separated, without NUL or `..` components (a Windows host also rejects `\` and `:`). `head` and `index` are `cat-file --filters HEAD:<path>` and `:0:<path>`, filtered as a checkout writes them so line endings match the work tree's; `work_tree` reads the file like `ReadContentFile`, a symlink as its target. A side that does not exist (an added, deleted or untracked side, or a conflicted path's index) is `missing`. Images (`png`, `jpeg`, `gif`, `webp`, `bmp`, `ico`, `svg`, by extension and signature) of at most `MAX_GIT_IMAGE_BYTES` (4 MiB) are `image` with standard base64; other content follows the content-file rules for `text`, `binary` and `too_large`, reading no further than one byte past the limit.
- `ReadGitBranches { environment, repo }` (protocol 25) replies `GitBranchesRead { listing }`, a `GitBranches { branches, truncated }` for the top level `repo`, read like the changes with `for-each-ref --format=%(HEAD)%00%(refname)%00%(upstream:short)%00%(committerdate:unix) refs/heads refs/remotes`. A `GitBranch` is `{ name, current, upstream, remote }`: local branches by short name (`main`) with their upstream (`null` without one), remote-tracking branches as `<remote>/<branch>` with `remote: true` and no upstream; remotes' `HEAD` aliases (`origin/HEAD`) are left out. The checked-out branch (`current`; none when detached or unborn) comes first, then local branches, then remote-tracking ones, each by most recent commit and then by name, at most `MAX_GIT_BRANCHES` (2000) with `truncated` set when more exist or the 16 MiB listing was cut.
- `PaneContent.tabs` lists the pane's open tabs in display order, one per file, at most `MAX_CONTENT_FILES` (256): `{"type":"file","path"}` with an absolute path in the pane's environment, plus `"diff":"unstaged"|"staged"` while the tab shows that change (Diff mode) instead of the editor (Edit mode). A deleted file is a tab in Diff mode whose path no longer exists. `active` is one of them, mode included, or omitted when the folder shows; both are omitted when empty. `files()` gives every tab's path, `active_file()` the active tab's path in Edit mode and `active_diff()` its path and scope in Diff mode; `show(tab)` switches the file's tab to a mode in place, else appends it, and activates it. Protocol 22's `files`, `active_file` and `view` are gone: the daemon's workspace file moved to format 2, and a format-1 file is migrated when it loads (files become file tabs, the active file the active tab, a `changes` view an editor pane on its repository with nothing open). Protocol 25 removed protocol 23's separate `{"type":"diff","repo","path","scope"}` tabs: workspace file format 3 migrates each to the tab of `repo/path` in Diff mode, merged with that file's tab when one is open (the merged tab keeps the first one's place and the active one's mode, else Edit; the active tab follows).

Protocol 24 lets a client write to a repository, one explicit action per request: `GitWrite { environment, repo, action }` replies `GitWritten { result }`. `repo` is the top level (as `GitChanges.repo` gives it) and runs where reads run, Git for Windows for a WSL `/mnt/<drive>` checkout. Writes to one repository (keyed by where git runs) wait for each other in the daemon. A write runs `git -c core.quotepath=off -C <top level>` without `--no-optional-locks`, so it takes `index.lock` like any git command, with `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0` and `GIT_EDITOR=true` (LFS smudging is left to the user's configuration, so a restored file is real content), its input on stdin, and a 30-second deadline (120 s for a commit or a branch switch, whose hooks run). Paths are checked as `ReadGitFile` checks them and passed as `:(top,literal)<path>` pathspecs, at most 16 KiB of them per command line (a longer list runs as several commands); an empty list is refused. A failing git command is an `internal` error whose message is git's standard output and error, trimmed, keeping the last 4000 characters (hook output, `nothing to commit…`, a held `index.lock`). Actions (`{"type": …}`):

- `stage { paths }`: `add -A --`, staging modifications, additions and deletions; staging a conflicted path marks it resolved.
- `unstage { paths }`: `restore --staged --`; before the first commit `rm --cached -f -q --`, which only drops the index entries (`-f` skips `rm`'s check that the index differs from both the file and `HEAD`; the work tree is untouched).
- `set_index_lines { path, expected, lines, replacement }` stages or unstages part of a file. The daemon reads the filtered index text (`cat-file --filters :0:<path>`, the text `ReadGitFile` returns for `index`) and replies `stale` without writing unless its `FileVersion` (length and SHA-256) is `expected`. It then replaces lines `lines` (0-based, half-open; a line ends after its `\n`, and a last line may lack one) with `replacement` verbatim, stores the result with `hash-object -w --stdin --path=<path>`, which applies the path's clean and end-of-line conversion as `git add` would (so a CRLF checkout keeps LF in the index), and points the stage-0 entry at it with `update-index --cacheinfo <mode>,<object>,<path>`, keeping the mode from `ls-files -s`. A conflicted path (an entry at a stage other than 0), a path not in the index, a range outside the text and an index text over `MAX_CONTENT_FILE_BYTES` are `invalid_request`. Staging a hunk replaces its index lines with its work-tree lines; unstaging one replaces the index lines of a staged hunk with its `HEAD` lines.
- `discard { paths, untracked }`: `restore --worktree --` for tracked paths (back to the index, so staged changes stay) and `clean -f -q --` for untracked files.
- `commit { message, amend }`: `commit -q -F -` with the message on stdin and `--amend` when asked, never `--no-verify`; replies `committed { head, summary }` from `log -1 --format=%h%x00%s`.
- `last_message`: `log -1 --format=%B` without trailing whitespace, as `message { text }`; writes nothing.
- `switch_branch { name }` (protocol 25): `switch --no-guess <name>` when the local branch `refs/heads/<name>` exists or no remote-tracking branch does; otherwise, for a remote-tracking branch such as `origin/feature`, `switch --track <name>`, which creates the local branch `feature` tracking it (git refuses when `feature` exists). `--no-guess` keeps a bare name from creating a local branch out of a remote one. Never `--force`, `--discard-changes` or `--merge`: when local changes would be overwritten git refuses, the work tree and branch stay as they were, and git's refusal is the error.
- `create_branch { name }` (protocol 25): `switch -c <name>`, a new branch at `HEAD` (or the unborn branch renamed before the first commit), checked out; an existing name is git's refusal. Both branch actions first check `name`: empty, starting with `-`, rejected by `check-ref-format --branch`, or expanded by it to another name (`@{-1}`) is `invalid_request`, before any write.

Other actions reply `done`.

Changes and diffs (`gui/workspace/changes.rs`): every visible content pane reads `ReadGitChanges` for its root on the content watch tick, one read at a time, 2 s after the last finished (30 s while the folder is outside a work tree), so `repo_changes` stays fresh; an unchanged listing changes nothing. In a work tree the folder sidebar (beside an open tab) and the full-pane folder view get a compact **Files | Changes** switch with the number of changes; the mode is window-local per pane and not saved. Changes lists the branch (`detached at <head>`, `no commits yet`), the number of changed paths, the summed numstat `+A −R`, `Refreshing…` when a read takes over 300 ms, a list/tree toggle shared by the window, and `Unstaged N` and `Staged N` sections, foldable, each hidden when empty; rows show the status letter (M modified color, A/? added, D removed and struck through, R/C accent, T modified, ! error), the name, in list mode the folder elided in the middle, and right-aligned line counts; tree mode joins folder chains that hold only one folder and draws the files tree's indent guides. A clean repository shows `No changes`; a failed read shows the error and **Try again**. The Files tree marks the same listing: each new listing is turned once into a map from tree path (the pane's root joined with each name, as the tree builds paths) to a mark, so drawing a row is one lookup. A changed file still in the work tree ends its row with its status letter in the same colors (the unstaged change's letter when both scopes list it; deleted files have no row), and a folder holding a change, deletions included, ends with a quiet dot in the modified color. Hovering a marked file shows an **Open diff** button before the letter, which calls `open_diff(pane, path, None, None)`; a click elsewhere on the row still opens the file. Clicking a change shows it in its file's tab in Diff mode (the tab opens if needed) and shows the list as the sidebar. A tab in Diff mode shows a muted `file-diff` icon before its name and has the tooltip `path · working tree vs index` (`index vs HEAD`, `new file (untracked)`, `old → new · …`, `conflicted · working tree vs HEAD`); it closes with × like any file tab, asking only for unsaved edits. Its body is a header (path, kind, a `staged` chip for staged changes, `Unsaved edits not shown` while the file's editor holds unsaved edits, the counts under the current whitespace mode once built, and the baseline in words; the **Edit / Diff** switch, window-wide layout Auto/Unified/Split, whitespace exact → ignore space → ignore formatting, show all unchanged lines, **Stage**/**Unstage** and **Discard changes…**) over the diff. The **Edit / Diff** switch also sits in the tab strip while the active tab is in Edit mode. Edit returns the tab to the editor at the new-side line a third of the way down the diff (`DiffView::line_in_view`), disabled with its reason when the change deletes the file; Diff shows the file's change, unstaged first, at the editor's cursor line, disabled with its reason while the changes are read, outside a repository or for a file without changes. The editor and its unsaved edits stay loaded while the tab shows the diff. Only the active tab in Diff mode of a shown pane is read: both sides in parallel (Unstaged: index → work tree, untracked from nothing; Staged: `HEAD` at the rename source → index; conflicted: `HEAD` → work tree; a deleted side is `missing` without a read), with a quiet loading line after 150 ms; when the change's stamp moves the diff is read again and replaced in place (scroll, expanded context and find kept), and when the change is gone the tab stays and says `No changes`. A diff stays built while its file is open, so switching back to Diff is immediate. `open_diff(pane, path, scope, line)` shows a file's tab in Diff mode from anywhere (the unstaged change first when no scope is given; asked before the folder was read, it waits for the read) and scrolls to a new-side line once the diff is built. The palette's **Changes** (category Files) switches a content pane's sidebar to Changes; from a terminal it reads the folder's repository and does the same in the tab's content pane rooted at the top level, else opens one beside the terminal. **Diff this file** (Ctrl+Shift+D; a terminal keeps the key) toggles the active file's tab: to Diff at the editor's cursor line (`cursor_position`, 1-based), or saying the file has no uncommitted changes, and back to Edit at the line in view. With a tab in Diff mode active and the pane holding the keyboard, `[` and `]` show the previous or next change in list order in its file's tab: a file not open takes the current tab's place when that file was never edited, else opens beside it. `s`/`u` stage or unstage the whole file, Ctrl/Cmd+F finds in the diff, and other keys go to the diff first.

Branches and remotes (`gui/workspace/branches.rs`, `gui/workspace/remote.rs`): the Changes header shows a ghost `git-branch` button with the branch (elided past 40 characters), `detached at <head>` or `No commits yet`, then `↑A ↓B` for nonzero ahead/behind against the upstream, or a `no upstream` chip on a branch with commits but no upstream; the button's tooltip says `Up to date with <upstream>` and the like, and it spins while a switch runs. It opens the branch picker in the in-pane picker overlay of the file browser and `compi z` (`FileTree::branches`), as do the palette's **Switch branch…** and **Create branch…** (create puts its row first). The picker reads `ReadGitBranches`, hides a remote branch whose local branch exists, filters with the project jump's fuzzy score (ties keep the listing order), and adds `Create branch “query”` when the query passes a local `check-ref-format --branch` approximation and names no local branch. Enter or the header's Switch / Create branch control sends `SwitchBranch` or `CreateBranch` (the current branch only closes it); one write runs at a time. Done closes the picker and reads every pane listing the repository again at once; Git's refusal (the daemon message without its code) shows in the picker, or as the window notice if it was closed. **Fetch**, **Pull** and **Push** are header icon buttons and palette commands, disabled with a reason outside a read repository, for Pull on a detached HEAD or a branch without an upstream, and for Push on a detached HEAD or before the first commit. Each types `git fetch`, `git pull`, `git push` or, without an upstream, `git push -u origin <branch>` (branch shell-quoted when needed) and Enter: into a terminal of the editor pane's tab that is attached, Running, not on the alternate screen, whose foreground process is its shell (pane metadata) and whose directory is the repository (same distribution for WSL; `/mnt/<drive>/…` for a Windows host folder), focusing it; otherwise into a new terminal split to the right of the editor pane (below when it does not fit), launched in the repository with the folder's WSL distribution, typed once the new view attaches. No flags beyond these are ever added; nothing forces.

The diff body (`gui/workspace/diff_view.rs`) is its own GPUI view per file shown in Diff mode. `reveal_line(side, line)` scrolls a 1-based line a third of the way down, unfolding it if hidden, once the diff is built and sized; `line_in_view()` gives the new-side (else old-side) line a third of the way down. It builds the line diff (`crate::diff`) and the syntax highlighting of both sides (the editor's grammar from the path, `HIGHLIGHT_LIMIT`, and the window's GPUI Kit highlight theme) on the background executor, keeps the previous rows on screen until a build lands, and drops builds overtaken by a newer one. Layout Auto splits when the body is wider than 112 terminal cells and re-decides as the width changes; rows are rebuilt only when the decision flips, the context or the diff changes. Rows are a variable-height `list` in the terminal font: dim line numbers sized to the longest number, a `+`/`-` marker, added and removed lines tinted across the row with a 2 px bar at the left edge, changed words in a stronger rounded tint, faint indent guides through the leading whitespace of changed lines, formatting-only lines muted, the blank side of a split row shaded, tabs expanded to 4-cell stops and long lines wrapped inside their row or half (no sideways scrolling). A missing final newline on one side marks that side's last line `\ No newline at end of file`. Folds read `⋯ N unchanged lines` with the enclosing function and a hairline; a click reveals 20 lines toward the hunk below (above for the last fold), hover shows `↓`/`↑` and `all`, and Alt/Shift+click or `e` (all folds, again to collapse) reveal everything. `n`/`p` put the next or previous hunk a third of the way down and make it the current hunk; PageUp/PageDown/Home/End/Up/Down scroll. A hunk's **Stage hunk**/**Unstage hunk** button (Row size) shows only for the hunk under the pointer, the current hunk and a hunk whose write is running. It sits at the right end of the hunk's first row, on the new side, in a place every hunk's first row keeps whether or not the button shows, so text wraps before it and nothing reflows on hover. Shift+S/Shift+U click the current hunk's button (its tooltip shows the key); `s`/`u` keep staging the whole file. Ctrl/Cmd+F opens a find bar at the top right (smart case, live `3/12` count, Enter/Shift+Enter and the arrows step, Escape closes and returns focus); matches are tinted with the selection color, the current one outlined in the accent and scrolled to the middle, revealed from a fold when hidden. A live refresh keeps the first visible line (by side and line), the expanded context while the number of hunks is unchanged, and the find query and current match. Image sides (SVG included, rasterized by GPUI) show Before and After side by side (stacked when unified) on a checkerboard, scaled down to fit, with pixel size and byte size, and `Added`/`Deleted` for a missing side. Otherwise the body says why there is no line diff: `No changes`, `Only line endings changed`, `Only the newline at end of file changed`, `Only whitespace changed`/`Only formatting changed` under the ignore modes, `Too large to compare (2.4 MB)`, `Binary file · 12 KB → 14 KB` (`Added`/`Deleted binary file · …`), or `Changed from text to binary · …`.

### Shell prompt settings

The **Shell prompt** setting at the top of Settings → Terminal configures the user's own prompt provider, Oh My Posh or Starship, for Bash, Zsh and PowerShell. Compi has no prompt of its own, never installs a provider, and uses each style exactly as the provider defines it. All work runs in one of the daemon's shell environments: the local Unix account, the selected WSL2 distribution, the user's PowerShell on a Windows host, or the remote account behind SSH.

- **Detection** happens in the background; the main view shows only the controls, progress, and errors. Details list the target, the login shell, provider paths, startup-file lines that initialize a provider, install hints, and warnings, including a Windows-only Oh My Posh that WSL shells cannot use and a PowerShell execution policy that stops profile scripts. Styles are the user's current configuration, the built-in default, Oh My Posh themes (from its cache, `POSH_THEMES_PATH`, and Homebrew theme folders, or on Windows its install's `themes` folder, one entry per theme name with the first folder winning), and Starship presets. Fish and custom launch profiles are unsupported.
- **Picker** lists every style with its real rendered prompt after a quick success. The daemon renders up to 32 styles per request and the client fetches the list in batches. Previewing changes nothing; prompt, terminal theme, and layout stay independent.
- **Scope.** Applying always covers *Compi shells*: `~/.compi/prompt/compi.{bash,zsh}`, which the bundled bridge loads after the user's startup files; user files are untouched. *Also use outside Compi* additionally writes `~/.compi/prompt/normal.<shell>` and a marked `# >>> compi prompt >>>` block at the end of the login shell's `~/.bashrc` or `~/.zshrc`, rewritten in place so links and permissions survive; applying without it removes that block. Unrelated lines are never changed. Turn off removes every managed prompt.
- **Application.** New Compi shells load the applied prompt, and running Compi shells reload at their next prompt through a token file read by the bridge's prompt hook; Compi never types into a terminal. Shells outside Compi need a new shell.
- **PowerShell.** The daemon runs the providers and writes `~/.compi/prompt/{compi,normal}.ps1` itself, without a POSIX shell. The scripts and the profile block load as script blocks, which the execution policy does not stop. Compi's PowerShell bridge loads `compi.ps1` after the profile and, while PowerShell waits for input, reloads `live.ps1` when the token changes, restoring the profile's prompt and its `POSH_*`/`STARSHIP_*` variables first. *Also use outside Compi* writes the block into the current user's profile of the PowerShell Compi runs (`Documents\PowerShell` for PowerShell 7, `Documents\WindowsPowerShell` for Windows PowerShell). A profile that is not UTF-8 is refused rather than rewritten.
- **Plan, confirm, back up.** Every apply, turn-off, and restore is planned first, in the background, when its dropdown opens under the clicked style, **Turn off**, or the history row; the dropdown holds the confirm and Cancel, and the confirm waits for the plan. One dropdown is open at a time; Escape or Cancel closes it and writes nothing. Re-applying the current style and scope opens none. Only a change to the user's own startup file is shown, as a line diff. The plan carries a token over the files' current contents; execution with a stale token is rejected. Before writing, Compi backs up every managed file to `~/.compi/prompt/backups/<id>/` (newest 20 kept). Restoring returns Compi's files to that moment; in a user's startup file only Compi's block is restored, so later unrelated edits survive.
- **Live reload safety.** The bridge snapshots the prompt the user's startup files produced (PS1/PS0/PS2/RPS1, `PROMPT_COMMAND` or precmd/preexec hooks, the DEBUG trap, provider session variables, and ble.sh prompt options and hooks) before loading a managed prompt, restores that snapshot before each reload, and keeps its own hook last so providers read the real exit status. Under ble.sh the prompt loads from ble.sh's attach and pre-command hooks because ble.sh owns PS1 and `PROMPT_COMMAND` once attached.

### Monitor

The **Monitor** content pane (palette **Monitor**, protocols 28 and 29) shows the daemon host: what runs where the daemon runs, so a connected host shows that host's. It tiles, floats, moves and closes like any content pane. A navigation rail (icons only below 640 px) lists Overview, Processes and the hardware pages CPU, Memory, GPU, Disk and Network with live values, and ends with the host name, processor and uptime; the page shown is kept in the content (`MonitorContent { page }`), the range (1m, 5m, 15m, 1h) and pause are the window's own. Pause freezes what is drawn while samples keep arriving.

- Totals: from daemon start, a thread (`system_metrics/totals.rs`) samples every 2 s and keeps 1800 samples (an hour): CPU user and system shares (Mach CPU ticks, `/proc/stat`, `GetSystemTimes`), memory in the host's terms (macOS App, Wired, Compressed, Cached and Free from `host_statistics64` plus the kernel's pressure level; Used, Cached and Free elsewhere, cache from `/proc/meminfo` or the system file cache), swap, the system disk (the volume at `/` or the system drive: capacity reloaded every minute, read and write rates, bytes written) and network rates and totals over interfaces with a hardware address. `WatchSystemTotals` answers with `HostInfo` and the kept history, then sends every later sample in sequence order as the connection has room.
- Protocol 29 adds to each sample `gpu` (`GpuTotals`: name, utilization, memory used and total; `None` on Linux) and `MemoryTotals.available_bytes` (total minus used, so it matches Used). Only the newest sample carries `detail` (`TotalsDetail`): per-core busy shares (`host_processor_info`, `/proc/stat` `cpuN`, `NtQuerySystemInformation` for the sampler's processor group), user volumes (sysinfo's disk list reloaded every minute; macOS `/` and `/Volumes/*`, Linux without pseudo and system mounts and each device once, Windows every drive; the system volume first) and every interface with a hardware address (`NetworkTotals` is their sum). History is stored without `detail`; `SystemTotalsWatching` attaches the current one to its last sample and each `SystemTotalsSampled` carries it. GPU: macOS reads each IOAccelerator's `PerformanceStatistics` (Device Utilization %, VRAM or in-use system memory; the accelerator list refreshed every minute, about 20 µs a read); Windows reads PDH `GPU Engine` 3D and Compute utilization per adapter (capped at 100) and `GPU Adapter Memory` dedicated usage on its own thread, with name and memory from DXGI's non-software adapter with the most dedicated memory (type-checked only).
- Overview: CPU, Memory, GPU, Disk and Network cards (subtitle, big value, three figures, a pressure badge on Memory, a dot-history strip) that open their pages, and Memory by type as a ring with a legend; the GPU card says it is unavailable rather than showing zero. Dot columns are equal time buckets of the range: the mean for percentages, the peak for rates, rates scaled to the range's highest value with a floor (1 MiB/s disk, 128 KiB/s network); a missing sample is an empty column, never a zero. Colours come from the theme's ANSI palette (CPU blue, Memory green, GPU magenta, Disk yellow, Network cyan). Resource pages (`gui/workspace/monitor/resources.rs`) show figures and a tall history and, from the newest `detail`: CPU a per-core grid of bars in host order (rows balanced); Memory in use, available, total, swap and pressure beside Memory by type; GPU utilization and a memory bar; Disk a Volumes table (name, removable chip, mount point, file system, used of total over a bar, available); Network an Interfaces table (down, up, received, sent; busiest first). Narrow tables drop their least important columns first (`monitor::fit_columns`, shared with Processes).
- Layout (`monitor/layout.rs`, pure): the page is padded 24 px (16 below 480), its content at most 1280 px and centred, with 16 px gaps (12 below 480). The Overview takes the most of 3, 2 or 1 columns whose cards stay at least 264 px, each card exactly `floor((content − gaps) / columns)` wide, and places its seven cards as a full rectangle in nav order: three columns CPU · Memory · GPU / Disk · Network · Memory by type / Memory by app across; two columns CPU · Memory / GPU · Disk / Network · Memory by type / Memory by app across; one column in that order (without Memory by type, Memory by app takes its place). Cards in a row are equal height with their strips aligned at the bottom; below 300 px a card is compact (smaller value, the badge under the subtitle). Figures are an equal grid that truncates, never wraps. Memory by type puts its legend beside the ring from 480 px, under it below. Keyboard moves follow the drawn grid.
- Memory by app: memory summed per app over every process, the largest seven apps and Other as a squarified treemap (`monitor/treemap.rs`); a tile shows the icon, name and memory when it has room, the icon alone when smaller. Clicking a tile opens Processes with that app expanded and selected.
- A window keeps one totals watcher while any Monitor pane is shown, one processes watcher while one is on Overview or Processes, and one icon fetcher alongside it; each stops 2 s after it is no longer needed.

Processes:


- The daemon samples only while a connection has sent `WatchSystemMetrics`: one collector thread (`system_metrics.rs`) for every watcher, started by the first and stopped with the last. A sample is taken at once, 0.5 s later (the first with CPU values) and then every 2 s. Each connection is sent the newest sample whenever it has room (`SystemSampled`), never a backlog, and each process's name, command line (cut to 2 KiB), executable, user, owner and app flag only in the first sample that carries it on that connection; `ProcessTable` keeps them on the client.
- A process is named by `(pid, start time)`. CPU is a percentage of one logical CPU over the interval, shown as a share of the whole machine; memory is resident memory (working set on Windows); `None` is unavailable, never zero. Threads come from the platform (`proc_pidinfo`, ToolHelp, `/proc/<pid>/stat`).
- macOS withholds other users' processes from a non-root daemon. Their owner, resident memory, CPU (the kernel's decaying average) and CPU time come from set-user-ID `/bin/ps`; their threads stay unavailable and the row is marked restricted.
- Owners: the daemon's own user, system (macOS accounts below 500, Linux below 1000 and `nobody`, Windows service accounts and session 0) or another user. Apps: on macOS the main executable of an outermost `.app` bundle outside `/System/Library` (Finder excepted); on Windows a process with a visible, titled, unowned top-level window; unknown on Linux, where the Apps filter is hidden.
- The Processes page searches name, command line, executable, user and PID; filters All / Apps / My processes / System; sorts by any column (CPU descending by default), unavailable values last in either direction and ties by name then pid; keeps the selection by `(pid, start time)`; and holds the row order while the pointer is over the table, re-sorting when it leaves.
- Apps: each process's details name its app (`AppGroup`): on macOS its outermost `.app` bundle, so helpers, XPC services and nested bundles join their app; elsewhere its executable. **Group by app** (on by default) shows one row per app with its icon, a process count and the sums of its shown processes (unavailable values skipped; a dash when all are), expanding to its processes; a one-process app is a plain row. A search matching the app's name keeps all its processes, otherwise only matching ones; filters apply per process (`monitor/apps.rs`).
- Icons: `GetAppIcon { group_id }` answers `AppIcon` with a PNG of at most 256 KiB. macOS reads the bundle's `Info.plist` for its icon file and takes the smallest PNG at least 64 px wide from the `.icns` (agents without an icon file have none); Windows draws the executable's first icon at 64 px and encodes it (type-checked only); Linux has none. The daemon caches per app; the client fetches only icons it draws, on its own connection, and draws a tinted initial where there is none.
- Workspace file format 5 stores a Monitor leaf as a Settings leaf marked `shows: monitor`, with Settings' placeholder `environment` and `root`, so format-3 and format-4 daemons read the file far enough to refuse it instead of quarantining it.

Inspector and quitting (protocol 32):

- Selecting a process shows the inspector at the right of a page at least 720 px wide (320 px wide), else Enter, a double-click or **Inspect** opens a full-page detail view with **Back** (Esc goes Back first). It shows the identity (icon, name, PID, start time and running time, user, owner, app), state, working directory, executable, full arguments, parent and children (derived from `parent_pid` over the sample; clicking one selects it) and CPU and memory sparklines. History is the client's: a window-wide ring of each live process's last 150 samples (5 minutes at 2 s), dropped when the process leaves (`monitor/history.rs`). `InspectProcess {source, pid, start_time}` fills in what samples leave out (`ProcessInspection`: state, working directory, arguments cut at 64 KiB), asked when the selection changes and every 10 s while shown; the daemon checks the start time first and answers `None` for a gone or reused PID (macOS `proc_pidinfo`/`KERN_PROCARGS2`, Linux and WSL `/proc`, Windows without state).
- **Quit…** and **Force quit…** (inspector buttons and the row's right-click menu, with Inspect, Open terminal, Copy PID and Copy command; never for an app row) confirm first, Cancel focused, saying when the process runs in a Compi terminal. `QuitProcess {source, pid, start_time, force}` rechecks `(pid, start time)` immediately before signalling and signals that one PID only, never a group: Unix SIGTERM or SIGKILL (`EPERM` → `Denied`, `ESRCH` → `Gone`); Windows one handle whose creation time is checked, then `WM_CLOSE` to its visible unowned top-level windows (`NoWindow` when there are none) or `TerminateProcess`; WSL a one-shot script that rechecks `/proc/<pid>/stat` and runs `kill`. PID 0, PID 1, the daemon and its ancestors are `Refused`.
- `ProcessDetails.surface` names the Compi surface a process runs in: its PTY session (Unix `getsid`), its job (Windows `IsProcessInJob`) or, in WSL, a session whose leader is a surface's bridge `shell_pid`. **Open terminal** selects that surface's tab, shows its terminal side and focuses the pane.

Sources and columns (protocol 32):

- `MonitorSource` is `Host` or, on a Windows daemon, `Wsl {distribution}`; `ListMonitorSources` lists the host then each WSL 2 distribution, and every watch, inspect and quit names one. Each Monitor pane keeps its source in `MonitorContent.source` (omitted for the host); the header offers a source menu when there is more than the host, and feeds are kept per source so totals and PIDs never mix. A WSL source runs `assets/compi-monitor.sh` (POSIX `sh`, `awk` and `/proc`, no Linux binary) as one long-lived `wsl.exe --distribution D --exec /bin/sh -s stream` per distribution, shared by its watches, started by the first and killed with the last, restarted after 5 s if it dies; it prints a host line, then every 2 s a sample of `/proc/stat`, `/proc/meminfo`, `/proc/diskstats` and `/proc/net/dev`, mounts every 30th sample, and processes (details once per process), parsed by `system_metrics/procfs.rs` and `wsl.rs`. Start times are boot time plus start ticks over `CLK_TCK`, as sysinfo reports Linux hosts. A distribution's totals history starts with its collector; GPU and app icons are unavailable there. A window connected over SSH monitors that daemon's host and sources; another host than the window's connection is not offered.
- The Processes table's columns resize from the seam at a heading's right edge (48 to 480 px; Name takes what is left, at least 160 px), move by dragging a heading (Name stays first) and hide or show from the headings' right-click menu (Name cannot be hidden; **Reset columns**). The layout is the window's `ClientState.monitor_columns` (sanitized, copied to torn-off windows); narrow panes still drop User, Threads and CPU time from the visible columns.
- CLI: `compi monitor sources`, `--source host|wsl:NAME` on `monitor [PAGE]`, `totals`, `list`, `inspect` and `quit`, `compi monitor inspect PID` and `compi monitor quit PID [--force]` (interactive confirmation, no bypass; `process_gone`, `permission_denied`, `no_window`, `refused`, `no_process`).

### Browser

The **Browser** content (palette **Open browser**, `compi browse URL`, protocol 33, workspace file format 8) shows a web page in the system web view: WebView2 on Windows, WKWebView on macOS, through `wry` (`gui/workspace/browser.rs`). It tiles, floats, moves and closes like any content pane. A terminal can also hold it as its view: a dev-server card or Ctrl/Cmd-click on a local web link shows the page in place of the shell, which keeps running. Toggle view switches back without destroying the page; closing or replacing the view destroys it. `compi browse` still opens beside the terminal.

- Content: `BrowserContent { url }`, at most `MAX_BROWSER_URL_BYTES` (8 KiB), an `http`, `https` or `file` URL or `about:blank`, without whitespace or control characters; other schemes (script, data, mailto) are refused by every host. The URL follows the page: when a load finishes at another URL the window sends `UpdateContent`, one at a time, and when the daemon's URL changes from elsewhere (the CLI, another client) the page loads it. History, cookies, storage and scroll position are the web view's; each instance has one persistent profile in `<data dir>/webview`.
- Pages: a window creates a page for each Browser pane in its visible tabs, outside any update of the window (creating a WebView2 runs the Windows message loop, from which GPUI runs its other work) against the window's raw handle. The first page of a process waits for the web view to start (about 0.5–0.9 s measured on Windows); later ones about 40 ms. A page that cannot start shows why in its pane and is not retried until the pane leaves and returns. A page is dropped, and its web view destroyed, when its pane closes or its tab leaves the window.
- Placement: the page is a child window of the GPUI window, above GPUI's content. On Windows that needs GPUI's DirectComposition target created non-topmost; `vendor/gpui-pre-windows` is gpui-pre-windows 0.3.8 with that one change (`[patch.crates-io]`). The pane draws its toolbar and leaves the rest to the page, which takes the body's window bounds every frame it is painted, so it follows splits, floats, zoom and landing animations. It hides while its pane is not drawn, while its pane shows a failure notice, and while the palette, a dialog, a menu, the image inspector or a pane drag is open. Float frames, the window's error banner (with its margin) and Compi's tooltips (`controls::tooltip`, Kit's popup included) above a page are cut out of it with a window region on Windows; tooltips find their window's pages through a per-window registry of weak page references. Elsewhere a float or the banner hides the page while it overlaps, and tooltips stay under the page rather than hide it.
- Toolbar: Back and Forward (disabled with nowhere to go), Reload, which becomes Stop while a load is in progress, and the address field. A 2 px accent bar under the toolbar marks a load; on Windows from the moment the navigation starts (WebView2 `NavigationStarting`), elsewhere once content arrives (wry's start event). While loading, the field shows the address being loaded; the daemon's URL changes only when the load settles, so a stopped load leaves it at the page that stayed. The field is the page's address (empty on a blank page) unless being edited; Enter goes there (`BrowserContent::from_typed`: no scheme means `http://`), an address the pane may not show leaves the page and shows why under the toolbar, and Escape restores the page's address. Focus arriving at a Browser pane on a blank page (**Open browser**, `compi browse` without a URL), or its page going back to blank, puts the keyboard in its address field.
- Home page (`workspace/browser_home.rs`): a pane whose page is `about:blank` with no failure, or whose page is not yet created while the daemon holds `about:blank`, hides the page and draws Compi's home in the pane body: the eye mark (`brand::paint`) in the theme's accent, "Where to?", **Running here** and **Recent**, or a one-line hint when both are empty. A load from home keeps it, with the loading bar, until the load settles; then the page shows and, when its pane is focused and the field not edited, takes the keyboard. The initial blank load is in the web view's history, so Back from the first page returns home.
  - **Running here**: at most 6 loopback addresses (`localhost`, a name under it, `127.x.x.x`, `[::1]`; `0.0.0.0` and `[::]` open as `localhost`; a bare `/` path dropped) found in the running terminals of the home pane's workspace, its own tab first (labelled "This tab"), then the others in order, hidden tabs included, labelled by tab name. A background thread asks the daemon for each terminal's screen and history (`inspect_surface` with scrollback, on its own control connection), joins soft-wrapped rows, takes `http`/`https` tokens through `from_typed`, newest first, keeps the first 24 and drops those nothing accepts a TCP connection at within 200 ms (from the client, as the page would reach them). It runs when a home page appears and every 5 s while one has the keyboard; the list is forgotten when none is drawn.
  - **Recent**: `ClientState.recent_addresses`, the window's last 5 addresses, one per site (scheme, host and port; a `file:` URL is its own), newest first, recorded when a page settles without failure on a non-blank address, copied to torn-off windows. Sites listed under Running here are left out.
  - A row loads its address in the pane (`browser_go`, also Enter in the field).
- Pasted addresses: `from_typed` (the field and the CLI) first drops zero-width characters and carriage returns, joins a URL wrapped over lines, takes the first `http`, `https` or `file` URL out of surrounding text (`Local:   http://localhost:5173/`), and strips quotes, backticks, angle brackets, Markdown link syntax, trailing sentence punctuation and unmatched closing brackets around it. `//host` means `http://host`. `validate` refuses an `http` or `https` URL without a host, or whose host holds characters no host can (`http://<https://…>`, `http:///Users/…`).
- Failures (Windows; wry reports no failed loads on macOS): a load that fails replaces WebView2's error page with Compi's notice: "Couldn't open URL", a reason from the web error status (nothing answered, host not found, timeout, connection closed, certificate, or "Is something listening at that address?" for the unspecific status a refused local port reports), and **Retry**, which loads the failed URL again. A load Compi stopped is not a failure. A new load from a failed page shows "Opening URL…" until content arrives. A missing WebView2 Runtime shows its own notice with a link to Microsoft's download page.
- Titles: the page's title names the pane in a float's title and the tab menu once known; until then, while a failure notice covers WebView2's error page and on the home page, the URL's host, a `file:` URL's file name, or "Browser" for a blank page.
- Commands (palette and `compi command run`, Panes, for the focused Browser pane): `browser_back`, `browser_forward`, `browser_reload` (Stop while loading, Retry on a failure notice), `focus_address_bar`.
- Keyboard (Windows): clicking into a page focuses its pane; focus arriving at a Browser pane gives its page the keyboard, and focus leaving returns it to GPUI. While a page has the keyboard, Ctrl+L and F6 move it to the address field; Ctrl+Shift or Alt with a key (except Alt+Left/Right, the page's back and forward), and Ctrl+Tab, Ctrl+T, Ctrl+W and Ctrl+Comma, go to Compi (WebView2 `AcceleratorKeyPressed`); other keys stay with the page.
- Keyboard (macOS): the window's first responder is the record of whether a page (or a media page) has the keyboard; GPUI's view does not accept it from a click, so Compi hands it back with `focus_parent` when focus leaves the page's pane, the address field takes the keyboard, an overlay opens, or the page hides or is dropped. Each frame, a page that newly holds it while another pane (or the address field) is focused was clicked: its pane takes focus; an `NSEvent` local mouse-down monitor asks for that frame. If the window itself holds the keyboard (AppKit's state after the view holding it left, where every key beeps), the frame gives it back to GPUI's view. Cmd chords reach GPUI through `performKeyEquivalent` while a page has the keyboard.
- Navigation: the page may go only where a Browser pane may point; a request for a new window opens in the page instead.
- CLI: `compi browse [URL] [--down]` splits a Browser pane beside (or below) the selected terminal; against a Browser pane (`--pane`) it navigates that pane. Without a scheme `http://` is assumed (`localhost:3000`); without a URL the pane opens on the home page, with the keyboard in its address field, where a link with `?`, `&` or `#` can be pasted without shell quoting. `pane list/show` report `"type": "browser"` with the content. `window list` adds each shown Browser pane's `page`: `url` (where the page is), `title` (none on the home page), `loading` (where a load in progress is going) and `error` (why the last load failed, or why no page could start), each omitted when empty; `page` is omitted while the page is being created.
- Workspace file format 8 stores a Browser leaf as a Settings leaf marked `shows: browser`, as format 5 does Monitor, so older daemons refuse the file rather than quarantine it.

## Local transport and protocol

### Transport

Expose a small stream boundary with three transports:

- Unix-domain sockets on macOS/Linux.
- Current-user-restricted named pipes on native Windows.
- An SSH stdio relay started as `ssh -T ... compi-daemon --server-stdio`; authentication, host-key policy, and tunneling remain OpenSSH responsibilities.

An existing local-socket library may provide mechanical plumbing, but security and lifecycle behavior must be verified on each OS. A common API does not establish authorization by itself.

- Restrict local endpoints to the current user through permissions/ACLs and applicable platform peer checks.
- Store local endpoints in private, platform-appropriate locations.
- Enforce one server per user and instance with race-safe ownership.
- Recover stale endpoints only after confirming the previous owner is absent.
- Remote targets use `[user@]host[:port]`, batch mode, a bounded connection timeout, and the remote host's own instance namespace and private storage.
- Baseline operation opens no Compi network listener, stores no SSH credentials, and never treats a remote relay as a local peer.
- TCP listeners, automatic remote discovery, cloud relays, and cross-machine workspace synchronization remain separate scope. Loopback is not treated as inherently authenticated.

### Wire contract

Retain typed length-prefixed framing where practical:

```text
u32 payload length | u8 message type | payload
```

The frame uses a little-endian `u32` payload-byte count excluding the five-byte header. The protocol crate enforces 8 MiB for control frames (protocol 22; a 1 MiB content file fits even if JSON escapes every byte, and a 4 MiB image's base64 fits), 128 MiB for screen frames, and 16 MiB for other frame kinds; oversized frames are rejected before allocating their payload.

Use readable JSON for low-rate control messages and compact binary screen payloads. Preserve useful existing binary work; do not regress to JSON grids or introduce a second encoding stack merely to mirror another project.

- Hello negotiates protocol version, capabilities, server identity, and server generation.
- Request IDs correlate replies; workspace revisions order structural updates.
- Separate ID types distinguish sessions, tabs, panes, surfaces, process lifetimes, durable clients, client connections, and mutations.
- Unsupported peers fail explicitly. Incompatible state is never decoded speculatively.
- Workspace hierarchy changes used a deliberate migration/version boundary from the old session-equals-shell model.
- Control and screen traffic are distinct logical classes. Separate connections are optional, not a requirement.
- A shared connection must bound screen traffic and prioritize input/control without corrupting ordered state.

**Current implementation distinction:** Protocol 18 `Hello` exchanges and checks the exact protocol version only. Server identity and generation are supplied by workspace/terminal messages, not negotiated in `Hello`; capability negotiation remains a requirement rather than a shipped handshake field.

### Replication

- Attach returns a snapshot with an authoritative sequence baseline.
- Deltas describe changed rows and required cursor, modes, title, graphics, and history metadata.
- Each delta identifies the state sequence it depends on. Coalescing must not turn valid skipped intermediate frames into undetectable corruption.
- A sequence gap requests a fresh snapshot and discards uncertain updates.
- Reconnect verifies the complete terminal identity key and history epoch before restoring selections or cached history, as defined in [Process lifetimes and terminal identity](#process-lifetimes-and-terminal-identity).
- History is fetched in bounded pages and cached locally; first paint does not require transferring all retained history.
- Resize/reflow invalidates or remaps history and selection anchors explicitly. Today the client keeps the reading position by row text and, when no row matches because the terminal or the program rewrapped the text at the new width, by the run of words from the reading row (each history read at the width its rows were wrapped at); a clear-and-reprint within a second of a resize waits up to that second for its reprint.
- Visible panes receive active screen streams. Hidden work receives lightweight status/title updates without unnecessary continuous grid transfer.
- Queue overflow is handled by recoverable snapshot resynchronization, not unbounded memory or silent dropped keystrokes.

**Current implementation distinction:** Screen snapshots/deltas currently include bounded scrollback directly and expose no on-demand history-page RPC or history epoch. The page and anchor rules above specify the intended stronger replication contract.

The baseline supports one controlling attachment per surface. A client can control all visible panes. A second client requesting an already-controlled surface receives an explicit conflict with a safe detach/open-other-work path. No silent resize fights or takeover. Multi-viewer semantics may extend this later.

## Terminal engine and rendering

### Engine decision

Retain Compi's existing `vte` plus custom `TerminalState` as the initial platform-independent terminal engine, extracted and tested without Windows or GPUI dependencies.

Platform independence does not require replacing it with `alacritty_terminal`. A mature replacement can be evaluated if real compatibility or maintenance evidence warrants it. Any replacement must preserve required terminal behavior, graphics support, reflow, tracing, and deterministic regression coverage.

Do not rewrite the engine at the same time as the workspace and platform migration without a demonstrated blocker.

### Required terminal behavior

- Unicode graphemes, combining marks, wide cells, emoji, and correct copied text.
- ANSI colors, attributes, cursor shapes, cursor visibility, and save/restore.
- Synchronized output (DEC mode 2026): while an application holds it, the server sends no screen update and publishes one delta when the mode ends, at most 150 ms after it began, or on resize, alternate-screen switch, full reset or process exit.
- Main/alternate screens, margins, origin mode, scrolling regions, insertion/deletion, wrapping, and erase operations.
- Resize and logical-line reflow without corrupting history or selection.
- Bounded server scrollback and bounded client history caches.
- Bracketed paste, application cursor/keypad modes, modified/navigation/function keys, and job-control input.
- Mouse reporting, focus reporting, wheel behavior, and Shift selection override.
- Alternate scrolling (DECSET 1007, enabled by default): whole wheel lines become normal/application-cursor Up/Down keys in the alternate screen without mouse reporting. Per-pane signed fractions accumulate; mouse reporting has priority, and Shift overrides it with local scrolling. Optional JSON `Input.alternate_scroll` defaults false and is omitted for ordinary input. Only synthesized arrows set it; the daemon accepts them only while alternate screen is active, mouse reporting is off and 1007 is enabled. This additive field leaves protocol version and binary screen frames unchanged; an older daemon ignores the field and receives valid arrows, without 1007-disable support.
- OSC 7 cwd, OSC 8 hyperlinks, validated Ctrl/Cmd-click web-link detection across wrapped logical lines, Ctrl/Cmd-click file paths (`path:line[:col]`, OSC 8 `file://`) opening in a content pane, and bounded write-only OSC 52 handling.
- OSC 7501 program status ([Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status), revision 0.4): feature-detection replies, at most 64 records per terminal (least recently updated evicted), the protocol's size limits, and its lifecycle. A shell prompt or process exit drops `idle`, `working` and `blocked` records; `done` and `error` stay until replaced, cleared, acknowledged by the user, or the pane closes. The shell prompt is the Compi shell bridge's OSC 133 `A` carrying the shell's pid as `aid` (the pid it reports with OSC 777 `compi;pid`); prompt marks from programs inside the shell, such as Pi's, end nothing. A full reset removes every record; soft reset and screen switches do not. Clients receive records only after `WatchProgramStatus`: the current set at once, then each terminal's latest records at most every 100 ms.
- OSC strings are bounded before parsing: 4096 bytes for OSC 7501 and the largest OSC 52 payload for any other; longer strings are dropped unparsed up to their terminator.
- Kitty graphics with bounded transfers, decoding, placements, deletion, clipping, resize, and reattachment behavior.
- Required device-status and color replies generated by the server-side engine.
- Categorized, rate-limited diagnostics for unsupported or rejected sequences.

Escape sequences are untrusted process output. Hyperlink opening validates schemes and requires user interaction. OSC 52 obeys user policy, never exposes clipboard reads, and is routed only to an appropriate controlling client. Replayed snapshots must not replay clipboard or bell side effects. Program status text is refused when it contains control characters and is never markup or written back to a program; clients must say which terminal a record came from.

### Graphics retention and transport

- Each surface admits at most 64 MiB of retained base64 image data and pending-transfer reservations. Individual decoded images and each visible pane's decoded cache are bounded to 64 MiB. A raw 3840×2160 RGBA image is 31.64 MiB and occupies 42.19 MiB as retained base64.
- Capacity pressure may reclaim unreferenced images, never pixels referenced by retained placements. Rejected transfers return Kitty errors without replacing previously committed pixels or placements. Immutable payloads are shared between snapshots; placement-only updates do not retransmit image pixels.
- Decoded images are requested only for visible placements. Offscreen cache entries and their native sprite-atlas textures are released independently of authoritative image retention. Saturated decode queues retry without requiring reconnection.
- Protocol 26 retains the bounded screen frames (up to 128 MiB), an 8 MiB control-frame limit, on-demand runtime metrics, and protocol 12 remote image uploads. Uploads have a 64 MiB per-image limit, 256 KiB chunks, at most four active uploads per connection, exact offsets, SHA-256 verification, and disconnect cleanup. Uploaded images enter a private, content-addressed store capped at 512 MiB and 4096 files. Writer budgets include in-flight data; queued recovery and client pending-screen backlogs remain bounded. Polling drains at most 1 MiB of available data per call.
- Main-screen image anchors follow scrolling into retained history and logical-line text through width-changing reflow; expired history anchors are removed. Alternate-screen placements retain grid-relative resize behavior. Reflow preserves image payloads and placement extents.
- These are per-surface, per-cache and per-connection bounds, not a daemon-wide memory ceiling. Many retained surfaces, transfer buffers, frame serialization and GPU allocations require separate resource qualification.

### Graphics protocol coverage

- Required Kitty support is APC `G` direct transmission for raw RGB (`f=24`), raw RGBA (`f=32`), and PNG (`f=100`), including chunking, zlib compression, transmit/place/query/delete actions, image and placement IDs, row/column extents, z-order, clipping, scrolling, history, reflow, and reattachment.
- Kitty file, temporary-file, and shared-memory transmission; animation; Unicode placeholders; source rectangles; pixel offsets; virtual placements; and composition are outside the baseline. Unknown controls and actions are rejected with a Kitty `ENOTSUP` response and a rate-limited diagnostic rather than accepted silently.
- Sixel rendering is deferred because current qualification provides no product requirement for it. Sixel DCS payloads are consumed without rendering and recorded as an unsupported `DCS:q` diagnostic. Adding sixel requires bounded decoding, retention, reflow, rendering, and reconnect coverage equivalent to the required Kitty path.


### Native rendering

- GPUI renders terminal cells from client replicas, never by independently parsing PTY output.
- Terminal input stays in Rust and does not require a web or JavaScript layer.
- Paint visible rows and required graphics, not full history snapshots.
- Cache shaped runs/rows using keys that include relevant font, style, scale, and content state.
- Decode images off the UI thread with explicit memory limits.
- Repaint on state changes, cursor timers, and interaction, coalesced to display opportunities.
- Clipboard, text composition/IME, font fallback, links, window controls, and DPI handling are platform adapters.
- Mac and Windows terminal paint paths share the same replica and layout logic.

## Client workspace and controls

### Workspace navigation

- Workspace browsing exposes create, switch, rename, and remove actions for server sessions through the optional workspace sidebar and commands, labeled as workspaces in the UI. Ordinary terminal use does not require opening the sidebar or operating a large workspace selector first; no separate session navigation layer is shown.
- The active workspace's non-hidden terminal tabs appear in the primary top tab bar. Each tab selects one terminal or a complete split layout, not an entire workspace. Switching workspaces restores the last selected tab and pane.
- Detached/hidden tabs remain available through the workspace list and palette, with clear running/exited/lost state.
- A terminal tab shows its single pane's useful title or concise cwd basename, two independently truncated names when split into two panes, and the first name plus a total `N+` count for three or more. A user label takes precedence but retains a pane-count badge for split tabs. Never expose a full machine path as the naked fallback label; inactive panes use their last observed titles where available.
- Hover over a top tab to read all pane names and reported directories in a compact card: a single pane shows only its name and directory, while split tabs show a count and numbered panes; a custom tab label appears when present. Right-clicking a tab opens its menu without selecting it; the menu lists panes in layout order, with compact command rows and a bounded scroll area. Its tab command rows act on the clicked tab and select it first. Selecting a pane reveals a small bubble beneath its name inside that same list, with quiet **Detach**, **Float** (**Dock** when that pane already floats), and **End** controls and a visible keyboard focus state without redundant selection outlines. Floating panes are marked in the list and hover card. Detach is disabled for an unsplit tab and preserves the shell when moving it to a new tab; Float applies to the selected pane, including a lone pane or one in an unselected tab, and gives it the keyboard; End terminates its process tree in one click and retains the final grid, dimmed under one veil in the terminal background color. Arrow keys select a pane; Enter opens its bubble, where Tab switches between enabled actions and Escape returns to the compact list. Menus, the palette, and bubble actions bind the clicked tab and pane plus the workspace structure: server identity, hierarchy, labels, pane leaves, and process lifetimes. Changes to that structure require reopening the menu. Size, status, and split-ratio observations advance the server revision but never invalidate an open menu. Destructive confirmations still bind the exact revision. The command palette's detach action still targets the focused pane.
- Program status (OSC 7501) appears in existing chrome only, never a toolbar. Each window keeps one watching connection (`gui/workspace/program_status.rs`), independent of attachments, and drops records whose process lifetime no longer matches. A tab chip leads with a static glyph for the most urgent state across its panes (blocked, error, working, done, idle: `circle-alert`, `circle-x`, `loader-circle`, `circle-check`, `circle`, tinted modified, error, accent, added, muted); a tiled pane shows a 6 px dot in its top padding band; a floating pane shows the glyph and progress in its title strip; the sidebar and palette status line starts with the state and progress. `[program_status] tabs`, `panes` and `sidebar` (all default true, Settings → Notifications → Program status) turn each place off; status is still followed. Hover titles carry no state (the glyph and records show it); hover lists the records, under each reporting pane's name in a split tab, with invisible and direction-changing characters removed and messages shortened to 160 characters. A key or text typed into a pane acknowledges its `done` and `error` records; pastes, focus and mouse reports do not.
- Notifications (`gui/workspace/notifications.rs`, `gui/os_notifications.rs`, `[notifications]`, Settings → Notifications): announce a status change entering `blocked` (Needs attention, on by default) or `done` (Finished, off), never a snapshot at startup or reconnect, a same-state refresh, output, `working`, `error` or `idle`. Compare records of the same process lifetime only. The oldest open window per connection target announces; active input suppresses notices from the focused pane until the configured idle delay. Automatic delivers in Compi while active, else from the system; In-app only, System only and Both are explicit overrides.
- A card appears at the bottom right of the window showing the pane's tab (else the announcing window), above pasted images and browser content. It shows the program, reason, bounded message (140 characters without control or direction-changing characters) and tab. At most three cards stay for six seconds, one per terminal or chat. A click reveals the pane, including a hidden tab or covered terminal; × only dismisses the card. Neither acknowledges program status. OS notifications replace by tag and use the same click route; a missing pane opens nothing.
- Sound is off by default. `compi` selects the original [Needs you and Finished cues](../user/CONFIGURATION.md#notifications); `default` and the existing system-specific sounds keep their meanings. The two preview buttons do not change the saved sound or event switches. **Both** requests audio only once. Windows uses its per-user registered `Compi.Compi[.<instance>]` notifier; system events travel inside native toasts. For the original WAVs the unpackaged client requests a silent toast, then plays the cue only when notification settings and Do Not Disturb permit. macOS uses `UNUserNotificationCenter` and the app bundle’s WAVs, with sound-only foreground previews. **Send test** and `test_notification` report submission, not proof of presentation.
- Split and sidebar seams are one device pixel, drawn in the theme's border color blended 40% toward the terminal background, so they stay crisp and quiet at every display scale. Each seam has a wider transparent drag zone over adjacent padding, never terminal text, and turns the accent color on hover and while dragging. A viewport that covers the layout minima is used exactly, so sub-pixel rounding never creates workspace scrollbars.
- Tabs can be reordered without restarting processes.
- The visible tab renders its full split tree; focus is visibly identifiable without a thick decorative frame.
- Empty, disconnected, exited, failed, ending, and lost states have explicit recovery actions.

### Primary tabs and optional sidebar

- Ghostty-like top terminal tabs are first-class navigation. The secondary Superterminal-style sidebar offers full workspace management with expandable workspaces and their terminal tabs, lifecycle status, organization, and hidden-work discovery/restoration. It supplements the tab bar rather than replacing it; its actions are also reachable through commands.
- The sidebar starts closed in every new or relaunched window, including tear-off windows. Open visibility is not persisted or inherited. It opens only through deliberate user action, never because of reconnect, workspace switching, or tab creation/transfer. Opening it leaves the top tab bar present.
- Sidebar width is draggable, clamped, and remembered.
- Double-click reset restores the configured default width.
- Top strip uses scrolling/overflow rather than compressing every label into an unreadable sliver.
- The established Compi terminal mark remains visible beside a distinct, quiet sidebar toggle. The keyboard shortcut and palette command also show/hide the sidebar. When hidden, no permanent sidebar rail, large workspace selector, or reserved width remains. Its current visibility survives ordinary interaction within the window, but not window relaunch.
- The header keeps New terminal fixed beside the scrolling tab strip, followed by focused-pane actions for Split right, Split down, and Zoom pane. These actions use the command registry's current enablement, disabled reason, and configured shortcut. Remove pane remains in the palette, pane context menu, and shortcut only.
- When header width cannot preserve a usable active tab, the three pane actions collapse into one compact menu before they can collide with native window controls. The compact menu exposes the same commands and states.
- Pane zoom is explicit, window-local presentation state scoped per tab. It renders the focused pane across the content area without changing the authoritative split tree or disconnecting other surfaces. Directional focus retargets the presented pane; splitting restores the full layout before using the existing split mutation; stale or removed pane targets clear zoom safely.
- Floating is explicit, window-local presentation of an existing pane above the content area. It reuses the pane's single attached view, never a duplicate surface or second attachment, and stays visible while other tabs or workspaces are selected. The authoritative split tree is unchanged; in this window the floated leaf leaves its tab's layout so siblings fill its space, and divider mutations still address the saved tree. Other windows keep their own presentation. A float's PTY follows its frame; frames move and resize within the content area, never below one 20-column by 4-row canvas plus title, and are remembered per window slot as fractions of that area.
- Docking is presentation only: the float record is removed and the pane reappears wherever the server tree now places it, so moves by other clients are followed rather than undone. Closing content stays the existing Close pane/tab action (one click, or confirmed when `workspace.confirm_close` is on), and terminating stays **End terminal**. A float ends when its pane is removed or its tab is hidden or moved out of this window, releasing that attachment. A tab whose every pane floats keeps its place with a Dock action.
- Exactly one view owns the keyboard: the front float when it has focus, otherwise the selected tab's tiled focus. The owning float has an accent border and a slightly stronger shadow under every focus-indicator setting; other floats keep a hairline border and a muted title. Clicking a float raises and focuses it; **Switch focus between floating and tiled panes** and **Focus next floating pane** move ownership without the pointer. Split, zoom, and divider commands are disabled for a floating pane with a Dock reason. Browser, editor, note, diff, and media panes reuse this presentation as those views ship.
- Pane arrangements change the authoritative split tree, like splitting and divider moves, so every window that later shows the tab sees the result; floating and zoom stay window-local. The palette's six built-in layouts (**Layout: Columns**, **Layout: Rows**, **Layout: Grid**, **Layout: Main pane with a stack beside it**, **Layout: Main pane with a row below it**, **Layout: Equal sizes**) apply to the selected tab in one step; named presets from configuration apply through `compi layout PRESET` and `compi split --layout`. Panes fill slots in reading order; Main + stack places the focused pane in the main slot. Named presets with fewer slots drop trailing slots; extra panes stack evenly in the last slot, perpendicular to its parent split. **Mirror/Flip pane arrangement**, **Swap pane left/right/up/down** (the same neighbor as directional focus), **Restore previous pane arrangement**, **Split merged tabs back out** and **Save pane arrangement as preset** act directly. Applying clears zoom for that tab. Floating panes keep floating and dock into their assigned slot.
- Every arrangement is one `ArrangeTab` mutation whose tree must hold exactly the tab's current pane/surface leaves; the daemon rejects missing, duplicate, foreign, or re-paired leaves and invalid ratios, launches and ends nothing, and keeps the replaced tree as the tab's `previous_layout`. Removing or detaching a pane also removes it from that tree, which is dropped once it no longer contains a split. Restore fits the previous tree to the current panes: surviving panes return to their positions and panes added since then join the last slot; restoring is itself an arrangement, so repeating it swaps back.
- Each tiled pane has a **⋯** grip centred in its top padding band, revealed on hover, so it never covers a cell. Clicking it opens the pane menu at the grip; dragging it past the tab-drag threshold moves the pane without starting a selection or reporting mouse input to any terminal. Over another pane of the selected tab, a centre **Swap** box (30% of the pane each way, at most 160 px) and four edge wedges running from the pane's corners to that box choose the drop. Only the zone under the pointer is drawn, in a light accent fill with an accent border: the half of the target an edge drop gives the moved pane, or the Swap box; over no pane nothing is drawn. During the drag a card with the pane's name follows the pointer (it lifts in at pickup), the source pane is dimmed and no focus outline is drawn; nothing resizes a PTY before release. A drop within the tab is one `ArrangeTab` (`arrangement::drop_pane`: the pane leaves its split, and the target's space is halved between them); it is cancelled if the tab's tree changed during the drag. Over the tab bar, a tab is a target (resting 400 ms switches to it so one of its panes can be targeted, without Swap) and empty space detaches the pane into a new tab. Moving into another tab detaches the pane unless it is alone in its tab, then merges that tab in with `MergeTabs`, reading fresh state before each step; a failure between them leaves the pane in its own tab. Esc cancels.
- A float moved by its title past the drag threshold docks the same way: over a tiled pane of the float's own, selected tab the five targets (four edge halves and Swap) are drawn by the same rules and the float turns see-through. Releasing on one clears the float and commits one `ArrangeTab` placing the pane there (`arrangement::drop_pane`; an edge drop that leaves the tree as it is docks the pane into its current tile); released elsewhere it just moves, and Esc restores its frame. Floats of other tabs never dock into the shown tab.
- Landing: after a pane drop, a dock by dragging, or **Float pane**/**Dock pane**, pane frames glide from where they were drawn to their new rects over 150 ms, easing out. A drop within the tab is shown at once and confirmed by the daemon in the background. Only drawn rects move; PTY resizes wait and are sent once, when the landing ends. Live float resizing keeps its throttled resizes. With reduced motion (read at launch) every change is instant.
- Combining tabs (right-click one of several picked tabs of one workspace, **Combine N tabs into this one**, which puts their trees side by side) is one `MergeTabs` mutation: the sources must be distinct other tabs of the receiving tab's session, and the tree must hold exactly all of their leaves. The emptied tabs are removed, nothing is launched or ended, and the receiving tab keeps a merge record: its own pre-merge tree plus each merged tab's ID, label, tree, and session index. Merging a merged tab flattens its record so one split restores every original tab. `SplitMergedTabs` recreates those tabs with the same IDs, labels, splits, and approximate order and moves their panes out; the receiving tab returns to its own original tree when its pane set is unchanged, and otherwise keeps its current tree minus the moved panes, so panes added after the merge stay. Remove/detach drop panes from the record. A merge clears `previous_layout`, so **Restore previous pane arrangement** right after merging splits the tabs back out; after a later arrangement it undoes that arrangement, and **Split merged tabs back out** remains available.
- Navigation areas scroll independently from the terminal.
- Window controls reserve platform-appropriate space, including Mac traffic lights; native macOS fullscreen hides the traffic lights, so the titlebar drops that space there.
- The layout must not depend on a single fixed window size or Windows-only titlebar geometry.
- Narrowing a window does not automatically collapse the sidebar, zoom a pane, or switch to a single-pane presentation. Presentation changes do not rewrite the persisted split tree.

### Tab tear-off and window transfer

- Dragging within the tab bar reorders tabs. Releasing a tab outside its window creates a new native window containing that same tab and its full split layout. Dropping onto an existing Compi window for the same server instance transfers it there; this is not a cross-server or cross-session move.
- Use a lightweight drag preview and clear insertion targets. Until a drop is accepted, keep the original view attached. Escape or drag cancellation leaves navigation, attachments, and server structure unchanged.
- Transfer the existing tab, panes, surfaces, and process lifetimes, not copies or replacement shells. Preserve pane focus and only valid viewport/selection anchors. Destination geometry may resize PTYs but must not change saved split ratios.
- Coordinate an explicit attachment handoff so source and destination never concurrently send input or resize the transferred surfaces. Do not steal control from an unrelated window. If window creation or attachment fails, keep or restore the source view and report the actual failure; partial handoffs must reconcile every pane without falsely reporting success.
- Reconcile the two slots' hidden membership and navigation only with a truthful transfer outcome. Client-state save failures remain visible; the server-owned tab must remain discoverable even after either window crashes.
- Moving the last tab out leaves an empty source view with create/restore actions. It does not close the source window or create another shell automatically. Closing the destination detaches normally and preserves the moved work for relaunch.
- A new tear-off window inherits source theme and sidebar width under the durable slot rules, but its sidebar starts closed. An existing destination keeps its own theme, sidebar width, and current visibility. The font size is global, so both show the same. Workspace membership (server session) remains unchanged even when the destination was previously viewing another workspace.

### Constrained split layout

The baseline minimum terminal canvas is **20 columns by 4 rows per pane**, excluding pane chrome and dividers. Compute its logical-pixel size from the current measured cell width and line height; include pane chrome, divider thickness, and device-pixel rounding in layout. Font size and DPI changes recompute these minima, not the saved tree.

- A leaf's minimum is its canvas minimum plus chrome. For a right split, recursive minimum width is the sum of child widths plus the divider and minimum height is their maximum; a down split uses the inverse. Layout runs on the full tree, not just visible leaves.
- The workspace canvas is at least that recursive minimum and at least the available viewport size on each axis. When it exceeds the viewport, expose horizontal/vertical workspace scrollbars. This scrolls the split layout, independently of terminal history and navigation scrolling. Ordinary terminal wheel events keep their terminal semantics; workspace scrollbars and focus reveal provide access to overflow.
- Allocate each split using its saved ratio, clamped to both children's recursive minima. Clamp only the effective layout ratio. Window resize, font size, DPI changes, and sidebar visibility/width changes never persist the clamp or mutate the tree.
- Scrolling the workspace does not resize PTYs. A pane's PTY dimensions follow its full allocated canvas, not its clipped intersection with the viewport. Offscreen panes in the selected tab remain part of its active attachments; clipping must not end processes or masquerade as hiding a tab.
- Focusing a pane scrolls the workspace just enough to reveal it. If a pane exceeds the viewport, reveal its cursor region; keep the outer scroll controls reachable. Preserve focus and permit navigation to every leaf without pane zoom or single-pane presentation.
- Divider dragging and keyboard resizing clamp to the feasible interval. If no movement is possible, disable resizing with an explanation. Preview locally and coalesce PTY resizes; on commit failure/conflict restore the latest committed ratio and corresponding PTY sizes. A tree revision change cancels a stale drag rather than committing against a different layout.
- Enable a new split only when the current workspace has no overflow and the focused pane's allocated rectangle can contain both new minimum-sized children and the divider. Send that measured rectangle with the expected workspace revision; server validation checks finite dimensions and the proposed minima/ratio, while window geometry remains client-owned. A smaller window in another client does not invalidate the shared tree.
- Expanding the window removes overflow when it fits and returns to the saved ratios where feasible. Never automatically collapse/expand the sidebar. Its saved width and current visibility remain unchanged by temporary rendering constraints; its show/hide control and workspace scroll controls remain reachable at the native window minimum.

### Command registry

One typed registry drives the command palette, keybindings, menus, and enabled/disabled states.

Baseline commands cover:

- Create, switch, rename, and remove workspace (operating on server sessions).
- New tab, switch tab, reorder tab, detach tab, restore hidden tab, new window, and move tab to a new window.
- Split right/down, focus pane, resize split, remove pane, zoom pane, float/dock pane, move keyboard focus between floating and tiled panes, arrange/mirror/flip/restore pane arrangements, combine tabs into one arrangement and split them back out, save an arrangement as a preset, and swap panes.
- End surface and restart exited/failed/lost surface.
- Show/hide workspace sidebar and reset sidebar width.
- Copy, paste, select all where appropriate, and clear scrollback.
- Font size larger/smaller/reset (`zoom_in`, `zoom_out`, `zoom_reset`): one step is 1 px on whole sizes, from 6 to 72; reset removes `[font] size`. Every window follows, and **Settings → Appearance → Terminal text size** shows the size with the same three controls.
- Open compact Quick Appearance and responsive Settings for general, terminal, chat, agents, projects, appearance, keyboard, notifications, monitor, updates and advanced controls, the section icons in groups split by thin dividers (General | Terminal, Chat, Agents, Projects | Appearance | Keyboard, Notifications | Monitor, Updates, Advanced). Appearance leads with the current theme and its **Change ›** to the theme list, then Window, Fonts, Layout, Tab details and Focus and motion; a saved or typed `interface` section opens Appearance.
- Open the TOML configuration file, reset client layout, rebuild client rendering caches without touching terminal processes, reconnect the current window, safely restart the daemon, and open diagnostics.
- Quit client, explicitly separate from stopping the server.

The palette (`gui/workspace/palette.rs`) is a drop-down under the chrome, at most 620 px wide, in GPUI Kit's popover surface, with no dimming: a click outside closes it and is stopped there, Escape closes it, and it fades and slides in unless the OS asks for reduced motion. The workspace, tab, window and recovery lists use the same drop-down. One query searches, in groups shown only when non-empty: **Tabs** (every tab, the selected workspace's first, and the panes of split tabs, matched by workspace, tab and pane names and folders; with no query the first eight visible tabs), **Commands** (the registry filtered as before; with no query every command under its category), **Projects** (`ProjectHistory::search`, whose fuzzy score never sees an empty query; with no query the five most recent; Enter opens a new tab there through `CreateTab`, like New tab) and **Files** (only with a query and a searchable folder captured at open: `SearchDirectory` on a thread 120 ms after typing pauses, a stale reply dropped by request number, at most 20 files relative to the folder, a muted *Searching files…* row meanwhile). `palette::choices` is the pure matcher. Open file… and Jump to project… open it scoped to Files or Projects, shown as a chip that × or Backspace in an empty query removes. Keyboard navigation, Enter to run, visible shortcuts and explanations for disabled actions are as before. It is not a terminal mode; the shell-origin `compi z` keeps its in-pane picker because it replies to the shell.

### Keyboard and input policy

- macOS follows native Command/Option application and editing conventions while preserving terminal Control input.
- Windows follows native Windows Terminal tab, pane, text-editing, and zoom conventions. Ctrl-T/W create and hide tabs; Ctrl-Tab / Ctrl-Shift-Tab cycle them; Ctrl-Shift-T restores a hidden tab. Ctrl-Plus/Minus change the font size, Ctrl-0 resets it, and Ctrl-Comma opens Settings. Alt-Shift-Plus/Minus split right/down; Alt-Arrow moves pane focus; Alt-Shift-Arrow resizes; Ctrl-Shift-W closes the focused pane (confirmed only when **Confirm before closing** is on). Ctrl-V and Shift-Insert paste; Ctrl-Backspace deletes the previous word; Ctrl-Insert and selection-aware Ctrl-C copy. With no selection, Ctrl-C forwards terminal interrupt. Ctrl-Shift-C/V remain explicit compatibility bindings.
- Platform-specific behavior is centralized, configurable where it represents an application command, and tested rather than scattered across widget handlers.
- Palette/menu focus owns its navigation keys while open; terminal focus resumes on dismissal.
- Bracketed paste is honored. Pasting never implicitly executes an extra newline beyond the clipboard contents.
- IME and composed text follow native input paths.

### Image input and inspection

- Image paste and file drop are input operations, separate from applications emitting Kitty graphics. PNG, JPEG, WebP, GIF first-frame and BMP input is validated and decoded on bounded background workers.
- Windows/WSL resolves readable local file paths through the selected distribution; macOS uses native paths. For an SSH target, the client uploads the original bytes through the bounded daemon protocol and receives an absolute remote POSIX path. The terminal receives one properly quoted path, with no automatic execution/newline. Prepared input is rejected if its target surface, process lifetime or server generation changed.
- Local clipboard originals are stored privately under `clipboard-images` using content-addressed names. The local and remote managed stores each admit at most 512 MiB/4096 files; they do not delete files when a preview or window closes. Standard Windows DIB/DIBV5 bitmap clipboard formats are supported alongside encoded image formats.
- A compact, dismissible thumbnail shows filename, dimensions and size outside the terminal grid. Inspection loads the full image on demand and supports fit, zoom, pan, copy and a native Save dialog. Dismissing a preview never edits the shell line or deletes its source file.
- Input files and remote uploads are bounded to 64 MiB encoded data, 8192 pixels per side and the decoded-memory limit. Application-specific attachment protocols remain outside the baseline.


## Configuration and appearance

Use a versioned TOML configuration with documented defaults. An **Open configuration file** command, compact **Quick Appearance**, and a comprehensive in-window **Settings** panel are baseline. Settings edits appearance and bundled interface/terminal font choices directly, shell prompt settings in the target environment (stored there under `~/.compi/prompt`, not in TOML), and keybindings (Settings → Keyboard records a command's keys into `[keybindings]`, moving keys another command held and resetting to the platform default); launch profiles, limits and custom font families remain inspectable/editable through TOML.

Settings shows its section icons in a one-line header that wraps in narrow panes. Overlay focus stays trapped; Settings and form dialogs use Tab/Shift-Tab for actionable controls, list dialogs use arrow navigation, Escape cancels or returns from nested theme browsing, and destructive confirmations default to Cancel, except the opt-in tab/pane close confirmation, which focuses its Close button. Modal text and focus treatments meet WCAG AA contrast against every bundled application surface.

Configuration includes profiles, shell/login behavior, starting directory, environment overrides, fonts, font size, line height, theme and optional terminal-palette override, transparency, shared background opacity, blur preference, sidebar width, keybinding overrides, scrollback/graphics limits, and terminal-initiated clipboard policy. Sidebar visibility is never a persisted or configured startup state.

Invalid configuration must produce a useful diagnostic and a safe recovery path. Apply independent valid settings where possible; never silently launch an unintended executable. Configuration and client state are separate files.

The implemented version-1 TOML schema uses `font`, `appearance`, `layout`, `layout_presets.NAME`, `keybindings`, `shell`, `environment`, `profiles.NAME`, `limits`, and `clipboard` tables, with `default_profile` selecting a named profile. `font.family` accepts a valid installed or bundled font family; Settings writes the concrete family name for bundled terminal presets. `appearance.theme` selects application colors and the default terminal palette. `appearance.terminal_theme` remembers a palette override, used only when `appearance.terminal_theme_override` is true. Both IDs may be stable bundled or imported `user-` IDs. Legacy differing palette IDs enable the override during migration; missing/equal terminal IDs follow the theme. `appearance.favorites` is an optional ordered list of IDs. `appearance.ui_font` uses the bundled interface-font catalog. `appearance.transparent_background` controls transparency without discarding the remembered 0.1–1.0 `appearance.terminal_opacity` or `appearance.background_effect` (`clear`/`blurred`). Legacy `opaque` migrates to transparency disabled with a remembered Clear preference. `layout.sidebar_width` is 200–600 logical pixels. Each `layout_presets.NAME` table is a split with `split = "right"` (side by side) or `"down"` (stacked), a `ratio` strictly between 0 and 1 for the first child, and `first`/`second` set to `"pane"` or a nested inline split; names are 1–64 characters, presets hold 2–16 panes, at most 32 load, and invalid entries are diagnosed and skipped. Saving writes ratios to four decimals and preserves unrelated content. `limits.scrollback_lines` is 0–100,000 lines of history, within a byte budget of 512 bytes per line on average (see Scrolling step 2); `limits.graphics_bytes` is 0–64 MiB of retained image data/reservations per surface. `clipboard.policy` controls OSC 52 (`allow`/`deny`), not explicit user Copy/Paste. Explicit program argv is literal; use `login` deliberately for shell profiles.

`[metadata]` independently selects `directory` (default true), `process`, `git`, and `dimensions` (default false). Settings → Appearance writes these global preferences. Manual labels remain primary; automatic captions use the focused/first pane, truncate fields separately from dirty/stale/count badges, and expose every pane's full values in a scrollable hover card. A bounded background worker queries protocol-17 metadata in the actual daemon environment with five-second caching; paint never spawns process/Git work, and disabling all fields stops GUI queries.

`[workspace] confirm_close` (default false) controls tab and pane closing: off, the tab × and **Close terminal tab**/**Close pane** end the work in one click; on, a confirmation names the action and Enter closes. Removing a workspace and restarting the daemon always confirm, and CLI close keeps its own interactive confirmation. Settings → General writes this global preference.

CLI `pane close`, `tab close` and `workspace close` gather the content panes they would remove and ask the GUI host for `window list` (skipped when none, and treated as nothing unsaved when no host runs; a host that cannot answer fails the close). The pure `unsaved_files` matches those pane IDs against every window's content-pane `unsaved_files`, ignoring terminal panes and deduplicating files several windows report. Unsaved files and running processes share one prompt: `Close and discard unsaved changes? [y/N]` (y or yes) for files alone, otherwise the typed `close` the process confirmation already requires. Non-interactive runs fail with exit 4 `confirmation_required`, and the JSON error carries `unsaved_files` as `{pane_id, path}`; there is no bypass.

`[workspace] focus_indicator` (`marker` by default, `outline`, `dim`, `none`) marks the focused pane when more than one tiled or floating pane is visible. Marker draws a 28 × 3 px accent bar centred in the bottom padding band, clear of cells and of the hover grip at the top, and an accent outline that fades over 800 ms each time focus arrives at a pane, keyed by pane so it replays on every arrival; reduced motion (read at launch) holds it for 800 ms without fading. Outline is the permanent accent border, Dim veils unfocused panes at 12% black without a hitbox, and None relies on the cursor, which unfocused panes never draw. The keyboard-owning float keeps its accent border with every option. No indicator is drawn while a pane is being dragged. Settings → Appearance writes this global preference.

### Theme presets and access

- **Compi Neutral** is a first-class restrained baseline: neutral charcoal, subdued separators, and limited focus emphasis. It works with clear, blurred, or solid backgrounds without decorative accent-heavy surfaces. Dark Glass remains the first-run default; existing selections are not reassigned.
- Each theme supplies application tokens and a terminal palette. Theme normally updates both; an Advanced terminal override preserves its chosen palette while the application theme changes. Terminal-only changes leave application colors and transparency preferences unchanged. Application colors style chrome, native file browser/search inputs, image-preview frames, and the content-pane folder view and code editor: each window maps them onto GPUI Kit's app-wide theme before it draws (background, text, borders, selection, accent caret, line numbers in the muted color at reduced contrast with the current line's in the text color, a faint current-line wash, scrollbars), with GPUI Kit's light or dark syntax colors following the theme's appearance and the pane's material showing through the editor. The line-number gutter has no strip or separator of its own: over a solid pane it takes the pane's color, so horizontally scrolled code stays hidden beneath it, and over a translucent one it stays clear. Browser pages keep their own colors, opaque over any window material; document previews are not implemented; terminal-hosted programs retain terminal color semantics.
- **Quick Appearance** and **Settings → Appearance** expose one whole-application Theme, an appearance mode (**System · Light · Dark**: System follows the OS; Light and Dark show each theme family's light or dark variant, remembering the last one used per family and side) and a **Transparent background** toggle. When transparency is on, show a continuous 10–100% **Opacity** slider and **Blur background** toggle. Turning transparency off keeps remembered opacity and blur settings. Native blur is window-scoped, not per-pane. **Advanced → Terminal colors** defaults to **Follow theme** and optionally overrides the terminal palette; Appearance identifies an active override. **Global defaults** and **This window** scopes remain available.
- The existing catalog contains 58 bundled themes (39 dark and 19 light), plus validated local themes. The list is single rows drawn in each theme's own colors: a family with one variant per side is one row (◐ marks families with both sides); larger families list each variant. All-word search, All/Favorites filters and keyboard navigation remain. The applied theme stays first with a Current chip, unchanged during preview; favorites follow, then the side shown and the other side, each with ◐ families first and then by name, without duplicates. More holds import, export, attribution, and removal. Cancel/Apply remain in the footer. Advanced terminal overrides use a terminal-only catalog target with one row per theme and no mode switch.
- Preview never writes accepted appearance. Cancel restores the latest accepted selection, including global changes received during browsing. Global Apply writes shared defaults and clears only the targeted initiating-window overrides; other windows' explicit fields and material preferences are preserved. A failed global write keeps the catalog and truthful preview open with an error. Window saves remain asynchronous and visibly report unsaved state on failure.
- Favorites and local library operations persist independently of preview/cancel. Import adds every variant in a family but neither applies nor publishes it. Export writes a selected variant as standard Zed JSON, preserving family metadata, unused fields, and supplied attribution/license/notices; bundled exports include complete bundled notices. Remove local protects selected variants referenced by global defaults, open windows, CLI choices, or previews. Removal rewrites a family with its remaining variants, or deletes its installed file when empty; sibling variants and external source/export files remain untouched. Bundled entries are undeletable.
- The public format is Zed theme-family JSON, following the published v0.2.0 schema: required family `name`, `author`, and `themes`; required variant `name`, `appearance`, and `style`. No public Compi ID, version wrapper, or custom suffix is required. Files are data-only, at most 2 MiB, with at most 256 uniquely named variants. RGB/RGBA hex colors and missing/null optional values are supported. Known scalar colors and collection structures are validated, including unsupported editor/syntax fields; unknown future fields are preserved, not interpreted or fetched. Missing colors use appearance-specific defaults, with Compi Neutral supplying sparse dark chrome. Application surfaces/text/borders/control states and terminal colors resolve through the same codec for bundled and imported themes; Zed player cursor/selection supply terminal cursor/selection fallbacks. The diff colors (added, removed, modified) come from Zed's `created`, `deleted` and `modified`, else the theme's terminal green, red and yellow; every bundled theme sets them at 4.5:1 contrast or more against its background and surface. A theme's background-appearance field is retained but never changes Compi's transparency/blur preferences.
- Up to 256 imported variants live in `themes` under Compi's data directory. Native file import and direct `.json` directory discovery share validation and stable internal family/variant identities; identical import is a no-op, and conflicting variants or capacity failures reject the whole installation. Mutations use an OS-backed lock and atomic replacement. `ThemeLibrary::import_file` is the headless installation entry point used by the UI; CLI command wiring is reserved for the separate CLI feature session, which must target the Windows application's library when invoked from WSL.
- Bundled source families use the same standard JSON while a private manifest retains all 41 existing preset IDs, metadata, colors, and the Dark Glass default. Managed legacy imports migrate once through a private converter and identity index, without rewriting saved selections/favorites. Migration preserves attribution and verifies identity and resolved colors before retiring the old managed record to `.migrated`; failures retain the original. The legacy format is no longer accepted by public import/export. Unspecified license metadata does not assert permission to publish. Online publishing remains a separate, unimplemented action requiring explicit consent, authorship, licensing, and validation.
- Private client-state version 5 stores theme, optional terminal override, transparency, opacity, and blur preferences independently. Earlier explicit theme/palette overrides migrate without changing the effective appearance; version-1 materialized top-level themes remain inherited. Missing but syntactically valid theme IDs diagnose and render Compi Neutral without discarding layout/navigation or rewriting the saved selection. **Use global defaults** clears window appearance overrides. `--theme` remains invocation-local and locks both palette axes, never transparency or blur.
- Appearance changes never restart a process, detach a surface, or reset terminal contents. Explicit RGB and indexed 16–255 remain exact; only terminal defaults and ANSI 0–15 follow the terminal palette. Explicit cell backgrounds stay opaque even when equal to the default RGB, including inverse cells and RGBA theme tokens. Disabled, unsupported, or reduced transparency forces solid main/header background RGB; enabled transparency composes theme alpha with the user's opacity. Surface/selection alpha remains available over those backgrounds. Catalog miniature previews show the opaque color baseline independently of window material, and UI contrast accounts for alpha surfaces over the application baseline. Application/material changes retain terminal row caches; terminal-palette changes invalidate colors in every pane.
- Tabs share compact rounded-rectangle geometry across themes: subtle active fill, transparent inactive tabs, faint hover fill, and no bright accent border or full-pill shape. Close buttons reveal on hover in reserved slots without moving labels. Keyboard cycling, overflow, reorder, and tear-off keep their existing interaction contracts. New tear-off windows inherit accepted appearance, not a temporary theme/opacity preview; existing destinations retain their own presentation.

### Interface font presets

- The native system font remains the default so upgrades preserve the current platform-native presentation.
- **Settings → Appearance → Interface font** offers System default, IBM Plex Sans, Inter, JetBrains Mono, and Atkinson Hyperlegible Next, each drawn in its own font in the select, and applies immediately.
- The four non-system families are embedded in the client binary, registered before the first production window opens, and licensed under the SIL Open Font License 1.1.
- Interface-font selection is global and synchronizes across open windows using the same configuration path. It does not create a per-window override.
- Interface fonts apply to application chrome, controls, dialogs, palettes, and text fields. Terminal cells and miniature terminal previews retain fixed-width terminal typography.
- Unknown or unavailable selections produce a diagnostic and render with the native system font. Changing interface typography never restarts, detaches, resizes, or otherwise changes terminal work.

### Terminal font presets

- The platform-native monospace family remains the default: Cascadia Mono on Windows and Menlo on macOS.
- **Settings → Appearance → Terminal font** offers System monospace, JetBrains Mono, IBM Plex Mono, and Atkinson Hyperlegible Mono, each drawn in its own font in the select, and applies immediately.
- The three non-system families include the normal, bold, and italic faces used by terminal rendering. They are embedded from the pinned Google Fonts catalog and licensed under the SIL Open Font License 1.1.
- macOS builds also embed Symbols Nerd Font Mono (Nerd Fonts 3.5.1, MIT) as a fallback-only family registered with CoreText, so prompt icons render without an installed Nerd Font; it is never offered as a selectable font, and an installed Nerd Font still comes first. Windows fallbacks come only from installed fonts, because DirectWrite's fallback search uses the system collection.
- Selection updates `font.family` atomically without changing size, line height, fallback families, terminal contents, processes, or layout structure. Custom installed family names remain supported through TOML and command-line overrides remain invocation-local.
- The selected family is fixed-cell validated before use. Missing, unloadable, or proportional families produce a diagnostic and fall back to the native monospace cascade.
- Terminal-font selection is global and synchronizes across open windows using the same configuration path. Interface typography remains unchanged.


### Glass and readability

- Terminal canvases and window headers are opaque by default and share user-selected 10–100% background opacity with explicit Clear, Blurred, or Opaque material. Header text, icons, window controls, and explicit application cell backgrounds remain opaque. Dragging previews both backgrounds continuously; the selected scope is saved on release.
- Use native background materials where supported. Opaque selection, full opacity, unavailable materials, or platform reduced-transparency preferences resolve both native material and default fills to fully opaque backgrounds. Retain the requested glass preference for later use; identical blur across platforms is not required.
- Presets must provide readable text and controls, adequate contrast, and visible focus in both material and opaque presentations. Color alone must not be the only indication of focus or lifecycle state.

### Brand

The in-terminal brand mark uses the selected rounded iris and pixel-derived, hooked swoop from the desktop icon. It is a filled vector with a pupil cutout, not a font glyph or a scaled desktop bitmap. The iris inherits the active theme accent, including during theme preview, and remains opaque while header backgrounds fade. Acid green (`#DFFB35`) remains the Dark Glass default; other themes supply their own accents. The desktop artwork is unchanged.

The optional **Warm Carbon** preset uses these warm color tokens; they are not the default Dark Glass palette:

| Role | Color |
|---|---|
| App background | `#171613` |
| Chrome | `#211F1A` |
| Raised surface | `#2B2922` |
| Border | `#403C31` |
| UI text | `#F4F1E8` |
| Muted text | `#AAA394` |
| Accent | `#E5C07B` |
| Initial terminal canvas | `#171613` |

Default interface typography is the native system font, with bundled alternatives. Terminal typography remains independently configurable and fixed-cell validated. Application colors, terminal palette, and background material are independently selected; program-supplied terminal RGB is never contrast-adjusted by UI helpers.

Use restrained spacing, readable labels, real icons, horizontal peer actions, visible focus, and sentence case. Avoid oversized dashboard chrome, decorative status bars, and fixed compactness that makes the terminal feel squeezed.

## Startup, storage, and distribution

- A source checkout on Mac or Windows must build and run without an installer or registration step.
- Windows requires the pinned Microsoft ConPTY/OpenConsole runtime pair beside the daemon. Source preparation is documented in README and automated in Windows packaging/CI. The stock runtime is not a fallback: native tracing showed it discarding Kitty APC output. Creation, resize and close use matching runtime APIs while preserving suspended-before-job-before-resume process ownership.
- Client/daemon protocol 34 (ranged reads: `ReadContentRange`/`ContentRange`, `FileKind` on `too_large` and `binary` file reads, `GitImageFormat` renamed `ImageFormat`; protocol 33's Browser: the `browser` content kind, `BrowserContent { url }`, workspace file format 8; protocol 32's Monitor sources, `ListMonitorSources`, `InspectProcess`, `QuitProcess` and `ProcessDetails.surface`; protocol 31's commit diffs: `ReadGitCommit`/`GitCommitLookup`, `GitScope::Commit`, `GitRevision::Commit`/`Parent`, workspace file format 7; protocol 30's compact `HistoryRow` history and incremental `ScrollbackChange` deltas; protocol 29's views in place: a terminal leaf's optional `view`, `ShowView`, `SetPaneSide`, `CloseView` and `MoveViewToPane`, workspace file format 6, plus Monitor's GPU totals, available memory, GPU page and newest-sample `TotalsDetail`; protocol 28's Monitor: the `monitor` content kind, `WatchSystemMetrics` and `SystemSampled`, workspace file format 5; protocol 27's content kinds, `CreateContentTab` and workspace file format 4; protocol 26's program status: `WatchProgramStatus`, `ProgramStatusChanged` and `AcknowledgeProgramStatus`; protocol 25's one content tab per file, a diff being its Diff mode, workspace file format 3, and Git branches: upstream and ahead/behind, the branch list, switch and create; protocol 24's Git writes: stage, unstage, hunk staging, discard and commit; protocol 23's content pane `tabs`) and GUI launch/control handoff version 11 (9 added window controls `RevealDiff` and `ShowChanges` for `compi diff`, 10 `RunCommand` for `compi command run`, 11 a commit on `ShowChanges` and commit scopes on `RevealDiff`) reject older incompatible binaries. Upgrades must not silently terminate existing work; close older clients and deliberately restart an older daemon only after accounting for its live processes.
- The client discovers the current user's server and starts it when absent, using race-safe startup and a bounded readiness handshake.
- Auto-started server lifetime is independent of the launching client.
- Existing platform supervision may be reused, but registration is optional for development and never required by domain logic.
- An idle server may exit only when no live work requires it. Detached work is not idle merely because no window is open.
- Instance selection isolates development/test state, endpoints, logs, and processes from the normal user workspace.
- Platform adapters resolve configuration, state, cache, logs, and endpoint paths. Core code does not embed `%LOCALAPPDATA%`, `/tmp`, or a username.
- Server/client version mismatch is explained without silently killing work to upgrade.
- Updates requiring server termination warn about affected processes.
- Mac bundles and Windows portable builds are produced early enough to dogfood on real machines.
- Signing, notarization, clean-profile installers, repair, and uninstall are distribution gates, not gates on cross-platform architecture work.

## Performance and resource discipline

Correctness and responsive interaction are mandatory. Performance targets must identify platform, hardware, build, display, workload, and measurement boundaries.

Do not claim a startup or memory win from another project's architecture or screenshot. Existing Windows measurements are historical evidence, not assumed Mac results.

Measure separately:

- Empty GPUI client cost.
- Server with no surfaces.
- Marginal cost of each idle, active, and detached surface.
- Visible pane count and cached history cost.
- Cold launch, warm launch, reconnect, and ready-for-input.
- Input event through queue, server, PTY, engine, and frame presentation.
- Paint CPU time versus actual frame pacing.
- Private memory, working set, GPU memory, threads, handles/file descriptors, and process counts.

The built-in performance rows (Settings → Advanced → Performance) sample only while shown or while the per-window FPS overlay is enabled. They report client and daemon CPU, preferred resident/private memory, handles or file descriptors where supported, daemon surface counts, bounded render timing, display refresh when available, and shaped-row/decoded-image cache occupancy. Rendered-update FPS is an application redraw measure, not swap-chain presentation telemetry. Rebuild renderer clears client visual caches and preserves daemon-owned terminal state; reconnect remains a separate transport recovery action. Settings → Monitor (saved as section `performance`, so older workspace files load) is one **Open Monitor** button to the Monitor pane.

Baseline gates:

- Input/control remains usable during sustained output.
- Paint fits the measured display frame budget under the representative workload.
- Per-surface and per-client queues, history, graphics, and trace retention are bounded.
- Repeated create/split/resize/detach/reconnect/end cycles leak no owned resources.
- A mixed-workload soak shows no unexplained sustained resource growth.
- Mac and Windows reports distinguish automated timing from physical input/display qualification.

Set numeric release budgets from measured platform baselines and explicitly review regressions. Do not reintroduce unmeasured fixed startup/memory ceilings that freeze product development. Parking, history compression, and shared PTY polling follow measured marginal costs.

## Diagnostics and acceptance

### Headless tools

Retain `compi-probe` as a diagnostic target, backed by the normal protocol. It must inspect workspace structure, list surfaces and lifecycle state, exercise isolated launches, attach to screen state, resize, and request explicit termination without GPUI.

`compi-probe --connect [user@]host[:port]` applies the same workspace, hierarchy, attach, inspect, resize, restart, end, soak, and shutdown commands through the SSH transport. Its `workspace` JSON is the authoritative process-discovery surface: stable hierarchy IDs, surface and lifetime IDs, labels, lifecycle state, attachment state, dimensions, and errors.

Agent-specific discovery remains a narrow future extension, not process inference. Add optional non-secret launch metadata only when a concrete agent consumer defines the required identifier and kind. Keep memory, credentials, steering, provider state, and orchestration outside the process protocol.

Diagnostic traces are opt-in and bounded. They can contain sensitive terminal output, must remain local by default, and must never be silently uploaded. Workspace metadata is not a substitute for a terminal trace.

### Automated coverage

- Protocol round trips, malformed/oversized frames, version rejection, and capability negotiation.
- Workspace tree invariants, revisions, rejection without partial changes, retained failed panes, reordering, removals, and persistence migration.
- Replica application equivalence, gap recovery, history eviction, reflow, and generation changes.
- Deterministic terminal replays preserving existing compatibility cases.
- Real Unix PTY tests on macOS/Linux and real ConPTY/WSL tests on Windows.
- Spawn argv/cwd/env correctness, job control, resize, exit, and descendant cleanup.
- Disconnect/reconnect without process loss or unintended shell creation.
- Server loss, stale endpoints, malformed workspace files, and explicit restart behavior.
- Pure layout, command routing, client-state precedence, and shortcut tests independent of GPUI.

CI must build and test the protocol, daemon, and client crates on Linux, macOS, and Windows. It must build the native client on macOS and Windows. WSL runtime tests require a qualified runner; an unavailable WSL environment is reported as missing coverage, never a passing runtime test.

### Daily-use qualification

On both macOS and Windows/WSL:

1. Open a native window into a real shell without an installer.
2. Create and switch user-facing workspaces, reorder terminal tabs, and build nested splits; restore each workspace's last selected tab/pane without a separate session navigation layer.
3. Resize the window and dividers; manually show/hide and resize the sidebar while retaining top tabs; tear off a split tab into a new window and transfer it to an existing window; cancel a drag and exercise failed-transfer recovery; relaunch. Verify remembered sidebar width and transferred-tab placement without changing process identities or the split tree. Every new/relaunched window starts with the sidebar closed; reconnect, workspace switching, and tab actions do not open it.
4. Run shell editing/job control, Git, `less`, Vim/Neovim, `fzf` preview, and a real agent harness.
5. Verify Unicode, clipboard, mouse reporting, links, graphics, and wrapped selection.
6. Close and reopen the client; recover the same live processes and split tree.
7. Discover hidden/detached work and explicitly terminate it, including descendants.
8. Exercise output floods while typing and navigating another pane.
9. Test a narrow window, maximized/fullscreen behavior, display scaling, and native window controls.
10. Run an isolated mixed-workload soak and record failures with reproducible traces.

Physical keyboard/display checks remain necessary for a public release. Their absence must not defer Mac implementation or basic workspace functionality.

### Acceptance-to-phase map

This map assigns implementation and proof obligations, not passing status. **P1–P6** refer to the migration phases below. **All hosts** means Linux/macOS/Windows headless or pure-core coverage; **both clients** means native macOS and Windows/WSL. A later qualification phase repeats behavior established earlier; it does not excuse missing implementation coverage.

Existing evidence sources are [frame tests](../../crates/compi-protocol/src/frame.rs), [control protocol tests](../../crates/compi-protocol/src/lib.rs), [engine tests](../../crates/compi-daemon/src/terminal/mod.rs), [replica boundary tests](../../crates/compi-daemon/tests/terminal_compatibility.rs), [trace replay tests](../../crates/compi-daemon/src/terminal/trace.rs), [metadata tests](../../crates/compi-daemon/src/workspace_store.rs), [Windows daemon integration](../../crates/compi-daemon/tests/daemon_integration.rs), [Unix daemon integration](../../crates/compi-daemon/tests/unix_daemon_integration.rs), [Windows recipes](testcmds.md), and [historical observations](ACCEPTANCE_RESULTS_2026-09-02.md). [Completed work](COMPLETED.md) records dated native Windows/WSL and hosted three-OS core CI evidence; [next steps](NEXT_STEPS.md) records remaining qualification. Test presence and dated reports do not establish the full current Mac workspace or physical-input/display gate.

#### Automated and architectural acceptance

| ID | Requirement and observable proof | Implement / qualify | Platforms and retained evidence or gap |
|---|---|---|---|
| A1 | Control/screen round trips at the negotiated current protocol version; truncated/oversized frames reject before oversized allocation; incompatible versions reject; capabilities negotiate explicitly. | P1 establishes framed transport; P2 adds version handshake; P3 adds hierarchy protocol. | All hosts. Protocol 18 checks exact version and frame limits; explicit capability negotiation remains a baseline requirement, not a current Hello field. Historical v7 byte fixtures are regression evidence, not a compatibility promise. |
| A2 | Create nested trees, reject invalid mutations without partial changes, retain launch-failed panes, reorder/remove, conflict at stale revisions, and restore migrated metadata/backup. Inject failure around every commit boundary. | P3; P5 integrated repeat. | All hosts. Workspace actor, durable receipts, migrated backup/quarantine, and native Windows mutation/restart/probe coverage exist; exhaustive fault injection and full Mac workspace qualification remain to be proved. |
| A3 | Replica equals authority after deltas/resize; missing predecessors resnapshot; history pages stay bounded; eviction/reflow invalidate anchors; old generation/lifetime messages cannot corrupt new state. | P1 core; P2 recovery; P3 lifetime restarts; P4 client anchors; P5 repeat. | All hosts. Mirror/gap/reflow and stale-lifetime recovery are covered. Protocol 18 sends bounded scrollback in snapshots/deltas, not on-demand history pages or history-epoch/logical-line anchors; client restoration instead checks identity, sequence, dimensions, and content fingerprint. Paging/epoch requirements remain open. |
| A4 | Deterministic output/resize replays preserve Unicode, combining/wide cells, attributes/cursor, alternate screen/editing/margins, modes, engine replies, OSC handling, and Kitty transfer/place/delete behavior. | P1 and every engine-affecting change; P5 real applications. | All hosts; both clients for interaction. Engine and trace tests plus Windows graphics/TUI recipes exist; not all required interactions have automated coverage. |
| A5 | Actual PTYs support interactive shells, wait/exit, resize, and terminal replies; no piped-stdio substitute. | P2; P5 repeat. | Real Unix PTYs run on macOS/Linux and ConPTY/WSL on Windows; hosted three-OS core CI and native Mac/Windows shell smoke exist. Full interactive Mac qualification remains. |
| A6 | Executable/argv/cwd/env preserve quoting, spaces, native shell startup, locale, fresh context, job control, agent/helper access, OSC 7 inheritance, invalid-cwd diagnostics, and verified descendant cleanup. No secret environment values in metadata/logs. | P2; P3 lifecycle; P5 interactive repeat. | All hosts. Unix argv/cwd/env and descendant cleanup, Windows WSL shell/descendant tests, and Bash/Zsh cwd bridge coverage exist; physical Mac shell integration and full agent/helper/locale matrix remain to qualify. |
| A7 | Detach, client crash, reconnect, and simultaneous launch preserve the same process without extra shell creation; attachment conflict never steals control or causes resize fights. | P2 simple surfaces; P3 hierarchy; P4 windows/navigation. | All hosts headless; both clients. Unix and Windows detach/reconnect/conflict tests, native Mac simple reattach, and Windows multiwindow handoff evidence exist; full Mac workspace transfer remains unqualified. |
| A8 | Server loss reports truthful lost work; stale endpoint recovery checks ownership; malformed state is quarantined visibly; saved commands never auto-run; restart is explicit. | P2 endpoints/server failure; P3 durable recovery/restart. | All hosts. Unix private endpoint/stale-owner tests and Windows lost-work/quarantine/restart coverage exist; cross-platform recovery and failure-injection matrix remains a qualification obligation. |
| A9 | Pure layout minima/overflow/focus, command enablement/routing, platform shortcuts, slot ownership, state precedence, hidden membership, and fallback navigation have deterministic outcomes. | P1 extracts pure client behavior; P4 workspace client. | All hosts pure tests; both clients runtime checks. Layout, commands, exclusive window slots, and hidden navigation are implemented and exercised on Windows; native Mac layout/input behavior remains unqualified. |
| A10 | Protocol has no engine/UI/PTY/OS dependency; replicas consume wire DTOs, not engine instances; headless server graph excludes GPUI/installer; native clients use shared core. | P1 dependency extraction; P2 real all-host server. | Three product crates and isolated installer, dependency-boundary checks, hosted all-OS core jobs, and native Windows/Mac builds establish the architecture; Mac workspace interaction remains a separate qualification gate. |
| A11 | Per-user private endpoints/ACLs and peer authorization reject unauthorized access; race-safe instance ownership avoids duplicate servers; development instances isolate state/processes; no network listener. | P2; P5 platform repeat. | All hosts. Unix private sockets, peer checks and instance ownership plus Windows restricted pipes/isolated instances are implemented; security and lifecycle must continue to be verified per OS. |
| A12 | `compi-probe` uses the normal protocol for inspect, launch, attach, resize, and terminate; traces are opt-in, local, bounded, and replayable without UI. | P1 probe/replay; P2 Unix probe; P3 hierarchy; P6 optional agent metadata. | All hosts. Unix and Windows probe paths, hierarchy actions, bounded traces, and SSH relay support exist; real SSH host qualification and agent metadata await their stated gates. |
| A13 | Core tests run on three OSs; server builds/tests become real on three OSs; client builds on both primary OSs. Missing WSL runtime is reported, never silently counted as a pass. | P1 core CI; P2 all-host runtime and Mac client CI; P5 native qualification. | Hosted Linux/macOS/Windows core jobs and native Mac client build passed; qualified Windows WSL and Unix runtime integration also ran. Passing CI does not qualify Mac graphical workspace, physical input, or Linux desktop. |

#### Daily-use acceptance

The D-number matches the numbered daily-use procedure above. All rows qualify on **both clients in P5**, with platform/build/display/workload attribution.

| ID | Observable workflow | Implementation prerequisite | Retained evidence / remaining qualification |
|---|---|---|---|
| D1 | Source launch opens a real shell without installation; first run seeds once, later launches do not duplicate work. | P2 shell/startup; P3 initialized workspace. | Native Mac shell close/reopen and Windows first-run/empty-workspace evidence exist; full Mac workspace restoration remains. |
| D2 | Create sessions, reorder tabs, and build nested splits without respawning moved work. | P3 hierarchy; P4 UI. | Server hierarchy and native Windows tab/split/reorder workflows are implemented; native Mac workspace workflow remains unqualified. |
| D3 | Resize window/dividers, show/hide/resize the secondary sidebar, tear off/transfer tabs, cancel/fail a transfer, and relaunch; primary tabs remain available, sidebar width persists but new/relaunched windows start closed, and processes/tree survive window changes. | P4 layout/client state/window transfer. | Native Windows evidence covers split/sidebar, handoff, canceled drag, failed-destination rollback, and persistence; full Mac workspace transfer and physical native drag remain. |
| D4 | Shell editing/job control, Git, `less`, Vim/Neovim, `fzf` preview, and a real agent harness work interactively. | P1 preserved engine; P2 host/input. | Windows shell/TUI recipes retained; both-platform current runs required. |
| D5 | Unicode and exact wrapped selection copy, bracketed paste, mouse/focus/Shift override, validated links, OSC 52 policy, and graphics work; reattach never repeats clipboard/bell effects. | P1 core; P2 native adapters; P4 command focus. | Windows native terminal interaction and graphics coverage plus link and renderer tests exist; Mac IME/clipboard/graphics and the full physical interaction matrix remain. |
| D6 | Close/crash/reopen client onto the same live processes and split tree with valid navigation/anchors. | P2 persistence; P3 tree; P4 client state. | Native Mac single-surface and Windows split-tree close/reopen/selection evidence exist; complete Mac split navigation and process-preserving transfer remain. |
| D7 | Discover and restore hidden work; close tabs/panes in one click (or after the opt-in confirmation), remove workspaces only via explicit confirmation, and end only via the explicitly named End action; inspect final state and verify descendants are gone. | P2 cleanup; P3 lifecycle; P4 discovery/actions. | Hidden-slot membership, retained exited panes, descendant cleanup, and Windows close/confirmation UI are implemented; full Mac workflow and physical interaction remain. |
| D8 | Flood one pane while typing/navigating another; control/input remains usable and resync recovers bounded overflow. | P2 queues; P4 multiple panes. | Windows native `yes`-in-one-pane/input-in-another and bounded-backpressure integration tests exist; Mac multi-pane and attributable sustained-load measurements remain. |
| D9 | Narrow/minimum, maximized/fullscreen, scaling, mixed displays, native controls, IME/fonts, and offscreen focus remain usable without auto-collapse or pane zoom. | P2 native window/input; P4 constrained layout. | Windows display recipes and dated observations retained; physical checks on both platforms still required. |
| D10 | Isolated mixed-workload soak has no crash, input loss, cross-surface corruption, unexplained growth, or lifecycle leak; failures have bounded reproducible traces. | P1 trace retention; P2 host; P4 full workspace. | Windows soak tooling and resource checks exist; current mixed-pane Mac soak and attributable Mac resource measurements remain. |

#### Appearance, resource, and distribution acceptance

| ID | Requirement and observable proof | Implement / qualify | Platforms and gap |
|---|---|---|---|
| C1 | Versioned TOML validates independent settings; invalid executable never silently launches; profile/env/cwd/font/keybinding/limit/clipboard settings take effect; Open configuration works without rewriting user config. | P2 launch settings; P4 config/commands; P5 repeat. | Both clients, all-host launch resolution. Versioned configuration, provenance, scoped appearance saves, and Windows settings coverage exist; Mac native configuration interactions remain. |
| C2 | One keyboard-accessible catalog supports bundled/local search, favorites, targeted application/terminal preview, cancel, scoped apply, validated import, attributed export, and guarded local removal without detaching/resetting work. | P4; P5 repeat. | Both clients. Release tests and Windows native import/export, validation, target isolation, cancel, removal protection, write failure, and scoped persistence are exercised; Mac native qualification remains. |
| C3 | Compi Neutral is selectable without changing Dark Glass first-run defaults; shared background opacity and explicit Clear/Blurred/Opaque remain independent from both palettes; explicit cell backgrounds stay opaque; compact tab geometry preserves hover-close, keyboard focus, overflow, reorder, and tear-off. | P4; P5 native/display qualification. | Both clients. Windows native light/dark backdrop material checks, tab hover/cycling/reorder/tear-off, and narrow layouts are exercised; physical Mac display/accessibility and mixed-DPI qualification remain. |
| R1 | During sustained output, input/control and navigation remain usable; paint meets the measured display frame budget. Record input-to-presentation separately from paint CPU and physical frame pacing. | P2 simple view; P4 panes; P5 qualification. | Both clients. Historical Windows timing is diagnostic input only. |
| R2 | Queues, history/pages, image transfers/decodes/caches, and traces remain bounded; render visible rows/graphics, decode off UI thread, and coalesce repaint. | P1 core limits; P2 queues; P4 renderer; P5 measure. | Bounded queues, images, caches, and traces exist; on-demand history paging is a requirement not implemented in protocol 19, and all-platform aggregate resource proof remains. |
| R3 | Repeated create/split/resize/detach/reconnect/end and mixed soak show no leaked processes, threads, handles/FDs, CPU, private/working-set or GPU-memory growth. Measure empty client/server, marginal active/idle/detached surfaces, and pane/history costs separately. | P2 lifecycle; P4 full operations; P5 qualification. | Windows handle-cycle tests and native Linux PTY/process tests exist; Mac mixed-pane soak and attributable marginal resources remain. |
| R4 | Attribute cold/warm launch, reconnect, ready-for-input, and memory/latency reports to hardware/build/display/workload; set numeric budgets from those baselines and report missing physical checks. | P2 diagnostic baseline; P5 release budgets. | Mac simple-shell startup diagnostics and Windows metrics exist, not complete Mac workspace or input-to-presentation/frame-pacing budgets. |
| X1 | Source builds need no installer; idle shutdown never abandons live detached work; version mismatch never silently upgrades/kills processes; intentional interruption warns about affected work. | P2 lifecycle/version handling; P3 incompatible metadata upgrade; P6 distribution. | Mac/Windows source and packaged client/daemon smoke preserve work; protocol mismatch rejects rather than killing an older daemon. Cross-version upgrades require deliberate process accounting. |
| X2 | Runnable Mac/Windows dogfood artifacts precede public-release qualification; packaging, signing/notarization, upgrade, repair/removal, and clean-machine checks use exact attributable artifacts. | P5 dogfood; P6 distribution. | Windows unsigned installer/portable package and ad-hoc-signed Mac app/DMG built and passed native launch/reconnect smoke. Mac dogfood, real signing/notarization, old-to-new upgrade, and clean-profile qualification remain; no public release claim. |

Together A1–A13, D1–D10, C1–C3, R1–R4, and X1–X2 cover the automated list, daily-use list, resource gates, and product definition of done. They do not qualify Linux desktop or any explicitly excluded feature.

### Phase 0 decision scenarios

These are expected outcomes to turn into behavior checks in the assigned phases, not executed tests or proof that the features exist.

| Scenario | Required outcome | Owner |
|---|---|---|
| Restart surface while server survives; old delta/history/image result arrives late. | New lifetime and fresh attachment/snapshot; all old-key work is ignored and old anchors cleared. | P3, A3 |
| Reconnect unchanged lifetime after history eviction or reflow. | Snapshot first; restore only proven anchors, otherwise clear selection and return to live bottom. | P2/P4, A3 |
| Disconnect after a durable split commit but before its reply. | Exact mutation retry returns receipt; one pane and at most one launch attempt. Expired receipt requires reconciliation, not blind resubmission. | P3, A2 |
| Split spawn fails after durable `starting`; initial persistence fails before commit. | First case retains a complete failed pane; second changes nothing and launches nothing. | P3, A2 |
| Replacement succeeds but durability result is uncertain; process exit cannot be persisted. | Mutations/dispatch pause; no false success. Reconcile durability, report real exit non-durably, then commit it before resuming. | P3, A2/A8 |
| Removal kills some descendants but another survives. | Retain affected tree and per-target truthful status with retry; never publish completed deletion. | P3, A2/A6 |
| Server restarts with `starting` or pending removal. | Old potentially live lifetimes become lost; no auto-launch or auto-delete; explicit recovery only. | P3, A8 |
| Two windows open together, hide different tabs, and close/relaunch. | Exclusive distinct slots, independent exclusions, deterministic slot reuse, no extra shells or control takeover. | P4, A7/A9 |
| Selected tab disappears, all tabs are hidden, or a workspace was deliberately emptied. | Deterministic next/previous fallback or empty view; prune only against authoritative state; never reseed. | P3/P4, A9/D1 |
| CLI theme override, canceled preview, failed state write, and reset client layout. | Overrides/previews do not leak into saved preference; failed save is visible; reset is slot-local and non-destructive. | P4, C1/C2 |
| Nested split tree exceeds the window after shrinking/font size/DPI change. | Minimum-sized canvas scrolls; all leaves remain reachable, PTYs size to allocated panes, tree/ratios/sidebar collapse are unchanged. | P4, A9/D3/D9 |
| Divider drag races a tree change or its final commit fails. | Cancel stale drag or restore committed layout and PTY sizes; never commit against another tree revision. | P4, A2/A9 |
| Tear off a split tab, drop into another window, cancel, or fail midway through attachment handoff. | Same tab/tree/process lifetimes, exclusive control, independent window presentation, truthful recovery, and no implicit shell creation; transferred membership survives relaunch. | P4, A7/A9/D3 |

## Migration and build order

This is a migration of a working terminal, not a blank-slate rewrite. Keep the existing Windows behavior covered while making the same product usable on Mac.

### 1. Extract the neutral foundation

- Separate protocol, terminal engine, and client replication from GPUI and Windows imports.
- Make the server build graph independent of GPUI and installer dependencies.
- Preserve terminal replay and protocol recovery coverage.
- Add Linux/macOS neutral-core CI immediately.

Done when core tests run on all three OS targets and headless server builds do not require graphics tooling.

#### First extraction change

This is a compatibility-preserving dependency change, not the complete Phase 1 or a cross-platform runtime claim.

**Scope**

- Establish three product crates: shared `compi-protocol`, process-owning `compi-daemon`, and user-facing `compi-client`.
- Extract the pre-migration protocol/framing and terminal screen DTOs/codecs into `compi-protocol`. Preserve public wire fields, serde names, enum/field ordering, bincode configuration, frame kind values, and protocol version **7**.
- Keep `TerminalState`, parser, buffers, terminal semantics, and deterministic replay behavior in the daemon's terminal module. Keep wire DTO definitions independent of engine implementation and convert engine output at the daemon/session boundary without avoidable whole-grid copies.
- Keep `ScreenMirror`, `MirrorApply`, pure interaction helpers, daemon connection, probe, and GPUI renderer in `compi-client`, consuming only the shared protocol contract.
- Migrate all affected imports in the daemon, client, renderer, probe, traces, and tests directly. No old-module re-export shims or duplicate parsers/codecs. Preserve opt-in bounded trace recording and UI-independent replay.
- Add Linux/macOS/Windows CI jobs that test the three product crates; retain the Windows application/integration path separately. The daemon's production dependency graph must remain free of GPUI and installer dependencies.

**Observable acceptance**

1. Before moving code, capture representative v7 control and screen wire fixtures using the current codecs. Both old and extracted decoders consume them with equal values; extracted encoding produces the same bytes, including snapshots, deltas, graphics, and optional control fields. The frame remains little-endian `u32` payload-byte count, then `u8` kind, then payload; the count excludes both header fields. Preserve the existing 16 MiB frame and 1 MiB control limits.
2. Existing terminal/replay/replica behavioral cases run against their new owners on all three OSs. Replaying output and resize yields the same renderable state and terminal replies; a missing delta still requests recovery and resnapshot restores equivalence.
3. Dependency inspection proves `compi-protocol` has no PTY or graphics dependency, `compi-client` has no daemon or PTY dependency, and the daemon's production graph has no GPUI, client, or installer dependency.
4. Windows binaries and probe still build. On a qualified Windows/WSL host, exercise real create/input/resize/detach/reattach/terminate plus the existing daemon integration regressions. Missing host access is reported as unverified, not a runtime pass or completed extraction gate.
5. Terminal semantics, persistence format, control conflicts, and user-visible Windows behavior remain unchanged. No new Phase 0 identity/revision fields are slipped into v7.

**Excluded:** engine replacement, `portable-pty`, Unix hosting/transport, workspace schema migration/actor, process-lifetime protocol changes, splits, theme picker, and UI redesign. These belong to later named phases.

The three product boundaries and isolated installer are implemented; Phase 1's hosted three-OS core CI gate passed. Phase 2 supplied real Unix adapters and an all-host runtime, not a cfg-disabled no-op daemon.

### 2. Prove a real Mac terminal end to end

- Integrate `portable-pty` and host launch descriptions.
- Add Unix local transport and platform paths.
- Enable the same server/client application modules on Mac.
- Implement native Mac window, font, clipboard, key, and input behavior.
- Keep the initial view simple while proving the shared execution path.

Done when a Mac window opens a native shell, handles interactive programs and resize, then closes/reopens onto the same live surface. Windows/WSL still passes its regression path.

**Implementation status (2026-09-06):** the shared Unix server, native Mac GPUI client, launch description, private Unix transport/paths, and Linux runtime CI coverage are implemented. Real Mac verification includes native shell startup, readable rendering, AppKit text input, Vim editing, resize, native close, and ordinary reattachment to the live session. This is not full phase qualification: physical Mac input/display checks and native Linux/Windows regressions remain outstanding. Windows retains the suspended-before-job ConPTY backend pending portable-PTY ownership acceptance. See the [Phase 2 implementation evidence](COMPLETED.md#phase-2--native-mac-runtime-implemented).

### 3. Introduce workspace ownership and migration

- Add session/tab/pane/surface IDs and the workspace actor.
- Map each old shell-session record to a surface inside a tab in an imported session.
- Migrate metadata with backup and explicit version checks.
- Require a warned server restart for incompatible live-state upgrades; do not promise in-place process migration.
- Add atomic workspace persistence and lost-surface recovery.

Done when the protocol and headless tools manipulate the hierarchy, survive client disconnection, and restore truthful structural state after server restart.

### 4. Deliver the full workspace client

- Build workspace navigation over existing server sessions, terminal tab ordering, and nested splits, without a separate user-facing session layer.
- Add draggable dividers, pane focus, primary top terminal tabs, and a secondary resizable workspace sidebar hidden until explicitly summoned. Remember sidebar width, not visibility across relaunch; every new window starts closed.
- Add tab tear-off into new native windows and transfer into existing windows, with explicit attachment handoff, failure recovery, and durable per-window membership.
- Add the command registry, palette, and platform keybindings.
- Establish application and terminal tokens, Dark Glass and Compi Neutral, then extend the existing catalog, Quick Appearance, and Settings with independent axes and local data-only import/export. Support scoped 10–100% shared background opacity with Clear/Blurred/Opaque material, keep explicit terminal cell backgrounds opaque, and provide readable reduced-transparency fallbacks.
- Persist client-local state independently of server structure.
- Implement non-destructive detach and clearly named termination/removal actions.

Done when the full daily-use workspace can be created, moved between native windows, and reopened on Mac and Windows without process restarts caused by layout or window changes.

**Implementation status (2026-09-07):** the full client is implemented with native Windows/WSL evidence in [completed work](COMPLETED.md#phase-4--workspace-client-implemented). Protocol v9 contains the narrow launch/split/clear-history extensions needed by this client; there is no new PTY or terminal-engine replacement. Native Mac execution and shared-baseline qualification remain open. Viewport restoration requires matching server generation, process lifetime, snapshot sequence, dimensions, and content fingerprint; uncertain anchors are discarded. Divider commits may refresh metadata-only revisions only while the captured tree and server identity remain unchanged, and only explicitly rejected revision conflicts may be retried.

**Current implementation (2026-10-05):** protocol 16 also includes bounded directory listing/search, one-shot shell-origin file/project pickers, Kitty keyboard flags, split-pane detachment without process replacement, `ArrangeTab`/`MergeTabs`/`SplitMergedTabs` pane arrangements that only move existing leaves, and shell prompt detection/preview/planned application. Native Windows/WSL interaction and hosted three-OS core CI have evidence in [completed work](COMPLETED.md); full native Mac workspace, physical input/display and mixed-pane resource qualification, and a successful real-host SSH relay run remain open. These are qualification gaps, not absent server hierarchy or client controls.

### 5. Qualify the shared baseline

- Run the representative workflows and mixed-pane soak on both platforms.
- Address narrow-window, font, IME, clipboard, scaling, and native-control failures.
- Publish attributable latency/resource measurements and missing coverage.
- Produce runnable Mac and Windows dogfood artifacts.

Done when the owner can work on Compi using Compi on either primary machine. A Windows-only release candidate is not completion of this baseline.

### 6. Qualify distribution and extend process use

- Finish platform signing/notarization, version-to-version upgrade, and clean-machine qualification.
- Keep the local and SSH `compi-probe` workflows on the same launch, workspace, and lifecycle contracts.
- Add optional agent discovery metadata only for a concrete consumer; do not infer agents from commands or process names.
- Keep process hosting separate from agent memory, credentials, steering, and orchestration.

The launch API is generic. An agent is a process in a surface, not a different server architecture.

## Explicitly outside this baseline

- Process resurrection after server death, reboot, or runtime termination.
- Compi-owned network listeners, automatic remote discovery, cloud accounts/relays, and cross-machine workspace synchronization.
- Shared multi-user workspaces or simultaneous controlling clients on one surface.
- Arbitrary dock frameworks, detachable tool panels outside the window, and non-terminal pane applications. Floating existing panes inside a window is covered by [Primary tabs and optional sidebar](#primary-tabs-and-optional-sidebar).
- A web client, phone client, plugin runtime, or React/Bun/gpuix migration.
- A full graphical preferences application.
- Disk-persisted terminal history/checkpoint restoration across server restart.
- Unmeasured memory parking and process/thread scheduling redesigns.
- Full graphics-protocol parity beyond the declared terminal support.
- Embedded agent orchestration, model providers, memory systems, or credential management.

These exclusions do not include Mac support, native Unix hosting, split layouts, or basic customization. Those are the baseline.

## Definition of done

Compi's new baseline is complete when:

- The owner can build, run, develop, and dogfood the native client on Mac and Windows.
- The server and terminal engine are platform-neutral in their dependencies and domain model.
- Real PTYs and local transports work through platform adapters.
- Workspaces, sessions, tabs, panes, and surfaces are distinct, functioning concepts.
- Nested split trees persist without owning the lifetime of their processes through the client.
- Primary terminal tabs remain usable without the optional sidebar. Sidebar width, window state, focus, and accepted theme remain client-local and remembered; sidebar visibility is transient and every new/relaunched window starts closed.
- Terminal tabs and their complete split layouts move into new or existing native windows without changing process lifetimes, stealing control, or losing discoverable work on failure.
- The command palette exposes the ordinary workspace and process controls.
- Users can discover, import/export, preview, cancel, independently select, and restore application/terminal themes across relaunch without editing configuration or interrupting terminal work.
- Closing and reopening returns to live work without duplication, data corruption, or implicit termination.
- Lost processes are reported truthfully and restart requires explicit action.
- Both primary platforms pass the shared daily-use qualification with remaining distribution-only gaps identified.

Compi is not a Windows application waiting for a Mac port. It is one persistent terminal workspace with native platform integrations.

## References

- [Compi repository](https://github.com/cloudboy-jh/compi): existing implementation to migrate and preserve where compatible.
- [SuperTerminal repository](https://github.com/sonnylazuardi/superterminal): reference for workspace structure, native terminal-first interaction, and platform separation, not a mandate to copy its stack.
- [Next steps](NEXT_STEPS.md): open work.
- [Completed work](COMPLETED.md): implemented phases and dated verification evidence.
- [Windows terminal test recipes](testcmds.md): existing exercises to adapt to the cross-platform qualification matrix.
- [Historical Windows acceptance results](ACCEPTANCE_RESULTS_2026-09-02.md): dated evidence from the previous implementation, not current baseline qualification.
