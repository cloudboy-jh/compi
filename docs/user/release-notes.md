# 0.10.3

- New chats respect the project’s Local or Worktree setting and the choice you make for a single draft
- PowerShell splits keep their WSL folder, and chat tables keep words together when they fit
- Retrying a message keeps its images, and the first message goes straight to the agent instead of waiting in the queue
- **Save your work before updating.** The local daemon must restart, ending running shells and chats

## Workspace

- Once you confirm a close, the closing panes no longer receive keystrokes or pastes.
- Scrolling recovers after a dropped frame. Inactive windows do less background Git work.
- Compi can open another window while an update downloads or old update files are being cleaned up.

## Chat and shutdown

- On shutdown, Compi saves pending thread changes and stops the OpenCode servers it started on Unix.
- When the upload store needs space, Compi removes the oldest uploaded images first. Keep the originals if you might need them again.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.10.3 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.10.3/Compi-0.10.3-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
