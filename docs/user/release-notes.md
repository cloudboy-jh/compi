# 0.10.4

- **Resume** shows OMP conversations that were missing from the list
- On Mac, dictation apps can insert text at the caret or replace a selection in a chat draft
- On Mac, dragging a tab or group label moves it instead of the whole window
- **Save your work before updating.** The local daemon must restart, ending running shells and chats

## OMP conversations

- Open **Resume** or type `/resume` in an OMP chat in the same folder. You can search and preview the recovered conversations without importing them.

## Mac

- Place the caret in the message box or select text, then use your dictation shortcut. The result stays in the draft for you to review and send.
- To move the window, drag an empty part of the title bar.

## Updating

- **Save your work first.** Updating restarts the local daemon after you consent, ending its shells and chats. Remote daemons are not restarted.
- From 0.9.9 or earlier on Windows, if Settings → Updates stops at "Daemon-owned work changed since review", run [Compi 0.10.4 Setup](https://github.com/cloudboy-jh/compi/releases/download/v0.10.4/Compi-0.10.4-Setup.exe) once.
- Windows packages are not publisher-signed. The macOS app may be ad-hoc signed and not notarized. Signed update metadata does not replace operating-system publisher signing.
