//! The daemon renders a saved thread or agent transcript as Markdown without a new
//! turn. Compi saves it in the Downloads folder under the conversation's title
//! and date, never over another file, then says where in the window's corner.
use super::*;
use compi_protocol::chat::{SessionExportSource, ThreadExport};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The most characters of a title a file name keeps.
const NAME_CHARS: usize = 80;

/// The user's Downloads folder: the one Windows knows (it can be moved), else
/// `~/Downloads`.
fn downloads_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(folder) =
        crate::taskbar::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads)
    {
        return Some(folder);
    }
    std::env::home_dir().map(|home| home.join("Downloads"))
}

/// The file name, without `.md`, for a thread titled `title` last changed on `date`:
/// the title without the characters file names can't hold, cut short.
fn file_stem(title: Option<&str>, date: &str) -> String {
    let cleaned: String = title
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut name: String = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(NAME_CHARS)
        .collect();
    // Windows drops a name's trailing dots and spaces.
    name.truncate(name.trim_end_matches(['.', ' ']).len());
    if name.is_empty() {
        name.push_str("Compi thread");
    }
    format!("{name} {date}")
}

/// Saves `export` in `folder` as a new file, numbered when its name is taken.
fn save(folder: &Path, export: &ThreadExport) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let time = crate::monitor::format_local_time(export.updated_ms / 1000);
    let stem = file_stem(export.title.as_deref(), time.get(..10).unwrap_or(&time));
    let mut number = 1;
    loop {
        let name = match number {
            1 => format!("{stem}.md"),
            number => format!("{stem} ({number}).md"),
        };
        let path = folder.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(export.markdown.as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    }
}

pub(super) enum Source {
    Thread(String),
    Agent {
        chat: String,
        session: SessionExportSource,
    },
}

impl CompiApp {
    /// Exports thread `chat` as Markdown into the Downloads folder; the window's corner
    /// says where, or the window why not.
    pub(in crate::gui::workspace) fn export_thread(&mut self, chat: &str, cx: &mut Context<Self>) {
        self.save_export(Source::Thread(chat.to_owned()), None, cx);
    }

    pub(super) fn save_export(
        &mut self,
        source: Source,
        picker: Option<(String, gpui::EntityId)>,
        cx: &mut Context<Self>,
    ) {
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move {
                    let mut client = target.connect().map_err(|error| error.to_string())?;
                    let export = match source {
                        Source::Thread(chat) => client.export_thread(&chat),
                        Source::Agent { chat, session } => {
                            client.export_chat_session(chat, session)
                        }
                    }
                    .map_err(|error| error.to_string())?;
                    let folder =
                        downloads_folder().ok_or("Compi can't find your Downloads folder")?;
                    save(&folder, &export).map_err(|error| {
                        format!("couldn't save it in {}: {error}", folder.display())
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                let sheet = picker.and_then(|(chat, id)| {
                    this.chat
                        .chats
                        .get_mut(&chat)?
                        .sessions
                        .as_mut()
                        .filter(|sheet| sheet.search_id() == id)
                });
                if let Some(sheet) = sheet {
                    sheet.exporting = false;
                    if let Err(error) = &saved {
                        sheet.export_error = Some(format!("Couldn't export: {error}"));
                        cx.notify();
                        return;
                    }
                }
                match saved {
                    Ok(path) => this.note_saved("Thread exported as Markdown".to_owned(), path, cx),
                    Err(error) => {
                        this.global_error = Some(format!("Couldn't export the thread: {error}"));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_drop_characters_windows_refuses() {
        assert_eq!(
            file_stem(Some("Fix: the \"build\" / CI?\n"), "2026-12-09"),
            "Fix the build CI 2026-12-09"
        );
        assert_eq!(
            file_stem(Some("Trailing dots..."), "2026-12-09"),
            "Trailing dots 2026-12-09"
        );
        assert_eq!(file_stem(None, "2026-12-09"), "Compi thread 2026-12-09");
        assert_eq!(
            file_stem(Some("???"), "2026-12-09"),
            "Compi thread 2026-12-09"
        );
    }

    #[test]
    fn a_taken_name_gets_the_next_number() {
        let folder = std::env::temp_dir().join(format!("compi-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let export = ThreadExport {
            title: Some("Same".into()),
            updated_ms: 1_765_300_000_000,
            markdown: "# Same\n".into(),
        };
        let first = save(&folder, &export).unwrap();
        let second = save(&folder, &export).unwrap();
        assert_ne!(first, second);
        assert!(
            second
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(" (2).md")
        );
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "# Same\n");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "# Same\n");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
