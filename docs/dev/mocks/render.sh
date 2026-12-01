#!/usr/bin/env bash
# Renders pr-view.html to docs/dev/pr-view-mock-{dispatch,running}.png at 2x with Chrome.
# Runs from WSL (Windows Chrome) or macOS. Usage: docs/dev/mocks/render.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$(dirname "$here")"

if command -v wslpath >/dev/null; then
  chrome="/mnt/c/Program Files/Google/Chrome/Application/chrome.exe"
  win() { wslpath -w "$1"; }
  profile="$(win "$(mktemp -d -p /mnt/c/Users/"$(cmd.exe /c 'echo %USERNAME%' 2>/dev/null | tr -d '\r')"/AppData/Local/Temp)")"
else
  chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
  win() { printf '%s' "$1"; }
  profile="$(mktemp -d)"
fi

page="file:///$(win "$here/pr-view.html" | tr '\\' '/')"
run() { "$chrome" --headless=new --disable-gpu --hide-scrollbars --user-data-dir="$profile" "$@" 2>/dev/null; }

for state in dispatch running; do
  height="$(run --dump-dom "$page#$state" | sed -n 's/.*data-h="\([0-9]*\)".*/\1/p' | head -1)"
  run --force-device-scale-factor=2 --default-background-color=00000000 \
    --window-size="1100,$height" --screenshot="$(win "$out/pr-view-mock-$state.png")" "$page#$state"
  echo "pr-view-mock-$state.png 1100x$height @2x"
done
