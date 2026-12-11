# 0.10.2

- Every split and layout change now glides into place, including chat splits, opening panels beside a pane, zoom, arrangements and CLI splits
- Opening, closing and reordering tabs animate smoothly in the tab strip, sidebar and Files pane
- Toggling or resetting the sidebar slides it smoothly alongside the panes without a frame-1 jump
- Remaining overlays, composer cards and expandable disclosures (chat rows, file tree, Changes, diffs, Review, Monitor) fade in smoothly
- Updating restarts the local daemon and ends running shells and chats

## Motion

- **Splits and layouts:** splitting a chat, opening Files, Changes, Diff, Browser, Settings, Monitor or Review beside a pane, moving a view to its own pane, applying arrangements or merges, zooming/unzooming a pane, keyboard split resizes, and splits made from the CLI or another window now glide into place. Terminals still resize once when the motion ends.
- **Tabs:** newly opened tabs fade in as they widen while the selection highlight slides at full width; reordering tabs slides chips and the highlight from their previous positions; sidebar tab cards expand on open and collapse on close; newly opened file tabs in a Files pane widen and fade in.
- **Sidebar:** opening, closing or resetting the sidebar's width slides it smoothly alongside the panes instead of mounting in one frame.
- **Chat, panels and disclosures:** the chat session picker, `/` and `@` completion list, composer footer cards, queued messages and draft-discarded notice fade/slide in; expanding chat tool/thought/turn/run/sub-agent rows, Files folder sidebar and tree folders, Changes folds, diff hunks, Review projects, Monitor app groups, What's New details, the theme Apply bar, update button, browser loading bar and error banner now fade in while collapsing stays instant.
- All transitions follow **Settings → Appearance → Motion** (`Smooth`, `Subtle`, `Off`) and the system's reduce-motion setting.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.10.2 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.10.2/Compi-0.10.2-Setup.exe) once.
- Checked on Windows; macOS was not checked on a Mac for this release.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
