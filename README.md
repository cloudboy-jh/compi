![Compi](assets/compi-readme.png)

# Compi

**A workspace for you and your agents.**

Compi is a native terminal workspace for Windows and macOS. Run an agent in chat or a terminal, review its diff and try the running app in a browser pane. Close the window and your shells and chats keep running. Reopen it to pick up where you left off.

[Download Compi](#install) · [See the workspace](https://compi.dev/) · [Work with agents](docs/user/AGENT_WORKFLOW.md)

[![Core CI](https://github.com/cloudboy-jh/compi/actions/workflows/core-ci.yml/badge.svg?branch=main)](https://github.com/cloudboy-jh/compi/actions/workflows/core-ci.yml)

![Building compi.dev in Compi: OMP chat on the left, the local site preview above the index.html diff on the right](assets/compi-workspace.png)

## Work on the same project in parallel

Start a native chat with an installed copy of OMP, Claude Code, Codex, OpenCode or Pi. Other agents run in a terminal. Choose **Local** to work in your current checkout or **Worktree** to give a thread its own branch and files. Two agents can change the same repository without writing over each other’s edits.

Keep a test run beside the chat. [Notifications](docs/user/USAGE.md#program-status) can bring you back when a supporting program needs input. Open **Changes** to inspect and stage individual hunks, or **Review** to catch up on commits since your last review.

## Use the workspace from the CLI

You and any agent that can run shell commands can use `compi` to read terminal output, arrange panes and open results for review. For example, from a Compi shell in a Git project with a chat agent installed, ask for a second opinion and inspect the same commit yourself:

```sh
compi chat --folder . --prompt "Review the last commit for missing tests."
compi diff HEAD
```

The first command opens a thread and returns its ID without waiting for the reply. The second opens the commit’s read-only diff in the original pane. Use `compi --json help` to discover commands and [the CLI reference](docs/user/USAGE.md#command-line-workspace-control) for targeting specific panes and threads.

## Install

- **Windows x64:** [Download Setup](https://github.com/cloudboy-jh/compi/releases/latest/download/Compi-Setup.exe) or get the [portable ZIP](https://github.com/cloudboy-jh/compi/releases/latest). Compi uses PowerShell 7 if installed, otherwise Windows PowerShell. WSL2 is optional for Linux shells.
- **macOS 14+ on Apple Silicon:** [Download the DMG](https://github.com/cloudboy-jh/compi/releases/latest) and drag Compi into Applications.

Windows builds are unsigned and macOS builds are ad-hoc signed, so your OS may warn on first launch. Linux runs the headless server; its window is not yet supported.

Restarting Compi’s background server ends running shells and chats. See [installation](docs/user/INSTALLATION.md) for setup and the [latest release notes](https://github.com/cloudboy-jh/compi/releases/latest) before updating.

## Development

Requires Rust and platform build tools. Windows also needs WSL2 and PowerShell 7; macOS needs Xcode with the Metal compiler.

```bash
pwsh -File tools/prepare-conpty.ps1   # Windows only, once
cargo dev                             # isolated preview that rebuilds on save
cargo test --locked -p compi-protocol -p compi-daemon -p compi-client -p compi-dev
```

Shells in the preview survive client rebuilds. See the [development guide](docs/dev/DEVELOPMENT.md).

## Documentation

- [Work with agents](docs/user/AGENT_WORKFLOW.md)
- [Usage and CLI reference](docs/user/USAGE.md)
- [Configuration](docs/user/CONFIGURATION.md)
- [Development](docs/dev/DEVELOPMENT.md) and [architecture](docs/dev/Spec.md)

## License

[MIT](LICENSE). Copyright (c) 2026 Jack Horton.
