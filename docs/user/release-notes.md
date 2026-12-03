# 0.9.8

- New Review view: each project's commits since you last looked, and which agent made each
- Settings redesigned, with Light, Dark and System modes and 17 more themes
- Pick several tabs at once, group projects in the sidebar, and arrange panes from the palette
- Choose OMP providers inside a chat, and separate sounds for "needs you" and "finished"
- Updating restarts the local daemon and ends running shells and chats

## Review

- **Review** lists a project's commits since you last clicked **Mark reviewed** (the last 7 days the first time), with uncommitted work at the top, a language icon and +/− for each commit, and a line showing what is already pushed.
- A commit made by an agent in a Compi chat shows that agent's mark; otherwise a `Co-authored-by` line naming one agent does.
- Open it from the palette, `Ctrl+Shift+Alt+R` (`Cmd+Alt+R` on macOS), a project's menu, a new thread's **Open here**, or `compi review`. `compi review list` prints it for scripts.

## Settings and themes

- Every Settings page has the same layout: one column of rows with their controls on the right, previews for General, Chat and Notifications, and rarely used rows under **Advanced**. Fonts and text sizes are together under Appearance.
- Choose **System**, **Light** or **Dark** in Settings, Quick Appearance or the palette; `Ctrl+Alt+T` (`Cmd+Alt+T` on macOS) flips between them. Themes with both sides remember the variant you picked for each.
- 17 new themes (58 in all), including Compi Neutral Light, Rosé Pine, Night Owl, One Dark Pro, Monokai and Modus.
- **Sidebar size** and **Interface size** under Appearance scale the sidebar, Settings, menus, dialogs, the palette and cards. Settings fits narrow panes, and you can drag the Files tree's edge to resize it.
- **Restart Compi**, in the palette and **Settings → Advanced**, reopens the app without ending your terminals. **Settings → Monitor** opens the Monitor pane.

## Tabs and projects

- Shift-click or Ctrl-click (`Cmd` on macOS) tabs or sidebar cards to pick several, then right-click to combine them into one tab, add them to a tab group, or move them to a workspace or new window.
- Projects can share a group in the sidebar, shown as a heading you can fold. Drag a heading onto another, or use the project menu's **Group**. Turn groups off under **Settings → Appearance → Project groups**.
- The Arrange dialog is gone: the palette applies Columns, Rows, Grid, Main + stack and Equalize to the current tab in one step.

## Chat and notifications

- In an OMP chat, the model picker lists **Providers**: pick one to browse its models or sign in, without leaving the conversation. The composer shows the provider and model OMP confirmed.
- Provider accounts without usage reports, such as an OpenRouter API key, now show as signed in.
- Windows-folder chats that run OMP in WSL find their sessions again, so **Resume…** shows each session's first message.
- Fixed "The chat's worktree has changed" after a worktree thread's branch took its title.
- Choose **Compi** under **Settings → Notifications → Notification sound** for two rising notes when a program needs you and a lower tone when it finishes. Sound is still off by default.

## Browser

- Type or paste a file path into the address bar, including drive, network and WSL paths, to open the file. The home page has **Open a file…**.

## Updating

- **Save your work first.** The daemon protocol changes from 46 to 47, so the update restarts the local daemon after you consent, ending its running shells and chats. It does not restart remote daemons.
- **From 0.8.0 or 0.8.1 on Windows, use [Compi 0.9.8 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.9.8/Compi-0.9.8-Setup.exe).** Those versions' in-app updater can hang and roll back. From 0.3.0 or earlier, use Setup once to replace the old update helper.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
