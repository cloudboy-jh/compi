//! Compi on the Windows taskbar. Each instance has one AppUserModelID, `Compi.Compi` or
//! `Compi.Compi.<instance>`, shared by its process, its windows, its notifications and
//! Setup's Start-menu shortcut, so its windows group with its pins and Start entry.
//!
//! An installed Compi runs from `versions\<version>\compi.exe`, which a later update
//! replaces. Each window therefore names a relaunch command: the root launcher
//! (`<install>\compi.exe`) when installed, else the running program. Pinning a running
//! window pins that command.
//!
//! Pins made before windows named one point at a `versions\` client. Setup, and an
//! installed Compi when it starts (an update in the app runs the new client), repoint
//! those at the root launcher and give them, and the Start-menu shortcut, the ID.

use crate::connection::ConnectionTarget;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, PROPERTYKEY, WPARAM};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READWRITE,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    DefSubclassProc, FOLDERID_Programs, FOLDERID_UserPinned, IShellLinkW, KF_FLAG_DEFAULT,
    RemoveWindowSubclass, SHGetKnownFolderPath, SHStrDupW, SetCurrentProcessExplicitAppUserModelID,
    SetWindowSubclass, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::WM_DESTROY;
use windows::core::{BSTR, GUID, HSTRING, Interface};

const AUMID_PREFIX: &str = "Compi.Compi";
/// An AppUserModelID may be at most 128 characters.
const AUMID_LIMIT: usize = 128;
/// The root launcher's file name, which is also the client's.
const LAUNCHER: &str = "compi.exe";
/// Set the relaunch properties before the ID makes Explorer group the window.
const WINDOW_KEYS: [PROPERTYKEY; 4] = [
    PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource,
    PKEY_AppUserModel_RelaunchIconResource,
    PKEY_AppUserModel_ID,
];

/// The instance's AppUserModelID (`instance` None or "" = default).
pub fn app_user_model_id(instance: Option<&str>) -> String {
    match instance.filter(|instance| !instance.is_empty()) {
        None => AUMID_PREFIX.to_owned(),
        Some(instance) => {
            let suffix: String = instance
                .chars()
                .map(|character| {
                    if character.is_ascii_alphanumeric() || matches!(character, '.' | '-') {
                        character
                    } else {
                        '-'
                    }
                })
                .collect();
            // Empty dot-separated parts are not valid in an ID.
            let suffix = suffix
                .split('.')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>();
            let suffix = if suffix.is_empty() {
                "-".to_owned()
            } else {
                suffix.join(".")
            };
            format!("{AUMID_PREFIX}.{suffix}")
                .chars()
                .take(AUMID_LIMIT)
                .collect::<String>()
                .trim_end_matches('.')
                .to_owned()
        }
    }
}

/// The name Windows shows for the instance: notifications and pinned windows.
pub fn display_name(instance: Option<&str>) -> String {
    match instance.filter(|instance| !instance.is_empty()) {
        None => "Compi".to_owned(),
        Some(instance) => format!("Compi ({instance})"),
    }
}

/// Gives the process `target`'s ID. Once at startup, before any window opens.
pub fn set_process_id(target: &ConnectionTarget) {
    let id = HSTRING::from(app_user_model_id(target.state_instance().as_deref()));
    // SAFETY: `id` is NUL-terminated and outlives the call.
    if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(&id) } {
        eprintln!("compi: taskbar ID: {error}");
    }
}

/// What a window tells the taskbar: its ID, and what a pin of it starts.
pub struct WindowIdentity {
    id: String,
    command: String,
    name: String,
    icon: String,
}

impl WindowIdentity {
    pub fn new(target: &ConnectionTarget) -> Self {
        let program = relaunch_program();
        let icon = option_env!("COMPI_DEV_TASKBAR_ICON")
            .map(Path::new)
            .unwrap_or(&program);
        let instance = target.state_instance();
        Self {
            id: app_user_model_id(instance.as_deref()),
            command: relaunch_command(&program, target),
            name: display_name(instance.as_deref()),
            icon: format!("{},0", icon.display()),
        }
    }

    /// Sets the properties on `window`, and clears them when it is destroyed, as
    /// Windows asks.
    pub fn apply(&self, window: &impl HasWindowHandle) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
        // SAFETY: `hwnd` is the live window GPUI just made, on its own thread.
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(clear_on_destroy), 0, 0);
        }
        let result = (|| -> windows::core::Result<()> {
            // SAFETY: as above.
            let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd)? };
            for (key, value) in
                WINDOW_KEYS
                    .iter()
                    .zip([&self.command, &self.name, &self.icon, &self.id])
            {
                // SAFETY: `key` and the value outlive the call; the store copies the value.
                unsafe { store.SetValue(key, &string_value(value)?)? };
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("compi: taskbar identity: {error}");
        }
    }
}

unsafe extern "system" fn clear_on_destroy(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if message == WM_DESTROY {
        // SAFETY: `hwnd` is still a window during WM_DESTROY.
        if let Ok(store) = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) } {
            for key in &WINDOW_KEYS {
                // SAFETY: an empty value removes the property.
                let _ = unsafe { store.SetValue(key, &PROPVARIANT::default()) };
            }
        }
        // SAFETY: removes this subclass from the window it was set on.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(clear_on_destroy), id);
        }
    }
    // SAFETY: passes the message on unchanged.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// The root launcher of an installation, else the running program.
pub(crate) fn relaunch_program() -> PathBuf {
    if let Ok(install) = compi_update::InstallTarget::detect()
        && install.kind == compi_update::InstallationKind::InstalledWindows
    {
        return plain(&install.root.join(LAUNCHER));
    }
    std::env::current_exe()
        .map(|program| plain(&program))
        .unwrap_or_else(|_| PathBuf::from(LAUNCHER))
}

/// `program` with the options that reopen `target`. Instance names and SSH targets hold
/// no spaces or quotes, so only the program is quoted.
fn relaunch_command(program: &Path, target: &ConnectionTarget) -> String {
    let (instance, connect) = target.launch_options();
    let mut command = format!("\"{}\"", program.display());
    for (option, value) in [("--instance", instance), ("--connect", connect)] {
        if let Some(value) = value {
            command.push_str(&format!(" {option} {value}"));
        }
    }
    command
}

/// Repoints `root`'s taskbar pins and Start-menu shortcuts at its root launcher, with
/// their instance's ID. Touches only shortcuts that start `root`'s launcher or a
/// `versions\` client; `Err` lists the shortcuts it could not change.
pub fn repair_shortcuts(root: &Path) -> Result<(), String> {
    if !root.join(LAUNCHER).is_file() {
        return Err(format!("{} has no {LAUNCHER}", root.display()));
    }
    // SAFETY: undone below when it succeeded, on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let mut failures = Vec::new();
    for (folder, child) in [
        (FOLDERID_UserPinned, "TaskBar"),
        (FOLDERID_Programs, "Compi"),
    ] {
        let Some(folder) = known_folder(&folder) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(folder.join(child)) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
                && let Err(error) = repair_link(root, &path)
            {
                failures.push(format!("{}: {error}", path.display()));
            }
        }
    }
    if com {
        // SAFETY: balances the successful `CoInitializeEx` above, on the same thread.
        unsafe { CoUninitialize() };
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(crate) fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: `id` is a known folder ID; the returned string is freed below.
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    // SAFETY: `path` is a NUL-terminated string the shell allocated.
    let folder = unsafe { path.to_string() }.ok().map(PathBuf::from);
    // SAFETY: allocated by the shell with the COM allocator and not used afterwards.
    unsafe { CoTaskMemFree(Some(path.0 as *const core::ffi::c_void)) };
    folder
}

fn repair_link(root: &Path, path: &Path) -> windows::core::Result<()> {
    let (link, mut found) = open_link(path)?;
    // A shortcut can hold a short (8.3) name of the same folder (`RUNNER~1`).
    for path in [
        &mut found.target,
        &mut found.working_directory,
        &mut found.icon,
    ] {
        *path = long_path(path);
    }
    let Some(repair) = plan_repair(&long_path(root), &found) else {
        return Ok(());
    };
    // SAFETY: COM is initialized on this thread; every string outlives its call.
    unsafe {
        if let Some(target) = &repair.target {
            link.SetPath(&HSTRING::from(target.as_os_str()))?;
        }
        if let Some(directory) = &repair.working_directory {
            link.SetWorkingDirectory(&HSTRING::from(directory.as_os_str()))?;
        }
        if let Some(icon) = &repair.icon {
            link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
        }
        if let Some(id) = &repair.id {
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&PKEY_AppUserModel_ID, &string_value(id)?)?;
            store.Commit()?;
        }
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(path.as_os_str()), true)
    }
}

/// Loads the shortcut at `path` for writing, with what `plan_repair` reads from it.
fn open_link(path: &Path) -> windows::core::Result<(IShellLinkW, Link)> {
    // SAFETY: COM is initialized on this thread; every buffer outlives its call.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        // Saving a shortcut loaded read-only fails with STG_E_ACCESSDENIED.
        link.cast::<IPersistFile>()?
            .Load(&HSTRING::from(path.as_os_str()), STGM_READWRITE)?;
        let mut target = [0u16; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), 0)?;
        let mut arguments = [0u16; 1024];
        link.GetArguments(&mut arguments)?;
        let mut working_directory = [0u16; 1024];
        link.GetWorkingDirectory(&mut working_directory)?;
        let mut icon = [0u16; 1024];
        let mut icon_index = 0;
        link.GetIconLocation(&mut icon, &mut icon_index)?;
        let id = BSTR::try_from(
            &link
                .cast::<IPropertyStore>()?
                .GetValue(&PKEY_AppUserModel_ID)?,
        )
        .map(|id| id.to_string())
        .unwrap_or_default();
        let found = Link {
            target: PathBuf::from(wide_string(&target)),
            arguments: wide_string(&arguments),
            working_directory: PathBuf::from(wide_string(&working_directory)),
            icon: PathBuf::from(wide_string(&icon)),
            id,
        };
        Ok((link, found))
    }
}

/// A string property value as the shell stores one: `VT_LPWSTR`, owned by the COM
/// allocator, which dropping the value frees.
fn string_value(text: &str) -> windows::core::Result<PROPVARIANT> {
    // SAFETY: the HSTRING is NUL-terminated and outlives the call.
    let owned = unsafe { SHStrDupW(&HSTRING::from(text))? };
    Ok(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: core::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                Anonymous: PROPVARIANT_0_0_0 { pwszVal: owned },
                ..Default::default()
            }),
        },
    })
}

fn wide_string(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// A shortcut as read.
#[derive(Debug)]
struct Link {
    target: PathBuf,
    arguments: String,
    working_directory: PathBuf,
    icon: PathBuf,
    id: String,
}

/// What a shortcut needs changed; `None` leaves that part.
#[derive(Debug, PartialEq, Eq)]
struct Repair {
    target: Option<PathBuf>,
    working_directory: Option<PathBuf>,
    icon: Option<PathBuf>,
    id: Option<String>,
}

/// What `link` needs to start `root`'s launcher with its instance's ID; `None` when it
/// starts something else or needs nothing.
fn plan_repair(root: &Path, link: &Link) -> Option<Repair> {
    let launcher = plain(&root.join(LAUNCHER));
    let payload = is_payload_client(root, &link.target);
    if !payload && !same_path(&link.target, &launcher) {
        return None;
    }
    let versions = root.join("versions");
    let repair = Repair {
        target: payload.then(|| launcher.clone()),
        working_directory: inside(&link.working_directory, &versions).then(|| plain(root)),
        icon: inside(&link.icon, &versions).then_some(launcher),
        id: link_instance(&link.arguments)
            .map(|instance| app_user_model_id(instance.as_deref()))
            .filter(|id| *id != link.id),
    };
    (repair.target.is_some()
        || repair.working_directory.is_some()
        || repair.icon.is_some()
        || repair.id.is_some())
    .then_some(repair)
}

/// `root\versions\<version>\compi.exe`.
fn is_payload_client(root: &Path, target: &Path) -> bool {
    let target = plain(target);
    target
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(LAUNCHER))
        && target
            .parent()
            .and_then(Path::parent)
            .is_some_and(|versions| same_path(versions, &root.join("versions")))
}

/// The state instance a shortcut's arguments open, as its windows' ID takes it; `None`
/// when they don't name a valid target.
fn link_instance(arguments: &str) -> Option<Option<String>> {
    let mut words = arguments
        .split_whitespace()
        .map(|word| word.trim_matches('"'));
    let (mut instance, mut connect) = (None, None);
    while let Some(word) = words.next() {
        match word {
            "--instance" => instance = Some(words.next()?.to_owned()),
            "--connect" => connect = Some(words.next()?.to_owned()),
            _ => {}
        }
    }
    ConnectionTarget::from_options(instance, connect)
        .ok()
        .map(|target| target.state_instance())
}

/// `path` without a `\\?\` prefix or `.` parts, as shortcuts and command lines hold it.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::VerbatimDisk(disk) => plain.push(format!("{}:", disk as char)),
                Prefix::VerbatimUNC(server, share) => plain.push(format!(
                    r"\\{}\{}",
                    server.to_string_lossy(),
                    share.to_string_lossy()
                )),
                _ => plain.push(prefix.as_os_str()),
            },
            Component::CurDir => {}
            other => plain.push(other),
        }
    }
    plain
}

/// `path` with short (8.3) names expanded when it exists, so a folder written either way
/// compares equal.
fn long_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map_or_else(|_| path.to_owned(), |long| plain(&long))
}

/// `path` as Windows compares it: plain, case-insensitive, no trailing separator.
fn path_key(path: &Path) -> String {
    plain(path)
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Whether `path` lies in `folder`, below it.
fn inside(path: &Path, folder: &Path) -> bool {
    path_key(path).starts_with(&format!("{}\\", path_key(folder)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r"C:\Users\me\AppData\Local\Programs\Compi";

    fn link(target: &str, arguments: &str, id: &str) -> Link {
        Link {
            target: PathBuf::from(target),
            arguments: arguments.to_owned(),
            working_directory: PathBuf::new(),
            icon: PathBuf::new(),
            id: id.to_owned(),
        }
    }

    #[test]
    fn app_user_model_ids_are_per_instance_and_sanitized() {
        assert_eq!(app_user_model_id(None), "Compi.Compi");
        assert_eq!(app_user_model_id(Some("")), "Compi.Compi");
        assert_eq!(app_user_model_id(Some("dev-2")), "Compi.Compi.dev-2");
        assert_eq!(
            app_user_model_id(Some("compi-dev")),
            "Compi.Compi.compi-dev"
        );
        assert_eq!(app_user_model_id(Some("my_test")), "Compi.Compi.my-test");
        assert_eq!(app_user_model_id(Some("a b/c")), "Compi.Compi.a-b-c");
        assert_eq!(app_user_model_id(Some("..x..y.")), "Compi.Compi.x.y");
        assert_eq!(app_user_model_id(Some("...")), "Compi.Compi.-");
        let long = app_user_model_id(Some(&"a.".repeat(100)));
        assert!(long.len() <= AUMID_LIMIT && !long.ends_with('.'));
        assert_eq!(display_name(None), "Compi");
        assert_eq!(display_name(Some("dev")), "Compi (dev)");
    }

    #[test]
    fn setups_start_menu_shortcut_has_the_default_id() {
        let source = include_str!("../../../installer/Compi.wxs");
        let property = format!(
            r#"<ShortcutProperty Key="System.AppUserModel.ID" Value="{}" />"#,
            app_user_model_id(None)
        );
        assert!(source.contains(&property), "Compi.wxs lacks {property}");
    }

    #[test]
    fn relaunch_commands_reopen_the_same_target() {
        let program = Path::new(r"C:\Program Files\Compi\compi.exe");
        let local = |instance: Option<&str>| ConnectionTarget::Local {
            instance: instance.map(str::to_owned),
        };
        assert_eq!(
            relaunch_command(program, &local(None)),
            r#""C:\Program Files\Compi\compi.exe""#
        );
        assert_eq!(
            relaunch_command(program, &local(Some("compi-dev"))),
            r#""C:\Program Files\Compi\compi.exe" --instance compi-dev"#
        );
        let ssh = ConnectionTarget::from_options(Some("work".into()), Some("me@host:2222".into()))
            .unwrap();
        assert_eq!(
            relaunch_command(program, &ssh),
            r#""C:\Program Files\Compi\compi.exe" --instance work --connect me@host:2222"#
        );
    }

    #[test]
    fn pins_of_a_payload_client_move_to_the_launcher() {
        let root = Path::new(ROOT);
        let launcher = PathBuf::from(format!(r"{ROOT}\compi.exe"));
        let mut pinned = link(&format!(r"{ROOT}\versions\0.9.6\compi.exe"), "", "");
        pinned.working_directory = PathBuf::from(format!(r"{ROOT}\versions\0.9.6"));
        pinned.icon = PathBuf::from(format!(r"{ROOT}\versions\0.9.6\compi.exe"));
        assert_eq!(
            plan_repair(root, &pinned),
            Some(Repair {
                target: Some(launcher.clone()),
                working_directory: Some(PathBuf::from(ROOT)),
                icon: Some(launcher.clone()),
                id: Some("Compi.Compi".into()),
            })
        );
        // Windows compares paths case-insensitively; a canonical root has `\\?\`.
        let verbatim = PathBuf::from(format!(r"\\?\{ROOT}"));
        let upper = link(
            &format!(r"{}\VERSIONS\1.0.0\COMPI.EXE", ROOT.to_uppercase()),
            "",
            "",
        );
        assert_eq!(
            plan_repair(&verbatim, &upper).and_then(|repair| repair.target),
            Some(launcher.clone())
        );
        assert_eq!(
            plan_repair(
                &PathBuf::from(format!(r"{ROOT}\.")),
                &link(
                    &format!(r"{ROOT}\versions\0.9.6\compi.exe"),
                    "--instance work",
                    ""
                )
            ),
            Some(Repair {
                target: Some(launcher),
                working_directory: None,
                icon: None,
                id: Some("Compi.Compi.work".into()),
            })
        );
    }

    #[test]
    fn launcher_shortcuts_only_gain_a_missing_id() {
        let root = Path::new(ROOT);
        let launcher = format!(r"{ROOT}\compi.exe");
        assert_eq!(
            plan_repair(root, &link(&launcher, "", "")),
            Some(Repair {
                target: None,
                working_directory: None,
                icon: None,
                id: Some("Compi.Compi".into()),
            })
        );
        assert_eq!(plan_repair(root, &link(&launcher, "", "Compi.Compi")), None);
        assert_eq!(
            plan_repair(root, &link(&launcher, "--instance", "")),
            None,
            "arguments that name no target leave the ID"
        );
    }

    #[test]
    fn other_shortcuts_are_left_alone() {
        let root = Path::new(ROOT);
        for target in [
            r"C:\Windows\System32\notepad.exe",
            r"C:\Users\me\AppData\Local\Programs\Compi-old\versions\0.9.6\compi.exe",
            r"C:\Users\me\AppData\Local\Programs\Compi\versions\0.9.6\compi-daemon.exe",
            r"C:\Users\me\AppData\Local\Programs\Compi\versions\compi.exe",
            r"C:\Users\me\AppData\Local\Programs\Compi\versions\0.9.6\bin\compi.exe",
            r"C:\Users\me\AppData\Local\Programs\Compi\compi-update-worker.exe",
            r"C:\Users\me\target\compi-dev\compi.exe",
            "",
        ] {
            assert_eq!(plan_repair(root, &link(target, "", "")), None, "{target}");
        }
    }

    #[test]
    fn a_payload_pin_is_rewritten_on_disk() {
        let folder = std::env::temp_dir().join(format!(
            "compi-taskbar-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = folder.join("Compi");
        let client = root.join(r"versions\0.9.6\compi.exe");
        std::fs::create_dir_all(client.parent().unwrap()).unwrap();
        std::fs::write(&client, b"").unwrap();
        std::fs::write(root.join(LAUNCHER), b"").unwrap();
        let pin = folder.join("Compi.lnk");
        // SAFETY: COM for this test's thread; every string outlives its call.
        let (read, untouched) = unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(client.as_os_str())).unwrap();
            link.SetWorkingDirectory(&HSTRING::from(client.parent().unwrap().as_os_str()))
                .unwrap();
            link.cast::<IPersistFile>()
                .unwrap()
                .Save(&HSTRING::from(pin.as_os_str()), true)
                .unwrap();
            repair_link(&root, &pin).unwrap();
            let read = open_link(&pin).map(|(_, link)| link);
            let written = std::fs::metadata(&pin).and_then(|metadata| metadata.modified());
            // A second pass finds nothing to change and leaves the file.
            repair_link(&root, &pin).unwrap();
            let unchanged = std::fs::metadata(&pin).and_then(|metadata| metadata.modified());
            if com {
                CoUninitialize();
            }
            (read, written.unwrap() == unchanged.unwrap())
        };
        // The temporary folder may be a short (8.3) name, as on CI (`RUNNER~1`).
        let root = long_path(&root);
        let _ = std::fs::remove_dir_all(&folder);
        let read = read.unwrap();
        assert!(same_path(&read.target, &root.join(LAUNCHER)), "{read:?}");
        assert!(same_path(&read.working_directory, &root));
        assert_eq!(read.id, "Compi.Compi");
        assert!(untouched, "a second pass rewrote the shortcut");
    }
}
