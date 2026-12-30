# 0.11.0

- Draggable 7-tier Brain thinking slider, composer-anchored model picker, and synced effort rings
- Live Thinking Rail, docked Plan Strip (`Alt+P`), and color-coded context ring in native chat
- Message hover Copy/Edit, work-run `+N −M` diff summaries with review modal, `Ctrl+F` chat find, and `Ctrl+R` prompt recall
- Deeper surface contrast, icon-aligned hover cards and menus, and living sidebar status indicators
- **Save your work before updating.** The local daemon must restart, ending running shells and chats

## Native chat

- Drag, click, scroll, or use `←`/`→` on the Thinking slider inside the composer-anchored model picker to dial effort from `Off` to `Max` without closing the picker. Both the composer and picker rings match each tier’s theme-adaptive color and glow.
- Thinking streams as collapsible steps along a live Thinking Rail with chained sibling durations and hover Copy. Hover user messages to Copy or Edit back into the composer, and hover assistant replies to Copy or view turn duration.
- Folded work runs show `+N −M` change pills that preview touched files on hover and open a multi-file diff modal on click.
- Press `Alt+P` to toggle the docked Plan Strip above the composer, `Ctrl+F` (`Cmd+F` on Mac) to search the conversation and auto-open matching folded rows, or `Ctrl+R` to fuzzy-search prior prompts. Scrolled-up chats show a live `"N new"` jump pill.

## Workspace & terminals

- Deeper surface depth ladder between the canvas, panes, and cards, with wider island gutters, refined tabs, and a compact What’s new footer pill.
- Hover cards for sidebar items, tabs, and chrome buttons display aligned icons and live status pills clear of edges. Project headers reveal hover quick-actions (`+ Thread`, `>_ Terminal`), and menus are tighter with icons throughout.
- Sidebar status indicators use a mini spinner for running threads, a pulsing ring for threads waiting on you, and soft halos for completed or failed turns, with live activity details on hover.
- On Windows, ConPTY preserves full 24-bit ANSI colors for PowerShell prompts such as Oh My Posh. Monitor percentage calculations guard against zero totals.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.11.0 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.11.0/Compi-0.11.0-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
