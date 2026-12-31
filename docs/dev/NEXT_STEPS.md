# Compi next steps

Product backlog: the vault's `feat and bugs.md`. Shipped work and checks: [Completed work](COMPLETED.md) and [release notes](../user/release-notes.md). Release steps: [Release flow](RELEASE-FLOW.md).

Latest public release: [0.12.1](https://github.com/cloudboy-jh/compi/releases/tag/v0.12.1) (`1e76edd`). Both native packages qualify only daemon 0.12.1, protocol 53. Updating requires consent to restart the local daemon and end its running shells and chats.

[Release checks](https://github.com/cloudboy-jh/compi/actions/runs/52867863810) passed. Read back all 12 assets, nine checksums, both signed updates and the signed repair installer. The 0.12.0 Windows client discovered 0.12.1 and displayed its signed summary without downloading it.

## Next

**Build the [Decision Inbox](DECISION_INBOX.md) first.** One place across workspaces for decisions, progress and results. This replaces the Review-first order proposed in [PR #1](https://github.com/cloudboy-jh/compi/pull/1). Activity is the list, Review and PR work are details opened from it.

1. **Find what needs you.** Show **Needs you · Working · Done** from existing chat and terminal status. Open the exact thread or pane and return to the same list.
2. **Decide in place.** Answer questions and handle approvals without leaving the list. Require a fresh, single-use request before enabling inline approvals ([safety proposal, PR #3](https://github.com/cloudboy-jh/compi/pull/3)).
3. **[Review results](REVIEW_PANE.md).** Task cards, terminal and **you** credit, combined diffs, screenshots, logs and feedback to the writing thread. Keep project history available without a pending decision.
4. **[Manage PR work](PR_PANE.md).** Approve a plan, follow child worktrees and resolve exceptions or sign off from the same item.
5. **Project rules.** Per-project approval defaults and optional worktree-only runs.

## Checks on existing builds

- **Agent access:** sign in to Pi in WSL (`pi`, then `/login`) before `agent-smoke --agent pi --env wsl`. The 0.10.3 run reported no API key. Claude Code also needs a fresh login.
- **Review:** verify a real chat's commit credit and open the linked thread from its agent mark. WSL, upstream and co-author fixture checks are in [Completed work](COMPLETED.md). Check that **Mark reviewed**, commit and uncommitted rows, WSL-only repositories and the upstream divider still work when moving Review into Inbox.
- **Audit fixes on screen:** paste text containing `ESC[201~` into a shell; keep typing while the close prompt's Save runs; leave a window idle and confirm the daemon stays stopped and no `ssh` is respawned on an SSH target; resume a Claude Code session and see its history; two OMP permission asks in one turn; an OpenCode chat across a dropped event stream; macOS quit leaving no `update-gui-hosts-v1` entry.
- **Steering:** steer Claude Code during a tool call and during its final reply (the second should run as the next turn). Change Codex reasoning mid-turn and verify the next message queues. Stop with untaken steers and verify they precede ordinary queued prompts. Ordinary paused queues, Clear and Send now were checked on Windows.
- **Motion on screen** (see [Completed work](COMPLETED.md) and [Motion](MOTION.md)): the 144 Hz takes on 2026-12-09 ran in `cargo dev` (dependencies optimized); re-record on a release build. Check the stream fade and eased follow during a long reply, a pending message turning solid, toasts, tab-strip highlight slide and tab-menu exit, divider drag over a chat, Settings transitions, Motion Subtle and Off, light themes without pane outlines, and macOS. Check where keys go while a close is pending. GPUI tooltips still redraw every cached view for one frame on show and hide.

## From Rex 1.0

Remaining Rex backlog, in order within this list. Full notes: the vault's `References/Rex 1.0 takeaways.md`. [PR #4](https://github.com/cloudboy-jh/compi/pull/4) proposes how to restore terminal history; it is independent of Inbox.

1. **Nothing lost on restart.** Save each terminal's scrollback so a daemon restart brings back the screen, not an empty shell in the last folder (`workspace_store.rs` stores no screen contents). Keep the old daemon when the protocol and workspace format didn't change (see Updates that keep shells below). Support the Program Resume Protocol (OSC 7577) so agents run in a terminal come back too.
2. **Find in a terminal.** Find in scrollback, keyboard copy mode, and jump to previous/next prompt. OSC 133 prompt marks are parsed but not kept (`terminal/mod.rs`).
3. **Settings with a left sidebar.** Move the 11 sections from the top icon strip into a left list, put rarely used options on their own sub-pages instead of under Advanced, and make every setting a palette command.
4. **Fewer dialogs.** Rename tabs, threads, workspaces and groups in place instead of the 9 text-entry dialogs. Make closing a pane undoable (reopen with its programs running) instead of confirming first. Turn Diagnostics into a Settings page with Copy.
5. **Inbox notification options.** Taskbar count, Mark as unread, Mute tab, notification and sound choices for each status. Use the Inbox list above, not a second Activity view.
6. **One-click agent setup.** "Teach agents to use Compi" under Settings → Agents, installing a skill and hooks for Claude Code, Codex, OpenCode, Pi and OMP. Add `compi wait` (exit code of a pane's command), `run --label` and an event stream.
7. **Back and forward** across panes, tabs and projects.
8. **Windows touches:** shells in the taskbar's right-click menu, shell icons in the new-tab menu, new windows offset from existing ones, a global quick-terminal hotkey.
9. **Smaller:** Copy debug info, a preview update channel, listening-port detection instead of reading `localhost:` from the screen, OSC 9/777 notifications.

Not taken: Lua config, Tailscale and phone apps, glass materials, cursor shaders.

## Release follow-through

- Not seen natively: the macOS app, the Agents card's **Installed …** line off Windows, providers, project dragging and sidebar dragging on macOS.
- Installed Windows 0.9.6: the healthy Background service case was checked; the stale-service Restart/Repair buttons still need a disposable installation with an older service. See [installed results](COMPLETED.md).
- Check `/logout` in a live chat, returning from Changes and Browser picks, and pinning a running window.
- Check **System** follows a Windows light/dark switch while Compi runs, Interface size above 14 on the new Settings rows and previews, and the Settings redesign on macOS.
- **0.9.9 notification sounds:** Windows dev showed both live in-app notifications after a restart with different sounds saved. Audible playback and system quiet-mode behavior still need checks. On the packaged macOS app, also exercise WAV/MP3 import, preview and removal. See [completed polish](COMPLETED.md#command-palette-keyboard-and-notification-polish-v099).
- **Palette:** Check Ctrl+Enter (Cmd+Enter) opens the highlighted editable shortcut, and Backspace from an empty family filter returns to the main list.

## 0.7.4: not seen yet

- Clicking a chat's notification to open it; the focused chat staying quiet (needs Compi active); typing in the composer clearing done.
- A chat's pane dot, floating title, sidebar and palette lines and hover card.
- OMP's blocking task path (`details.results[]`). Cancellation with a running sub-agent was checked in the Windows preview.
- Settings → Chat: another Approvals choice picked in Settings, Queue, Beside, the agents bar off.
- A Windows (`omp.exe`) chat's approval lookup and status.

## 0.8.0: checks left

- Added/removed markers in chat diffs; a finished sub-agent no longer looking busy.
- macOS browser views and icon rendering remain unchecked. Physical Ctrl/Cmd-click on a local link and the view-toggle chord while the web page has the keyboard also remain unobserved.

## Planned, later

- **Agent safety guardrails:** exact-call state-bound approvals, observation-bound execution before tool dispatch, and reconciliation with evidence-gated completion (NOCA-aligned harness controls). Spec: [Agent safety guardrails](AGENT_SAFETY_GUARDRAILS.md).
- **Remote:** attach to another machine's sessions over Tailscale when wanted; no cloud component or phone app.
- **More Windows shells:** cmd. PowerShell tabs run PowerShell 7 when installed (0.9.7).

- **Updates that keep shells.** Release metadata qualifies only the release's own daemon (`qualified_daemons = [version]` in the smoke scripts), so every update restarts the daemon, even with the protocol unchanged. Qualify the previous daemon when protocol and workspace format did not change.
- **Updater upkeep.** A repair from Settings → Apps after Setup removed its run folder is untested. Root `Compi-Setup.exe` still changes only through Setup. Setup and the in-app updater keep two journals and two scheduled-task guards. The 0.1.x–0.3.0 migration paths and `INSTALLER_UPDATES_PLAN.md` (a 0.1.3-era plan) are out of date. macOS activation has never run natively.

## Open bugs

- Chat text overlap after resizing a window (reported 2026-11-09). One cause fixed for 0.7.3: tool rows whose title has line breaks drew over the rows below. Not confirmed to be the reported case; needs a screenshot or steps if it comes back.
- A Windows preview with several drafts logged a failed save of `listed-models.json` (OS error 2). Check concurrent writes to `listed-models.json.partial`; the cache existed after restart.
- A Windows checkout can give `assets/compi-monitor.sh` CRLF endings. Running daemon tests directly from WSL then fails the two shell collector checks; the same source with LF passed.

## CI and release

- **0.10.3 Windows release gates.** Run the portable smoke and blocking installed-update qualification on a fresh hosted runner. Verify the stale-service warning clears after silent repair, and confirm GUI attachment to the original shell. If it fails, inspect the retained diagnostics and use the [installed-only rerun](testcmds.md#installer-and-in-app-update-qualification). An installed-only pass does not unblock the draft by itself.
- **Windows handles:** compare hosted counts after GPU initialization, surface cycles and sequential and concurrent client disconnects. The regression limit remains +4; the earlier intermittent +15 was not attributed to a single cause.
- **compi.dev email obfuscation.** Cloudflare's Scrape Shield → Email Address Obfuscation is on for the compi.dev zone, so `/docs` shows the `dev@example.com` samples as "[email protected]" (2 `cdn-cgi/l/email-protection` references on 2026-12-07). Turn it off for the zone; `curl -sL https://compi.dev/docs | grep -c cdn-cgi/l/email-protection` should print 0.

## Not yet checked

- **macOS on screen:** editor, file safety, diff and Git, settings phases 3a–3f; Monitor; Browser pane and home page; file previews (all five phases) and display scaling; notifications (a click on a notification, an installed signed build); Open with and Finder entries; tab groups; agent chat; native update activation.
- **Windows by hand** (posted input carries no modifier state): Ctrl+E, Ctrl+F in previews and pages; Ctrl+L, F6, Escape, Alt+Left/Right and Compi chords while a Browser page has the keyboard; a click on a Windows toast, Focus Assist; Open with clicked in Explorer on an installed build; physical wheel and trackpad scrolling, snap layouts and edge drags with omp redrawing.
- **Agent chat:** **Open in diff**; a Windows (`omp.exe`) chat's second listing page; a session missing from the first listing page after a daemon restart; the WSL "isn't installed" (exit 127) case; a link click.
- **Never seen live:** Recover unsaved edits; moving a tab with unsaved edits to another window; the `e` expand-all key; the `conflicted` gutter label; the Stale notice; a hook error under the commit box; a confirmed discard; hunk staging on a `/mnt/c` repo; `command run` of a command that opens a dialog.
- **Elsewhere:** a PC that never had WSL; Windows-host and SSH file environments; SSH note files; IME in the editor; Program Status settings rows on screen and Claude Code reports.

## Gaps to keep or drop

- Text selection in diffs; diff settings not saved between sessions.
- Long folder names squeeze their icon in the Files tree.
- The tab strip scrolls sideways without an indicator.
- material-light's muted text is below AA (4.2:1 opaque, 2.8:1 with transparency).
