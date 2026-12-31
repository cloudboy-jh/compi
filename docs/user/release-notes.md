# 0.12.1

- Find sessions across projects, branches and worktrees with `/sessions` and `/resume`.
- Export a conversation as Markdown without reopening it, even after removing its worktree.
- See what each sub-agent is doing and answer questions without losing your draft.
- Windows dictation tools can read the chat composer's caret and selection.
- **Save your work before updating.** Restarting the local daemon ends its running shells and chats.

## Sessions and worktrees

- `/sessions` shows the newest conversations first. `/resume` puts the current project first without hiding other projects.
- Filter by project, branch, checkout, agent, environment or activity. Remove a filter to widen the search.
- Sessions reopen in their original folder. Removing a worktree keeps the saved thread. If the folder is missing, you can still export the transcript, but you must restore the folder to resume.
- **Export** saves a Markdown file in Downloads. If Compi has no saved copy, it reads the agent's transcript directly. If that transcript is unavailable, the picker tells you why.

## Chat and controls

- Open the sub-agent count to see names, action icons, short activity descriptions and elapsed time.
- Task progress sits on the right. Question forms share the composer's space, and you can switch back to your draft without discarding your answers.
- Buttons, switches and selected options are easier to distinguish in chat, settings and pickers.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.12.1 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.12.1/Compi-0.12.1-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
