# 0.10.1

- Smooth motion throughout: scrolling glides, menus, panels and panes fade and slide, and hover highlights fade
- Steer Claude Code and Codex while they work, and see when queued messages will send
- A lighter look: Inter by default, larger text, roomier sidebar cards and live window resizing on Windows
- Export any chat as Markdown
- In-app updates no longer stop at "Daemon-owned work changed since review"
- Updating restarts the local daemon and ends running shells and chats

## Motion

- A mouse wheel notch glides the chat, sidebar, Settings and terminal scrollback over about 200 ms instead of jumping, and **Latest** glides back to the newest message. Trackpads scroll as before. Programs that take the wheel themselves (mouse mode, full-screen apps) get it as before.
- Replies stream in as they arrive, fade in, and the conversation glides along with them; reading further up stays put. A sent message shows at once and glides into view; if the agent can't take it, it returns to the message box with the error.
- Menus, popovers, the model pickers, dialogs and the palette fade in and out. Tooltips fade in, and moving along a row of buttons shows the next one at once. Notifications slide in from the right and fade out.
- Splitting, closing and detaching panes and showing or hiding the sidebar glide panes into place. The selected tab's highlight slides between tabs, new tabs widen in and closed ones collapse, and sidebar projects and groups fold open and shut.
- Rows, cards, tabs and buttons fade their hover and press highlights, switches slide, and Settings sections cross-fade.
- **Settings → Appearance → Motion** chooses Smooth (the default), Subtle (shorter) or Off. Off, or the system's reduce-motion setting, keeps everything instant.

## Chats

- A message sent while Claude Code or Codex works steers the running turn, as it already did for OMP and Pi, and shows in the conversation once the agent takes it.
- Queued messages say when they go ("Queued · sends when Codex finishes"). After **Stop** or a failed turn, the queue shows **Queue paused** with **Send now** and **Clear**.
- One status line above the message box says what the chat is doing, with one timer and the count of running sub-agents, which click open. It keeps its place, so the conversation no longer jumps when a turn starts or ends.
- **Export as Markdown** in the chat's ⋯ menu, **Export thread as Markdown** in the palette, **Export** in the session picker, or `compi threads export ID` saves the conversation to your Downloads folder.
- A new thread's **Open here** list keeps Terminal, Files, Changes, Review and Browser; Monitor and Settings moved to the ⋯ beside its heading.

## Look and speed

- The interface uses Inter by default, one size larger. Sizes you saved stay as they are, and **Settings → Appearance → Interface font → System default** brings back Segoe UI.
- Sidebar cards give the title its own line with the model, branch and time under it, a new window's sidebar starts wider, and Comfy panes sit on the canvas without an outline.
- On Windows, dragging a window edge redraws the window at every size instead of freezing until you let go.
- Terminal output and streaming chats no longer redraw the sidebar, the tab strip or other chats.
- One Esc closes the command palette and other pickers. Closing a pane hands the keyboard to the pane taking its place.

## Updating

- **Save your work first.** The daemon protocol changed, so updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- **From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.10.1 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.10.1/Compi-0.10.1-Setup.exe) once.** Those versions compared the daemon's connections before and after pausing their own windows, which fails when the check takes over a second. From 0.10.1 on, in-app updates don't have this problem.
- From 0.8.0 or 0.8.1, use Setup too: those versions' in-app updater can hang and roll back. From 0.3.0 or earlier, use Setup once to replace the old update helper.
- The motion and new look were built and checked on Windows; macOS was not checked on a Mac for this release.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
