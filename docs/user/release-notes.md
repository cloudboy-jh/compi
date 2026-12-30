# 0.12.0

- See what the agent is doing, elapsed time and task progress on one line.
- Open the checklist with `Alt+P` without moving the conversation. Finished tasks hide after two minutes.
- Enlarge ASCII drawings, Mermaid diagrams and supported SVGs in chat.
- Quick Appearance is more compact, with a theme-colored Compi eye and cleaner controls.
- **Save your work before updating.** Restarting the local daemon ends its running shells and chats.

## Native chat

- Click the current activity to inspect a thought or running tool. Successful task updates appear in the checklist instead of repeating in the conversation. Find still searches the original calls. Failures, approvals, questions and running sub-agents stay visible.
- Click progress or press `Alt+P` (`Option+P` on macOS) to open the floating checklist. Press Escape or click outside to close it without stopping the agent. Narrow panes keep the progress count visible.
- If you're reading a completed checklist when its two minutes are up, it stays open until you close it. Use the same shortcut to bring it back.
- Progress, task completion and checklist transitions respect Smooth, Subtle and Off. Activity labels no longer overlap when updates arrive quickly.

## Drawings in replies

- Text drawings keep their fixed-width spacing and scroll sideways instead of wrapping.
- Enlarge diagrams, fit them to the pane, switch to source or copy it. Supported SVG drawings can appear as the reply streams. If a drawing can't be rendered, its source stays available.

## Appearance and workspace

- Change the theme, transparency, opacity and blur in a smaller Appearance panel, globally or for just this window.
- The titlebar eye glances once on hover and stays still while agents work. Theme previews and Settings → Updates use the same artwork.
- Clicking controls no longer leaves keyboard outlines behind. Tab navigation keeps its focus indicator.
- New Thread and New Terminal no longer overlap the project menu on hover. The chat actions menu opens below the header and stays accessible in narrow panes.
- Removing a worktree closes the correct chat view, pane or tab first, preserving neighboring panes and underlying shells. Removal stops if another thread is still open in that worktree.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.12.0 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.12.0/Compi-0.12.0-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
