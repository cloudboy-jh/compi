# Development

Requires Rust and the platform build tools. On Windows, the WSL integration and prompt tests also need WSL2; building and running Compi do not. macOS requires Xcode with the Metal compiler available through `xcrun`. Newer Xcode versions ship the Metal toolchain as a separate download: if the build reports `missing Metal Toolchain`, run `xcodebuild -downloadComponent MetalToolchain` once.

On Windows, prepare the pinned Microsoft runtime **before building or testing** (requires PowerShell 7 and HTTPS access to NuGet for the first download):

```powershell
pwsh -File tools/prepare-conpty.ps1
```

Preparation checks the pinned archive SHA256 and Microsoft Authenticode signatures, reuses only verified cached content, and stages `conpty.dll`, `OpenConsole.exe`, and `ConPTY-LICENSE.txt` in `target/conpty-runtime/x64`. The archive cache is `target/conpty-runtime/cache/`; the version, digest, package-signature provenance, and upstream license notice are recorded in `tools/prepare-conpty.ps1`. `-Architecture arm64` prepares the upstream ARM64 pair for a native ARM64 build; distributed Windows artifacts remain x64. Cargo copies the staged files beside the daemon and test executables, including custom target directories/profiles and explicit target triples. Compilation without preparation is allowed, but Windows terminal startup fails clearly if the bundled runtime is absent. The Windows installer build and both Windows CI workflows run preparation automatically.

### Develop the native client

```sh
cargo dev
```

`cargo dev` builds the client and daemon, opens an isolated preview window, and keeps watching. Save a file and the result appears in the preview:

- **Client** (`crates/compi-client`, `crates/compi-update`, bundled themes and fonts, `assets/sounds`): incremental build of `compi`. If it compiles, the preview is closed and the new build opens against the same daemon, so shells, tabs, and the selected tab and pane survive; only the primary window reopens. If it fails, Cargo's diagnostics are printed and the running preview is left alone. If the new build compiles but exits before its window opens, the previous build is reopened and the broken one is not retried until you save again.
- **Appearance**: edit the dev `config.toml` (below) or use Settings in the preview. Theme, terminal theme, opacity, background effect, UI font, and terminal font family repaint within about half a second without a rebuild; user theme files are picked up within a few seconds. Bundled themes and fonts are compiled in and count as client changes.
- **Daemon** (`crates/compi-daemon`, and `assets/compi-shell.sh`, `compi-shell.ps1`, `compi-other-shell.ps1` and `compi-monitor.sh`, which it embeds): the daemon is rebuilt and staged; the running dev daemon and its shells are kept. Press `r` Enter to restart it with the new build, which ends the dev shells.
- **Protocol** (`crates/compi-protocol`): both binaries are rebuilt, but the new client is held back because it may not understand the running daemon. Press `r` Enter to restart the dev daemon and open the new client.
- `Cargo.toml` and `Cargo.lock` rebuild both binaries. Changes to the runner itself (`tools/compi-dev`) need a `cargo dev` restart. `target/`, Markdown, editor swap files, and integration tests/examples are ignored. Bursts of writes are coalesced into one build.

Enter reopens a closed preview, `r` Enter restarts the dev daemon, and `q` Enter or Ctrl+C closes the preview and exits. The dev daemon and its shells keep running; the next `cargo dev` reattaches to them. `cargo dev --stop` closes the preview and stops the dev daemon, ending dev shells. If the dev daemon agrees to stop but has not exited after 15 seconds, the runner ends it. A `cargo dev` or `cargo dev --stop` started while another `cargo dev` runs for the same checkout (in another terminal, or left behind by a closed one) ends that runner first and takes over its preview and daemon.

In WSL, `cargo dev` (and `--stop`) runs Windows' `cargo.exe dev` on the same checkout, since the preview is the Windows client; the checkout must be on a Windows drive (`/mnt/c/…`) and Rust installed on Windows.

Everything runs as this checkout's own instance, `compi-dev-<id>` (six hex digits from the checkout's folder, printed in the header and written to `target/compi-dev/instance`), from `target/compi-dev/`: runnable copies of the binaries in `bin/` (macOS: `Compi Dev.app`), state in `data/` (passed as `COMPI_DATA_DIR`), and a separate `config.toml` with update checks off. It never uses the installed Compi, its daemon, its configuration, or its state directory. Cargo builds the workspace's `preview` profile (dev, with dependencies optimized so the preview draws at the display's rate) into `target/preview`; because nothing runs from there, a running preview or dev daemon never blocks a build. `cargo clean` resets the dev environment. Every checkout and worktree runs its own `cargo dev` side by side. To drive the preview from a shell: `compi --instance "$(cat target/compi-dev/instance)" …`.

On Windows, prepare ConPTY first (above). The dev daemon is started outside Cargo's process job, so closing the terminal ends the preview but not the dev shells. On macOS the preview runs from a minimal `Compi Dev.app` bundle, because the client's launch guard expects an app bundle; if the runner is killed, the preview stays open with the dev shells until the next `cargo dev` closes it.

The project allows one dev instance per checkout (see `AGENTS.md`). On start and on `--stop`, `cargo dev` stops every other Compi daemon or preview running from this checkout's target directory, such as hand-launched `--instance` previews, and prints what it stopped. Their shells end. The installed Compi and anything outside the target directory are never touched.

[Back to README](../../README.md)
