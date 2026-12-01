# 0.9.6

- A new thread can run in its own Git worktree, so two agents can edit one repository at once
- Worktree threads show their branch in the sidebar and the chat header
- Spinners turn again, and Settings → Appearance offers four styles
- Updating restarts the local daemon and ends running shells and chats

## Worktrees

- A new thread in a Git repository shows **Local · Worktree** under its message box. **Worktree** creates a linked worktree in `~/.compi/worktrees/<repository>/<name>` on a new `compi/<name>` branch when you send the first message; **from …** picks the branch it starts from.
- The thread stays under its project in the sidebar, with its branch on the card and in the chat's header. Files, Changes, splits and terminals opened from it work in the worktree, so its edits, diffs and commits stay apart from the main checkout and from other threads.
- **New thread in this worktree** (the card's menu or the chat's ⋯ menu) starts another thread in the same worktree.
- **Remove worktree…** removes the folder, its branch and the thread. If the worktree has uncommitted changes, or the branch has commits no other branch holds, Compi asks first. Deleting the thread from the palette does the same. Closing the tab keeps the worktree.
- **Settings → Chat → New threads in Git repos** sets the default, Local or Worktree; **Settings → Projects** can set it per project. Local is the default.

## Spinners

- Working spinners in chats, tool calls and busy buttons visibly turn again.
- **Settings → Appearance → Spinner**: **Spokes** (the default), **Arc**, **Grid** or **Braille**.

## Updating

- **Save your work first.** The daemon protocol changes from 44 to 45, so the update restarts the local daemon after you consent, ending its running shells and chats. It does not restart remote daemons.
- **From 0.8.0 or 0.8.1 on Windows, use [Compi 0.9.6 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.9.6/Compi-0.9.6-Setup.exe).** Those versions' in-app updater can hang and roll back. From 0.3.0 or earlier, use Setup once to replace the old update helper.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
