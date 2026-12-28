# 0.10.5

- Launch agent threads from the CLI with a name, model, thinking level and optional Git worktree
- Track progress and context usage, rename threads and stop running turns from the CLI
- See Mermaid diagrams, Swift file icons and more language icons in native chat
- Open file links in the thread’s own checkout, including worktrees and WSL
- **Save your work before updating.** The local daemon must restart, ending running shells and chats

## Coordinating agents

- Use `compi chat --folder PATH --prompt TEXT` with `--title`, `--model`, `--thinking`, `--worktree`, `--background` or `--parent`. Compi checks explicit model and thinking choices before it sends the first prompt. If the agent cannot confirm them, the prompt stays unsent.
- Add `--json` to get the thread ID, active settings and worktree path. Use `compi threads status ID` for progress and the agent’s reported context usage, `compi threads rename ID TITLE` to change the name, or `compi threads stop ID` to interrupt a turn.

## Native chat

- A completed Mermaid code block renders offline. Copy keeps the diagram source. Swift, Xcode and more file types have matching light and dark icons.
- Click a file link to open it beside the chat, or Ctrl-click on Windows or Cmd-click on Mac to open a local file in its default app.
- If the agent hasn’t named a thread, Compi suggests a short name locally. Double-click the sidebar title to keep a name of your own.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.10.5 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.10.5/Compi-0.10.5-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
