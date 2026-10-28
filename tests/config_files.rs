//! How config.json and its backups are written on disk.

use ai_file_manager::config::AppConfig;
use ai_file_manager::secrets::{KeyStoreHandle, MemoryKeyStore};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::tempdir;

fn load(path: &Path) -> AppConfig {
    AppConfig::load_with_key_store(path, KeyStoreHandle(Arc::new(MemoryKeyStore::new())))
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn backups_are_readable_by_the_owner_only() {
    let dir = tempdir().unwrap();

    // The first backup of an unreadable config.
    let path = dir.path().join("config.json");
    fs::write(&path, b"{ broken").unwrap();
    load(&path);
    assert_eq!(mode(&dir.path().join("config.json.bak")), 0o600);

    // The backup taken before migrating version 0 settings.
    let path = dir.path().join("old.json");
    fs::write(
        &path,
        br#"{"ai": {"large_ai_provider": "OpenAiApi", "endpoint_url": "https://api.openai.com/v1", "api_key": "sk-0123456789abcdef"}}"#,
    )
    .unwrap();
    load(&path);
    assert_eq!(mode(&dir.path().join("old.json.v0.bak")), 0o600);
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn stale_temp_files_from_a_crashed_save_are_removed_on_load() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, b"{}").unwrap();
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    let make = |name: &str, old: bool| {
        let p = dir.path().join(name);
        let f = fs::File::create(&p).unwrap();
        if old {
            f.set_modified(two_hours_ago).unwrap();
        }
        p
    };
    let stale = make(".config.json.a1B2c3.tmp", true);
    let fresh = make(".config.json.d4E5f6.tmp", false);
    let other_file = make(".other.json.a1B2c3.tmp", true);
    let not_tmp = make(".config.json.a1B2c3.bak", true);
    let bare = make(".config.json..tmp", true);

    load(&path);
    assert!(!stale.exists(), "an old temp file of ours stays");
    assert!(fresh.exists(), "a temp file of a running save was removed");
    assert!(other_file.exists() && not_tmp.exists() && bare.exists());
}

#[cfg(unix)]
#[test]
fn read_only_folder_with_a_writable_config_is_written_in_place() {
    use ai_file_manager::config::write_file_atomically;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let folder = dir.path().join("cfg");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("config.json");
    fs::write(&path, b"{\"old\": true}").unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    if tempfile::tempfile_in(&folder).is_ok() {
        // Running as root: the folder is not really read-only.
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let result = write_file_atomically(&path, b"{\"new\": true}");
    let entries: Vec<_> = fs::read_dir(&folder).unwrap().collect();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"{\"new\": true}");
    assert_eq!(entries.len(), 1, "nothing else was created in the folder");

    // A read-only file in such a folder is still refused.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(write_file_atomically(&path, b"x").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{\"new\": true}");
}
