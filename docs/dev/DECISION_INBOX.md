# Decision Inbox

Plan, not shipped. [Next steps](NEXT_STEPS.md#next) sets the build order.

## What you see

Open **Inbox** from the sidebar or palette. The sidebar count answers “How many items need me?” across this Compi instance's workspaces, including background tabs and other windows. Start on **Needs you**. Keep **Working** and **Done** one click away, even when the count is zero. Filter by project without changing workspaces.

```text
Inbox                                      All projects ▾
Needs you  3        Working  4        Done  2

Compi    Allow the agent to run cargo test?     OMP       Open thread
Site     Which branch should ship?              Codex     Open thread
Tools    Build failed                           Terminal  Open pane
```

Lead with the decision or failure, then the project, thread or program and location. Show the actual question only when the source provides it; otherwise say “Question waiting”. Select a row for context. Enter opens the source, never approves it. Back restores the filter, position and selection. If the item moved, keep the next row in reach rather than jumping to the top. New requests never steal focus.

A finished build goes to **Done**. A request to sign off on that build belongs in **Needs you**. The difference is an explicit request, not whether the result is unread. Reading a row, dismissing a toast, marking a diff reviewed and granting permission are four different actions.

## 1. Find the right work

Use the daemon's existing [program status records](../../crates/compi-protocol/src/program_status.rs) and `WatchProgramStatus` snapshot and updates. Join them to workspace, tab, pane and project metadata. Don't scrape terminal text, poll Git, fetch every transcript or maintain a second notification log.

| Section | Include | Order |
| --- | --- | --- |
| Needs you | Blocked on permission, question or sign-in; unresolved failures; later, explicit review and plan requests | Blocked first, then failed, then requested reviews. Oldest waiting first within each group. |
| Working | Running work with no pending decision | Most recently started first. |
| Done | Finished results still reported by the source; later, completed tasks with evidence | Most recently finished first. |

- One row per chat ID or terminal program record (terminal ID, process lifetime and record path), not per tab, window or notification. A chat and a shell sharing a pane can both have work. Don't duplicate a chat when two windows see it. Hide idle records. Use the same row when a source changes state.
- Record when the state first appears, not every progress change. The initial snapshot has no event times: use stable project, title and source ID ordering for ties. Keep selection by identity, not list index.
- Resolve the current location when opening. Follow a moved pane to its workspace and window. If it closed, refresh the list; never open a replacement process at the same location. Rebuild from the fresh snapshot after reconnect without notifying again.
- Initially **Done** is recent status, not permanent history. Respect [existing acknowledgement rules](../user/USAGE.md#program-status): typing in the source can clear a result. Reading Inbox must not clear it. Project history and pending sign-offs must survive that acknowledgement once Review is integrated.

**Check:** In `cargo dev`, run two chats and a terminal across two workspaces. Block one chat, finish the other and fail the terminal command. Expect two items needing you, none working and one done. Answer in chat; the same item moves to Working. Move its pane, reconnect and open it again. No duplicates, stale destinations or extra alerts.

## 2. Answer without switching threads

Open a selected chat's current request on demand. Reuse the chat's question fields, choices and validation. For a permission, show the exact tool, arguments, location and scope before offering a one-time decision. Terminal status is a report, not an authenticated request: open the terminal for input or sign-in. Never turn program-supplied text into a button that executes a command.

Bind the answer to the live session, request ID and displayed request. Recheck at the daemon, allow one response, and update the list from the source. If the request changed, was answered elsewhere or the reply was lost, refresh before offering another action. Never replay an approval. Keep **Open thread** when the necessary checks are unavailable. See [PR #3](https://github.com/cloudboy-jh/compi/pull/3).

**Check:** Answer in another window while the first has a form open. A stale click must not answer the next request, even for two identical calls in one turn. Disconnect during submission and verify that reconnect does not resubmit it.

## 3. Inspect results

Open [Review](REVIEW_PANE.md) inside the item. Show **Goal · Result · Checks**, the combined diff, logs and screenshots. Send selected lines and comments back to the author. Keep project history reachable from Inbox even when there is nothing to decide. Route existing Review entry points there only once they retain their scope, shortcuts and saved state.

An explicit review request identifies the task and revision. A new revision invalidates a pending sign-off on the old one. Marking one task reviewed must not hide another task's interleaved commits. A routine completion stays in Done without adding to the badge.

**Check:** Inspect two tasks on one branch, review just one, then push another commit. The other task and the new change remain visible. Confirm that feedback opens the correct thread and that a missing check is not shown as passed.

## 4. Follow a PR from plan to result

Expand one [PR item](PR_PANE.md) for the head agent's plan, child worktrees and combined result. Review the plan before starting. Group routine child updates under the parent. Show each blocking request inside it and count the parent once; resolving one request must not hide another. Return to the same item for failed checks and final sign-off. Compi shows and routes the decisions; the head agent manages the work.

**Check:** Start a plan with two children. Block both, resolve one, then finish both. Expect one item throughout, still needing you after the first answer. Changing the PR head invalidates the old merge approval.

## Design references

[PR #1](https://github.com/cloudboy-jh/compi/pull/1) proposed evidence and a ranked decisions list. This plan puts the list first. It takes the status grouping from [Rex](../research/polish/rex.md) and the idea of collecting feedback with links to its source from [Tern](../research/polish/tern.md). No separate Activity dashboard, PR board or cloud service.
