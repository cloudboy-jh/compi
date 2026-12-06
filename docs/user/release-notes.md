# 0.9.9

- The command palette opens on commands, and 50 shortcuts can be edited in Settings
- Pick separate notification sounds, preview them, or import your own WAV and MP3 clips
- Find and reopen chat sessions across a project's main checkout and worktrees
- Reliability and security fixes for terminals, workspace saves, and agent chats
- Updating restarts the local daemon and ends running shells and chats

## Palette and shortcuts

- The palette remembers five recent commands across restarts and groups commands by family. Files, Projects and Threads still have their own pickers.
- Search **Settings → Keyboard** by command name or current key and edit any of the 50 listed shortcuts. Use **Change shortcut** in the palette to jump to a listed command's binding. Existing custom bindings still work.

## Notification sounds

- Pick and preview sounds independently for **Needs attention** and **Finished** under **Settings → Notifications**. Your previous sound carries over to both.
- Choose from four bundled cues or import a local WAV or MP3 up to five seconds long. Removing an imported clip leaves the original file alone and turns off only the alerts that used it.

## Chats and reliability

- The session picker shows chats for the same agent and environment across the project's checkouts, labels their branches, and opens the selected chat in its own worktree.
- Claude Code resume restores conversation history. OMP keeps multiple permission and question requests separate. OpenCode recovers status and pending requests after a dropped connection.
- Drafts keep their approval choice when switching agents. Saving from the close prompt catches edits made during the save, and failed workspace saves retry rather than leaving the workspace read-only.
- The daemon recovers from temporary connection errors instead of ending running shells. Idle windows use fewer background resources, and stale window records no longer accumulate and block updates.

## Updating

- **Save your work first.** The daemon protocol is unchanged, but this release does not qualify the previous daemon. Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- **From 0.8.0 or 0.8.1 on Windows, use [Compi 0.9.9 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.9.9/Compi-0.9.9-Setup.exe).** Those versions' in-app updater can hang and roll back. From 0.3.0 or earlier, use Setup once to replace the old update helper.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
