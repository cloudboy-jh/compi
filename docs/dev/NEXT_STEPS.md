# Compi next steps

Open work only. Product scope and order live in the vault's `feat and bugs.md`; shipped work and its checks are in [Completed work](COMPLETED.md) and [release notes](../user/release-notes.md). Release steps: [Release flow](RELEASE-FLOW.md).

Latest public release: [0.9.9](https://github.com/cloudboy-jh/compi/releases/tag/v0.9.9) (`04e8012`, published 2026-12-06), daemon protocol 47, workspace format 12. [Qualification and updater read-back](COMPLETED.md#v099-release-qualification).

Agent-era build order (Dec 2026): [Work priorities](PRIORITIES.md).

## Next

- **Pi agent-smoke in WSL** (`--agent pi --env wsl`). Pi in WSL needs a sign-in first (`pi`, then `/login`); until then the chat shows Pi's "No API key found" and the smoke fails. npm's newest Pi is 1.7.0; the driver was recorded against 0.84.1.
- **Review, step 1 on screen** (built 2026-12-02, protocol 47; see [Completed work](COMPLETED.md)): click Mark reviewed, a commit row, the uncommitted row and an agent mark; see chat credit on a real thread's commit, a WSL-only repository, and the "Pushed to" divider on a branch with an upstream. Then step 2 per [Review view](REVIEW_PANE.md): terminal credit and **you**, task cards, the project line's one diff.
- **Audit fixes on screen** (built 2026-12-03, no protocol change; see [Completed work](COMPLETED.md)): paste text holding `ESC[201~` into a shell; switch a draft's agent after picking a stricter approval; keep typing while the close prompt's Save runs; leave a window idle and confirm the daemon stays stopped and no `ssh` is respawned on an SSH target; resume a Claude Code session and see its history; two OMP permission asks in one turn; an OpenCode chat across a dropped event stream; macOS quit leaving no `update-gui-hosts-v1` entry.
- **Audit, remaining mediums:** Daemon shutdown doesn't flush threads or stop `opencode serve` on Unix; `uploaded-images` has no cleanup (4,096 files / 512 MiB cap); git status polls every 2 s in inactive windows; launching Compi fails during a background update download or startup prune; `compi-setup` tests don't run in CI; `journal_cannot_redirect_recovery_into_unowned_stage` errors before its check; `git/worktree.rs` `TempRepo::new` still skips silently when setup fails; installed-update CI is `continue-on-error`.
- **Steering on screen** (protocol 49; see [Completed work](COMPLETED.md)): steer a running Claude Code turn during a tool call and during its final reply (the second should run as the next turn by itself); steer Codex, and change its reasoning mid-turn (the message should queue); Stop with steered messages waiting and see **Queue paused** with them first, then **Send now** and **Clear**. Claude Code's mid-turn behaviour was read from its shipped schema, not recorded live (the probe's sign-in had expired).
- **Motion on screen** (unreleased; see [Completed work](COMPLETED.md) and [Motion](MOTION.md)): the 144 Hz takes on 2026-12-09 ran in `cargo dev` (dependencies optimized); re-record once on a release build before the next version. Seen in those takes: chat, sidebar and terminal wheel glides at 144 fps, a fast flick leaving the end, sidebar show/hide and card hover fades, split and close-pane landings, sidebar fold, model picker fade, palette closing on one Esc, live resize drawing throughout. Not seen yet: the stream fade and eased follow during a long reply, the pending sent message turning solid, toasts, tab-strip highlight slide and tab-menu exit, divider drag over a chat, Settings section cross-fade and search rows closing, switches sliding, Motion Subtle and Off, light themes without pane outlines, and macOS. Keys typed in the ~300 ms between closing a pane and the daemon's reply still go to the closing shell. GPUI's tooltips call `window.refresh()` when they show or hide, which redraws every cached view for one frame; avoiding that needs a patch to `gpui-pre`.

## From Rex 1.0

Compared on 2026-12-03 against Superlogical's Rex 1.0 launch, checked in Compi's source. Full notes and evidence: the vault's `References/Rex 1.0 takeaways.md`. In order:

1. **Nothing lost on restart.** Save each terminal's scrollback so a daemon restart brings back the screen, not an empty shell in the last folder (`workspace_store.rs` stores no screen contents). Keep the old daemon when the protocol and workspace format didn't change (see Updates that keep shells below). Support the Program Resume Protocol (OSC 7577) so agents run in a terminal come back too.
2. **Find in a terminal.** Find in scrollback, keyboard copy mode, and jump to previous/next prompt. OSC 133 prompt marks are parsed but not kept (`terminal/mod.rs`).
3. **Settings with a left sidebar.** Move the 11 sections from the top icon strip into a left list, put rarely used options on their own sub-pages instead of under Advanced, and make every setting a palette command.
4. **Fewer dialogs.** Rename tabs, threads, workspaces and groups in place instead of the 9 text-entry dialogs. Make closing a pane undoable (reopen with its programs running) instead of confirming first. Turn Diagnostics into a Settings page with Copy.
5. **Activity view.** A sidebar filter grouping tabs by needs you, working and done; a count badge on the taskbar icon; Mark as unread; Mute tab; notification and sound choices for each status.
6. **One-click agent setup.** "Teach agents to use Compi" under Settings → Agents, installing a skill and hooks for Claude Code, Codex, OpenCode, Pi and OMP. Add `compi wait` (exit code of a pane's command), `run --label` and an event stream.
7. **Back and forward** across panes, tabs and projects.
8. **Windows touches:** shells in the taskbar's right-click menu, shell icons in the new-tab menu, new windows offset from existing ones, a global quick-terminal hotkey.
9. **Smaller:** Copy debug info, a preview update channel, listening-port detection instead of reading `localhost:` from the screen, OSC 9/777 notifications.

Not taken: Lua config, Tailscale and phone apps, glass materials, cursor shaders.

## Release follow-through

- Not seen natively: the macOS app, the Agents card's **Installed …** line off Windows, providers, project dragging and sidebar dragging on macOS.
- Installed Windows 0.9.6: the healthy Background service case was checked; the stale-service Restart/Repair buttons still need a disposable installation with an older service. See [installed results](COMPLETED.md).
- 0.9.5, not seen yet: the `/login` and `/logout` provider lists in a live chat; the return arrow on Windows; returning from Changes and Browser picks (Files, Terminal and Monitor were checked through a hook on macOS).
- 0.9.6, not seen yet: a spinner during a live chat turn. Two agents at once in worktree threads, Remove worktree with the chat open and a WSL-only repository were checked live on the installed build.
- 0.9.7, not seen yet: pinning a running window; the provider list and sign-in card in narrow and wide panes. The `/mnt/c` worktree thread (git from WSL, branch renamed after the title, Remove deleting it), the pin after the update and Cua Driver while you type were checked live on the installed build.
- 0.9.8, not seen yet: **Import…** from the theme list's ⋯ menu end to end; **System** following a Windows light/dark switch while Compi runs; Interface size above 14 on the new Settings rows and previews; any of the Settings redesign on macOS.
- **0.9.9 notification sounds:** Windows dev showed both live in-app notifications after a restart with different sounds saved. Audible playback and system quiet-mode behavior still need checks. On the packaged macOS app, also exercise WAV/MP3 import, preview and removal. See [completed polish](COMPLETED.md#command-palette-keyboard-and-notification-polish-v099).
- **Palette:** Check Ctrl+Enter (Cmd+Enter) opens the highlighted editable shortcut, and Backspace from an empty family filter returns to the main list.

## 0.7.4: not seen yet

- Clicking a chat's notification to open it; the focused chat staying quiet (needs Compi active); typing in the composer clearing done.
- A chat's pane dot, floating title, sidebar and palette lines and hover card.
- Stopping a turn while sub-agents run on screen; OMP's blocking task path (`details.results[]`). Saved completions after a cancelled parent turn have a daemon regression check.
- Settings → Chat: another Approvals choice picked in Settings, Queue, Beside, the agents bar off.
- A Windows (`omp.exe`) chat's approval lookup and status.

## 0.8.0: checks left

- Added/removed markers in chat diffs; a finished sub-agent no longer looking busy.
- macOS browser views and icon rendering remain unchecked. Physical Ctrl/Cmd-click on a local link and the view-toggle chord while the web page has the keyboard also remain unobserved.

## Planned, later

- **Remote:** attach to another machine's sessions over Tailscale when wanted; no cloud component or phone app.
- **More Windows shells:** cmd. PowerShell tabs run PowerShell 7 when installed (0.9.7).

- **Updates that keep shells.** Release metadata qualifies only the release's own daemon (`qualified_daemons = [version]` in the smoke scripts), so every update restarts the daemon, even with the protocol unchanged. Qualify the previous daemon when protocol and workspace format did not change.
- **Updater upkeep.** A repair from Settings → Apps after Setup removed its run folder is untested. Root `Compi-Setup.exe` still changes only through Setup. Setup and the in-app updater keep two journals and two scheduled-task guards. The 0.1.x–0.3.0 migration paths and `INSTALLER_UPDATES_PLAN.md` (a 0.1.3-era plan) are out of date. macOS activation has never run natively.

## Open bugs

- Chat text overlap after resizing a window (reported 2026-11-09). One cause fixed for 0.7.3: tool rows whose title has line breaks drew over the rows below. Not confirmed to be the reported case; needs a screenshot or steps if it comes back.
- The Local vs worktree picker for a new thread is partly broken (reported in the vault backlog; no steps recorded yet).
- The Settings pane always opens in a split, and Settings is not listed in **Open here** in chat mode (reported in the vault backlog). On installed 0.9.9 (2026-12-07) a new thread's **Open here** lists Settings; opening it in place from a chat is still unchecked.
- A PowerShell tab in a `\\wsl.localhost` folder does not report it, so splits start in the last Windows folder.
- Chat tables wrap cell text mid-word ("Workspac / es", "Appearanc / e") even when the column has room for the whole word. Seen 2026-12-07 on installed 0.9.9 in an OpenCode answer's two-column table.
- `cargo dev` restart often said "did not exit after acknowledged shutdown" and kept the old daemon. The runner now ends its own daemon when that happens; why the daemon outlives its acknowledged shutdown is still unknown.
- Probe daemon launches from a supervised Compi shell inherit `COMPI_SUPERVISOR_PID` (`cargo dev` now drops it).

## CI and release

- **Windows portable smoke is flaky.** 0.7.1 and 0.7.3 both failed it on the first attempt and passed on a rerun; 0.7.3's failed job then hung for 25 minutes in "Remove imported publisher certificate" and kept no logs. Make the step keep its diagnostics and time out instead of hanging.
- **Installed in-app update check** timed out on "test GUI attached to the original running shell" in an earlier [dry run](https://github.com/cloudboy-jh/compi/actions/runs/42879581522), before any update. The 0.9.4 release's installed Setup migration and in-app update check passed. Investigate if the timeout recurs: collect `COMPI_PERF_LOG`, the client startup log and a screenshot; add a `workflow_dispatch` that reruns only `smoke-windows-installed-update.ps1`.
- **Daemon handle-count test** (`repeated_surface_cycles_release_daemon_process_handles`) fails on some Windows runs, about +15 handles each time (225→241). Find the leak before changing the limit.
- The protocol is still pinned by hand in five release scripts (listed in the [release flow](RELEASE-FLOW.md)); a missed bump previously cost 0.5.0 a rebuild.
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
