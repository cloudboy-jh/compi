//! File commands and clicks in terminals and chats resolve paths in the originating
//! pane's folder and environment.
use super::*;
use crate::content_path;
use crate::viewport::FileLocation;
use compi_protocol::{ContentEnvironment, PaneContent, SurfaceInfo};

const UNKNOWN_DIRECTORY: &str = "The shell has not reported its current directory. Enable OSC 7 shell integration to open files from this pane.";
const WINDOWS_SEARCH: &str = "Open file… searches a Windows folder through a PowerShell terminal; open one, or use Files to browse it";
const NO_SEARCH_TERMINAL: &str =
    "Open file… searches through a terminal of this folder's environment; open one first";

/// The folder file commands work on in the focused pane.
pub(super) struct FileScope {
    pub pane_id: PaneId,
    pub environment: ContentEnvironment,
    /// Absolute, in the environment's syntax.
    pub folder: String,
    /// The pane shows content rather than a terminal.
    pub content: bool,
    /// The terminal surface whose environment the daemon lists and searches `folder`
    /// in, or why it cannot: surface-keyed search reaches only `/` folders.
    pub search: Result<SurfaceId, &'static str>,
}

/// A directory as a shell reports it, in its environment's syntax: OSC 7 reports a
/// Windows folder as `/C:/…`.
fn environment_path(path: &str, windows: bool) -> &str {
    match path.as_bytes() {
        [b'/', drive, b':', ..] if windows && drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    }
}

/// `path`, printed or linked in a terminal whose current directory is `folder`, as an
/// absolute path in the terminal's environment.
fn link_target(path: &str, folder: Option<&str>, windows: bool) -> Result<String, String> {
    content_path::resolve(folder, environment_path(path, windows), windows)
}

#[derive(Debug, PartialEq, Eq)]
enum ChatLink {
    External,
    File(FileLocation),
}

/// Markdown destinations are URL-escaped. Separate the fragment before decoding
/// so a literal `%23` stays part of the filename.
fn chat_link(url: &str, folder: &str, windows: bool) -> Result<ChatLink, String> {
    use crate::viewport;

    if viewport::is_allowed_hyperlink(url)
        || (url.starts_with("mailto:") && !url.chars().any(char::is_control))
    {
        return Ok(ChatLink::External);
    }
    let (target, fragment) = url.split_once('#').unwrap_or((url, ""));
    let target = target.split_once('?').map_or(target, |(path, _)| path);
    let invalid = || "Cannot open this chat link".to_owned();
    let path = if target.starts_with("file:") {
        open_with::file_url_path(target).map(std::borrow::Cow::Owned)
    } else {
        open_with::decode_url_path(target)
    }
    .ok_or_else(invalid)?;
    let file = environment_path(&path, windows);
    // Never treat a network authority (including mixed Windows slashes) as a local path.
    if file.chars().any(char::is_control)
        || matches!(file.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
    {
        return Err(invalid());
    }

    // Markdown already delimits the path. Unlike a terminal token, it can contain
    // spaces and punctuation or have no extension, e.g. `Makefile:42`.
    let drive = windows
        && matches!(file.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    let start = if drive { 2 } else { 0 };
    let mut line = fragment
        .strip_prefix('L')
        .and_then(|n| n.split('-').next()?.parse::<u32>().ok())
        .filter(|n| *n > 0);
    let file = if let Some((name, suffix)) = file[start..].split_once(':') {
        // Only :line and :line:column are valid here, not arbitrary URL schemes.
        let mut parts = suffix.split(':');
        let number = parts
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(invalid)?;
        if parts.next().is_some_and(|n| n.parse::<u32>().is_err()) || parts.next().is_some() {
            return Err(invalid());
        }
        line = line.or((number > 0).then_some(number));
        &file[..start + name.len()]
    } else {
        file
    };
    if file.is_empty() {
        return Err(invalid());
    }
    let path = content_path::resolve(Some(folder), file, windows)?;
    Ok(ChatLink::File(FileLocation { path, line }))
}

/// A remote host can have the same absolute path as this computer. Never
/// hand its file to a local application, even with the shortcut held.
fn chat_file_app_path(
    event: &ClickEvent,
    remote: bool,
    environment: &ContentEnvironment,
    path: &str,
) -> Option<std::path::PathBuf> {
    if !remote
        && let ClickEvent::Mouse(click) = event
        && click.up.button == MouseButton::Left
        && click.up.modifiers.secondary()
    {
        return open_with::native_path(environment, path);
    }
    None
}

impl CompiApp {
    /// Paths of `environment` use Windows syntax: the host of a local Windows daemon.
    pub(super) fn windows_paths(&self, environment: &ContentEnvironment) -> bool {
        *environment == ContentEnvironment::Host && cfg!(windows) && !self.target.is_remote()
    }

    /// The directory a terminal last reported, else the one it started in, absolute in
    /// its environment's syntax.
    fn terminal_folder(
        &self,
        view: &SurfaceView,
        surface: &SurfaceInfo,
        windows: bool,
    ) -> Option<String> {
        let reported = view
            .mirror
            .snapshot()
            .and_then(|snapshot| snapshot.current_directory.clone())
            .or_else(|| {
                surface
                    .working_directory
                    .as_ref()
                    .map(|cwd| cwd.resolved_wsl_path.clone())
                    .or_else(|| surface.launch.working_directory.clone())
                    .or_else(|| {
                        surface
                            .launch
                            .profile
                            .as_ref()
                            .and_then(|profile| profile.working_directory.clone())
                    })
            })?;
        link_target(&reported, None, windows).ok()
    }

    /// A surface the daemon can list and search `folder` of `environment` through: a
    /// PowerShell shell on this PC for a Windows folder, else a shell with `/` paths.
    pub(super) fn search_surface(
        &self,
        environment: &ContentEnvironment,
        folder: &str,
        own: Option<&SurfaceId>,
    ) -> Result<SurfaceId, &'static str> {
        let windows = self.windows_paths(environment);
        if !windows && !folder.starts_with('/') {
            return Err(WINDOWS_SEARCH);
        }
        let searches = |surface: &SurfaceInfo| {
            ContentEnvironment::of_surface(surface) == *environment
                && (!windows || surface.runs_powershell())
        };
        let workspace = self.workspace.as_ref();
        if let Some(own) = own {
            let fits = !windows
                || workspace
                    .and_then(|workspace| workspace.surface(own))
                    .is_some_and(searches);
            return if fits {
                Ok(own.clone())
            } else {
                Err(WINDOWS_SEARCH)
            };
        }
        workspace
            .and_then(|workspace| workspace.surfaces.iter().find(|surface| searches(surface)))
            .map(|surface| surface.id.clone())
            .ok_or(if windows {
                WINDOWS_SEARCH
            } else {
                NO_SEARCH_TERMINAL
            })
    }

    /// The environment and folder of terminal pane `pane_id`'s shell, as Files would
    /// root a view at it.
    pub(super) fn shell_folder(
        &self,
        pane_id: &PaneId,
    ) -> Result<(ContentEnvironment, String), &'static str> {
        let view = self
            .surface_views
            .iter()
            .find(|view| &view.pane_id == pane_id)
            .ok_or("Select a terminal pane first")?;
        let surface = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(&view.surface_id))
            .ok_or("Select a terminal pane first")?;
        let environment = ContentEnvironment::of_surface(surface);
        let folder = self
            .terminal_folder(view, surface, self.windows_paths(&environment))
            .ok_or(UNKNOWN_DIRECTORY)?;
        Ok((environment, folder))
    }

    pub(super) fn file_scope(&self) -> Result<FileScope, &'static str> {
        let pane_id = self.focused_pane().ok_or("Select a pane first")?.clone();
        if let Some(content) = self.focused_content() {
            return Ok(FileScope {
                search: self.search_surface(&content.environment, &content.root, None),
                pane_id,
                environment: content.environment.clone(),
                folder: content.root.clone(),
                content: true,
            });
        }
        if let Some(content) = self.focused_pane_content() {
            if let PaneContent::Chat(chat) = content {
                // Files open beside a chat, in its folder; the chat stays.
                return Ok(FileScope {
                    search: self.search_surface(&chat.environment, &chat.folder, None),
                    pane_id,
                    environment: chat.environment.clone(),
                    folder: chat.folder.clone(),
                    content: false,
                });
            }
            return Err(match content {
                PaneContent::Monitor(_) => {
                    "Monitor has no folder; select a terminal or a files pane"
                }
                PaneContent::Browser(_) => {
                    "Browser has no folder; select a terminal or a files pane"
                }
                PaneContent::Review(_) => "Review has no folder; select a terminal or a files pane",
                PaneContent::Settings(_) | PaneContent::Files(_) | PaneContent::Chat(_) => {
                    "Settings has no folder; select a terminal or a files pane"
                }
            });
        }
        let view = self.focused_view().ok_or("Select a pane first")?;
        let surface = self
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.surface(&view.surface_id))
            .ok_or("Select a pane first")?;
        let environment = ContentEnvironment::of_surface(surface);
        let folder = self
            .terminal_folder(view, surface, self.windows_paths(&environment))
            .ok_or(UNKNOWN_DIRECTORY)?;
        Ok(FileScope {
            search: self.search_surface(&environment, &folder, Some(&view.surface_id)),
            pane_id,
            environment,
            folder,
            content: false,
        })
    }

    /// Files and New editor: the focused terminal's folder in its place, in its view (New
    /// editor in a new pane beside it once it carries one). Files in a pane showing files
    /// shows its own folder.
    pub(super) fn show_files(
        &mut self,
        new_pane: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = match self.file_scope() {
            Ok(scope) => scope,
            Err(reason) => {
                self.global_error = Some(reason.into());
                return;
            }
        };
        if scope.content && !new_pane {
            self.show_content_folder(&scope.pane_id, window, cx);
            return;
        }
        self.open_content_file(
            &scope.pane_id,
            scope.environment,
            Some(scope.folder),
            None,
            None,
            new_pane,
            window,
            cx,
        );
    }

    pub(super) fn open_chat_link(
        &mut self,
        pane: &PaneId,
        chat: compi_protocol::chat::ChatContent,
        url: &str,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `project_folder()` is the parent repository for a worktree thread.
        // The agent's files live in `folder`, even when another pane has focus.
        match chat_link(url, &chat.folder, self.windows_paths(&chat.environment)) {
            Ok(ChatLink::External) if event.is_right_click() => {
                self.open_pane_menu(pane, event.position(), Anchor::TopLeft, window, cx);
            }
            Ok(ChatLink::External) => cx.open_url(url),
            Ok(ChatLink::File(file)) if event.is_right_click() => {
                let mut entries = self.open_with_entries(&chat.environment, &file.path, false, cx);
                entries.push(
                    controls::menu_item("Copy path", move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(file.path.clone()));
                    })
                    .into(),
                );
                self.open_menu(event.position(), Anchor::TopLeft, entries, window, cx);
            }
            Ok(ChatLink::File(file)) => {
                if let Some(path) = chat_file_app_path(
                    event,
                    self.target.is_remote(),
                    &chat.environment,
                    &file.path,
                ) {
                    self.open_natively(path, open_with::Action::Default, cx);
                    return;
                }
                let root = content::root_contains(&chat.folder, &file.path).then_some(chat.folder);
                self.open_content_file(
                    pane,
                    chat.environment,
                    root,
                    Some(file.path),
                    file.line,
                    false,
                    window,
                    cx,
                );
            }
            Err(error) => self.global_error = Some(error),
        }
    }

    /// Opens a Ctrl/Cmd-clicked file of `pane_id`'s terminal in its view once the daemon
    /// has read it, at its line; a path that is not a readable file leaves only a note.
    pub(in crate::gui) fn open_terminal_file_link(
        &mut self,
        pane_id: &PaneId,
        location: FileLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((environment, folder, windows)) = self
            .surface_views
            .iter()
            .find(|view| &view.pane_id == pane_id)
            .and_then(|view| {
                let surface = self.workspace.as_ref()?.surface(&view.surface_id)?;
                let environment = ContentEnvironment::of_surface(surface);
                let windows = self.windows_paths(&environment);
                let folder = self.terminal_folder(view, surface, windows);
                Some((environment, folder, windows))
            })
        else {
            return;
        };
        let path = match link_target(&location.path, folder.as_deref(), windows) {
            Ok(path) => path,
            Err(error) => {
                self.global_error = Some(format!("Cannot open {}: {error}", location.path));
                return;
            }
        };
        let root = folder.filter(|folder| content::root_contains(folder, &path));
        let target = self.target.clone();
        let pane_id = pane_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let read = {
                let (environment, path) = (environment.clone(), path.clone());
                cx.background_executor()
                    .spawn(async move {
                        (|| -> crate::Result<()> {
                            target.connect()?.read_content_file(environment, path)?;
                            Ok(())
                        })()
                        .map_err(|error| error.to_string())
                    })
                    .await
            };
            this.update_in(cx, |app, window, cx| {
                match read {
                    Ok(()) => app.open_content_file(
                        &pane_id,
                        environment,
                        root,
                        Some(path),
                        location.line,
                        false,
                        window,
                        cx,
                    ),
                    Err(error) => app.global_error = Some(format!("Cannot open {path}: {error}")),
                }
                cx.notify();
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
    fn chat_documents_and_images_open_in_the_chat_checkout() {
        let folder = "/work/checkout";
        for (url, expected, line) in [
            ("docs/activity.md", "/work/checkout/docs/activity.md", None),
            (
                "target/haste-dev/preview.png",
                "/work/checkout/target/haste-dev/preview.png",
                None,
            ),
            (
                "docs/activity.md#L42",
                "/work/checkout/docs/activity.md",
                Some(42),
            ),
            ("Makefile:7", "/work/checkout/Makefile", Some(7)),
            ("src/main.rs:42", "/work/checkout/src/main.rs", Some(42)),
            (
                "docs/caf%C3%A9%20%231.md?raw=1#L2-L5",
                "/work/checkout/docs/café #1.md",
                Some(2),
            ),
            ("spec.md#scope", "/work/checkout/spec.md", None),
            (
                "./renders/My%20%231.png",
                "/work/checkout/renders/My #1.png",
                None,
            ),
            ("../proof.webp", "/work/proof.webp", None),
            ("/tmp/shot.png", "/tmp/shot.png", None),
            ("file:///tmp/a%20b.md#L12", "/tmp/a b.md", Some(12)),
            ("src/main.rs:42:3", "/work/checkout/src/main.rs", Some(42)),
        ] {
            assert_eq!(
                chat_link(url, folder, false),
                Ok(ChatLink::File(FileLocation {
                    path: expected.into(),
                    line
                })),
                "{url}"
            );
        }
        for url in [
            "docs/a.md",
            "file:///C:/repo/docs/a.md",
            "C:/repo/docs/a.md",
        ] {
            assert_eq!(
                chat_link(url, r"C:\repo", true),
                Ok(ChatLink::File(FileLocation {
                    path: r"C:\repo\docs\a.md".into(),
                    line: None
                }))
            );
        }
    }

    #[test]
    fn only_modified_local_left_clicks_use_the_default_file_app() {
        let path = "/work/checkout/My #1.png";
        let app_path = |button, modifiers, remote| {
            let event = ClickEvent::Mouse(gpui::MouseClickEvent {
                up: MouseUpEvent {
                    button,
                    modifiers,
                    ..Default::default()
                },
                ..Default::default()
            });
            chat_file_app_path(&event, remote, &ContentEnvironment::Host, path)
        };
        let shortcut = gpui::Modifiers::secondary_key();
        assert_eq!(
            app_path(MouseButton::Left, shortcut, false),
            Some(std::path::PathBuf::from(path))
        );
        assert_eq!(app_path(MouseButton::Left, shortcut, true), None);
        assert_eq!(
            app_path(MouseButton::Left, gpui::Modifiers::none(), false),
            None
        );
        assert_eq!(app_path(MouseButton::Right, shortcut, false), None);
        assert_eq!(app_path(MouseButton::Middle, shortcut, false), None);
    }

    #[test]
    fn only_external_chat_links_are_urls() {
        for url in [
            "https://example.org/a.md#part",
            "http://localhost:3000",
            "mailto:a@example.org",
        ] {
            assert_eq!(chat_link(url, "/work", false), Ok(ChatLink::External));
        }
        for url in [
            "#section",
            "file://other/tmp/test",
            "//other/share",
            r"\\other\share",
            "/%5Cother/share",
            "bad%00file",
            "javascript:alert(1)",
        ] {
            assert!(chat_link(url, "/work", false).is_err(), "{url}");
        }
    }

    #[test]
    fn clicked_paths_resolve_in_the_terminal_environment() {
        let wsl = |path| link_target(path, Some("/home/me/proj"), false);
        assert_eq!(
            wsl("src/main.rs").as_deref(),
            Ok("/home/me/proj/src/main.rs")
        );
        assert_eq!(wsl("./a/../b.ts").as_deref(), Ok("/home/me/proj/b.ts"));
        assert_eq!(wsl("/etc/hosts").as_deref(), Ok("/etc/hosts"));
        assert!(link_target("src/main.rs", None, false).is_err());
        let windows = |path| link_target(path, Some(r"C:\work"), true);
        assert_eq!(
            windows("src/main.rs").as_deref(),
            Ok(r"C:\work\src\main.rs")
        );
        assert_eq!(
            windows("/C:/Users/me/a.rs").as_deref(),
            Ok(r"C:\Users\me\a.rs")
        );
        assert_eq!(windows(r"D:\x.rs").as_deref(), Ok(r"D:\x.rs"));
        assert_eq!(
            link_target("/C:/Users/me", None, true).as_deref(),
            Ok(r"C:\Users\me")
        );
        // Outside Windows syntax a leading `/C:` is an ordinary folder name.
        assert_eq!(link_target("/C:/x", None, false).as_deref(), Ok("/C:/x"));
    }
}
