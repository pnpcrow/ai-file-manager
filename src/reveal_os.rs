//! Open the selection in the desktop's file manager.
//!
//! Windows runs `explorer /select,<path>` for a file, which is Explorer's
//! "open file location", and opens a folder directly. Linux asks
//! `org.freedesktop.FileManager1` over the session bus. The path is the one
//! the user clicked. It is not canonicalised, so a link stays a link.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A file is shown selected in its parent. A folder is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    File,
    Folder,
}

/// The process that reveals `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub program: String,
    pub args: Vec<String>,
}

/// The command for this platform. `path` is copied into the arguments as given.
pub fn plan(path: &Path, target: Target) -> Plan {
    #[cfg(windows)]
    {
        windows_plan(path, target)
    }
    #[cfg(target_os = "macos")]
    {
        macos_plan(path, target)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux_plan(path, target)
    }
}

#[cfg(windows)]
fn windows_plan(path: &Path, target: Target) -> Plan {
    let text = path.to_string_lossy().to_string();
    match target {
        Target::File => Plan {
            program: "explorer.exe".into(),
            args: vec![format!("/select,{text}")],
        },
        Target::Folder => Plan {
            program: "explorer.exe".into(),
            args: vec![text],
        },
    }
}

#[cfg(target_os = "macos")]
fn macos_plan(path: &Path, target: Target) -> Plan {
    let text = path.display().to_string();
    match target {
        Target::File => Plan {
            program: "open".into(),
            args: vec!["-R".into(), text],
        },
        Target::Folder => Plan {
            program: "open".into(),
            args: vec![text],
        },
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_plan(path: &Path, target: Target) -> Plan {
    let uri = file_uri(path);
    let method = match target {
        Target::File => "org.freedesktop.FileManager1.ShowItems",
        Target::Folder => "org.freedesktop.FileManager1.ShowFolders",
    };
    Plan {
        program: "dbus-send".into(),
        args: vec![
            "--session".into(),
            "--dest=org.freedesktop.FileManager1".into(),
            "--type=method_call".into(),
            "/org/freedesktop/FileManager1".into(),
            method.into(),
            format!("array:string:{uri}"),
            "string:".into(),
        ],
    }
}

/// `file://` for `path`, percent-encoded, without resolving a link.
pub fn file_uri(path: &Path) -> String {
    let absolute;
    let path = if path.is_absolute() {
        path
    } else {
        absolute = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path);
        absolute.as_path()
    };
    if let Ok(url) = url::Url::from_file_path(path) {
        // dbus-send splits `array:string:` on commas, so a comma in the path
        // has to be percent-encoded even though the URL crate leaves it raw.
        return url.to_string().replace(',', "%2C");
    }
    let mut out = String::from("file://");
    for byte in path_bytes(path) {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// Start the file manager. Tests can capture the plan instead of launching it.
pub fn open(path: &Path, target: Target) -> Result<(), String> {
    let plan = plan(path, target);
    #[cfg(test)]
    {
        if CAPTURE.with(|flag| flag.get()) {
            LOG.with(|log| log.borrow_mut().push((plan, path.to_path_buf(), target)));
            return Ok(());
        }
    }
    spawn(&plan)
}

pub fn spawn(plan: &Plan) -> Result<(), String> {
    Command::new(&plan.program)
        .args(&plan.args)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
thread_local! {
    static CAPTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOG: std::cell::RefCell<Vec<(Plan, PathBuf, Target)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub fn capture(on: bool) {
    CAPTURE.with(|flag| flag.set(on));
    if on {
        LOG.with(|log| log.borrow_mut().clear());
    }
}

#[cfg(test)]
pub fn captured() -> Vec<(Plan, PathBuf, Target)> {
    LOG.with(|log| log.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_names_the_clicked_path_and_does_not_rewrite_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("inside.txt"), b"x").unwrap();
        let link = tmp.path().join("link");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).unwrap();
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(&real, &link).is_err() {
                crate::fs_safe::skip_link("directory symlink");
                return;
            }
        }
        let file = link.join("inside.txt");
        let file_plan = plan(&file, Target::File);
        let folder_plan = plan(&link, Target::Folder);
        let file_args = file_plan.args.join(" ");
        let folder_args = folder_plan.args.join(" ");
        assert!(
            file_args.contains("link") || file_args.contains("inside.txt"),
            "{file_args}"
        );
        assert!(
            !file_args.contains(&format!("{}", real.display())),
            "the link was resolved: {file_args}"
        );
        assert!(folder_args.contains("link"), "{folder_args}");
        #[cfg(windows)]
        {
            assert_eq!(file_plan.program, "explorer.exe");
            assert!(file_plan.args[0].starts_with("/select,"));
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assert_eq!(file_plan.program, "dbus-send");
            assert!(file_args.contains("ShowItems"), "{file_args}");
            assert!(folder_args.contains("ShowFolders"), "{folder_args}");
            assert!(file_args.contains("file://"), "{file_args}");
            assert!(
                !file_args.contains(','),
                "a comma would split the dbus array: {file_args}"
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(file_plan.program, "open");
            assert_eq!(file_plan.args[0], "-R");
            assert_eq!(folder_plan.program, "open");
            assert_eq!(folder_plan.args, vec![link.display().to_string()]);
        }
    }

    #[test]
    fn a_comma_in_the_path_is_percent_encoded_for_dbus() {
        let uri = file_uri(Path::new("/tmp/a,b/c"));
        assert!(uri.contains("%2C"), "{uri}");
        assert!(!uri.contains(','), "{uri}");
        #[cfg(target_os = "macos")]
        {
            let plan = plan(Path::new("/tmp/a"), Target::File);
            assert_eq!(plan.program, "open");
            assert_eq!(plan.args[0], "-R");
        }
    }

    #[test]
    fn open_records_the_plan_when_a_test_is_watching() {
        capture(true);
        let path = Path::new("/tmp/aifm-reveal");
        open(path, Target::Folder).unwrap();
        let got = captured();
        capture(false);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, path);
        assert_eq!(got[0].2, Target::Folder);
        assert_eq!(got[0].0.program, plan(path, Target::Folder).program);
    }
}
