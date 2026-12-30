# AGENTS.md

## Project notes vault

- Before working on Compi, read the `jacksmainvault/Compi` notes, on Windows and macOS alike. Start with `feat and bugs.md` (scope, order, open items) and `References/` (UI references, scope rules). Then read `docs/dev/NEXT_STEPS.md` here.
- Windows: `C:\Users\johns\OneDrive\Documents\jacksmainvault\Compi`. macOS: the same `Documents/jacksmainvault/Compi` folder inside the synced OneDrive directory.
- The vault sets product scope and order; this repo's `docs/dev` holds the implementation detail. References: Tern, Rex, T3 Code. Borrowing T3 Code's look as well as its behaviour is allowed (decided 2026-12-09): type, sizes, density, spacing, surfaces and motion. Tern and Rex: behaviour only.

## README scope

- Keep `README.md` an evergreen introduction: what Compi is, how people and agents use it, a compact example, installation, and links to deeper documentation.
- Never add release or feature bloat: no version-by-version highlights, changelog entries, shipped-feature announcements, roadmaps, exhaustive feature lists, command tables, or implementation/qualification history. Shipping a feature does not require adding a README section or bullet.
- Put release details and version-specific upgrade warnings in `docs/user/release-notes.md`, installation detail in `docs/user/INSTALLATION.md`, and command syntax and behavior in `docs/user/USAGE.md`. Link instead of duplicating them.
- Keep necessary platform requirements and signing warnings beside downloads. Describe capabilities only when they help explain the core workflow; consolidate existing copy rather than appending to it.

## One dev instance per checkout

- Preview source changes only with `cargo dev`. Each checkout and worktree has its own instance, `compi-dev-<id>`, named in `target/compi-dev/instance`; it lives in `target/compi-dev`. Reach it with `compi --instance "$(cat target/compi-dev/instance)"`.
- Do not start other previews: no `compi --instance <name>` from `target/`, no `--target-dir` previews, and no portable copies.
- `cargo dev` and `cargo dev --stop` stop any Compi daemon or preview running from this checkout's target directory, and end an earlier `cargo dev` runner of the same checkout. Their shells end. Other checkouts, the installed Compi and anything outside `target/` are never touched.
- Some qualification steps need another instance, for example the release and installer runs in `docs/dev/testcmds.md`. Stop that instance before you finish: `cargo run -p compi-client --example compi-probe -- --instance <name> shutdown`.
- Never stop the default instance or the installed Compi daemon.
- Leaving this checkout's dev daemon running is fine. It is the one allowed instance.

## Keeping `target/` disk usage down

- Parallel worktrees can accumulate hundreds of GB of duplicated Cargo builds (`target/debug` PDBs on Windows are especially large).
- Use `sccache` (`rustc-wrapper = "sccache"` in `~/.cargo/config.toml`, capped via `SCCACHE_CACHE_SIZE="20G"`) so worktrees share compiled dependency artifacts without colliding on a global `CARGO_TARGET_DIR` (keep per-checkout `target/compi-dev` isolated for `cargo dev`).
- Set `CARGO_PROFILE_DEV_DEBUG=0` for ordinary local checks/tests when not attaching a native debugger to avoid giant Windows `.pdb` files.
- Clean up stale build artifacts and merged worktree `target/` folders regularly (e.g. `cargo sweep --time 7 --recursive` on main checkouts and `--time 3` on `~/.compi/worktrees`, stopping any `cargo dev` runner in a worktree first).
