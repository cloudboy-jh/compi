# 0.9.7

- Pi can be a chat agent, on Windows and in WSL
- PowerShell tabs run your own PowerShell 7 with your profile
- Agents in WSL can use Git in worktree threads, and worktree branches take their thread's name
- `compi chat` can send a message to an open thread or start one with a first message
- Updating restarts the local daemon and ends running shells and chats

## Pi

- Pick Pi in **Settings → General → Default agent**, with **New chat with Pi**, or with `compi chat --agent pi`. Its replies, reasoning, commands and edits show as other agents' do, with its models, thinking level, Stop, steering and **Resume…**.
- Pi never asks before it runs a tool, so its chats have no permissions control. A model or thinking level picked in a chat becomes Pi's default, as Pi's own `/model` does.
- Compi runs the Pi installed where the chat is. Sign in with `pi` and `/login` on that side first.

## Windows

- PowerShell tabs start your PowerShell 7 (`pwsh.exe`) when it is installed, with your own profile, modules and prompt; otherwise Windows PowerShell. Prompt settings edit that PowerShell's profile.
- A new tab in Home starts in your Windows user folder in either shell: WSL tabs open in `/mnt/c/Users/<you>` instead of your Linux home, unless a Starting folder is set.
- A taskbar pin of Compi now survives updates, and Compi's windows group with the pin and the Start menu entry. A pin made before this is fixed the first time 0.9.7 starts; you don't need to pin again.

## Worktrees

- Worktree threads of a Windows folder now work with Git from WSL, so agents running in WSL can commit and diff there.
- A worktree's folder is a short ID that never changes. Its branch starts as `compi/<id>` and takes its name from the thread's title, or its first message, such as `compi/fix-sidebar-crash`. Worktrees made by 0.9.6 keep their names.

## Chat

- `compi chat send ID TEXT` sends a message to an open thread or draft, and `compi chat --folder PATH --prompt TEXT` starts a thread there with that message. A draft set to **Worktree** creates its worktree on the first message, wherever it comes from.
- **Settings** is under a draft's **Open here** and opens over the chat; Back returns to the same chat with what you typed.
- Provider lists and sign-in cards show each provider's mark, with 21 more providers.
- Agents in WSL chats are told never to take over your mouse, keyboard or window focus, and to act in Windows apps only through [Cua Driver](https://cua.ai/docs/cua-driver)'s background tools when you have connected them.

## Updating

- **Save your work first.** The daemon protocol changes from 45 to 46, so the update restarts the local daemon after you consent, ending its running shells and chats. It does not restart remote daemons.
- **From 0.8.0 or 0.8.1 on Windows, use [Compi 0.9.7 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.9.7/Compi-0.9.7-Setup.exe).** Those versions' in-app updater can hang and roll back. From 0.3.0 or earlier, use Setup once to replace the old update helper.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
