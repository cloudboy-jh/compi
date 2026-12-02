const USAGE: &str = "\
Usage: cargo dev [--stop]

Builds the Compi client on every saved change and swaps it into a preview window
attached to this checkout's isolated dev daemon (instance `compi-dev-<id>`, named in
the header and in target/compi-dev/instance). Shells survive client swaps. Each
checkout and worktree has its own; a newer `cargo dev` for the same checkout ends
the one already running.

  --stop    Close the preview and stop the dev daemon (ends dev shells)

While running: ⏎ reopens a closed preview, r⏎ restarts the dev daemon with the
current sources (ends dev shells), q⏎ or Ctrl+C quits and leaves the daemon running.";

fn main() {
    #[cfg(windows)]
    free_build_output();
    #[cfg(windows)]
    if let Some(path) = compi_protocol::wsl::launch_path() {
        // Bootstrap runs before the dev runner starts its watcher or workers.
        unsafe { std::env::set_var("PATH", path) };
    }
    let mut options = compi_dev::Options { stop: false };
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--stop" => options.stop = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("unknown argument {other:?}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if let Err(error) = compi_dev::run(options) {
        eprintln!("cargo dev: {error}");
        std::process::exit(1);
    }
}

/// Windows will not let Cargo replace a running executable, so a runner left running
/// (another terminal, or one a closed terminal orphaned) made the next `cargo dev` fail
/// to build the runner before it could take over. Run from a renamed file instead, and
/// put an identical copy back for Cargo, which it may replace at will.
#[cfg(windows)]
fn free_build_output() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let (Some(directory), Some(stem)) = (exe.parent(), exe.file_stem()) else {
        return;
    };
    let prefix = format!("{}-running-", stem.to_string_lossy());
    // Earlier runners' files; one still running refuses removal and is kept.
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let running = directory.join(format!("{prefix}{}.exe", std::process::id()));
    if std::fs::rename(&exe, &running).is_ok() && std::fs::copy(&running, &exe).is_err() {
        // Cargo then relinks the runner next time; say why it is missing.
        eprintln!("cargo dev: could not restore {}", exe.display());
    }
}
