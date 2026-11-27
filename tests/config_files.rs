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
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    load(&path);
    assert_eq!(mode(&dir.path().join("old.json.v0.bak")), 0o600);
    // The key moved to the key store, so the config keeps its mode.
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("sk-0123456789abcdef"));
    assert_eq!(mode(&path), 0o644);

    // A plaintext key still in the file keeps it owner-only.
    let path = dir.path().join("pending.json");
    fs::write(
        &path,
        br#"{"ai": {"large_ai_provider": "OpenAiApi", "endpoint_url": "https://api.openai.com/v1", "api_key": "sk-0123456789abcdef"}}"#,
    )
    .unwrap();
    AppConfig::load_with_key_store(&path, KeyStoreHandle(Arc::new(MemoryKeyStore::failing())));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("sk-0123456789abcdef"));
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
    use ai_file_manager::config::write_file_atomically_with_recovery_dir;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let folder = dir.path().join("cfg");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("config.json");
    fs::write(&path, b"{\"old\": true}").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    if tempfile::tempfile_in(&folder).is_ok() {
        // Running as root: the folder is not really read-only.
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let recovery = dir.path().join("recovery");
    let write = |data: &[u8]| write_file_atomically_with_recovery_dir(&path, data, Some(&recovery));
    let result = write(b"{\"new\": true}");
    let entries: Vec<_> = fs::read_dir(&folder).unwrap().collect();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"{\"new\": true}");
    assert_eq!(entries.len(), 1, "nothing else was created in the folder");
    assert_eq!(mode(&path), 0o644, "group write is removed, the rest kept");
    assert_eq!(
        fs::read_dir(&recovery).unwrap().count(),
        0,
        "backup left behind"
    );

    // A read-only file in such a folder is still refused.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(write(b"x").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{\"new\": true}");
}

#[cfg(unix)]
#[test]
fn stale_temp_files_next_to_a_symlinked_config_target_are_removed() {
    let dir = tempdir().unwrap();
    let real_dir = dir.path().join("dotfiles");
    fs::create_dir(&real_dir).unwrap();
    let real = real_dir.join("aifm.json");
    fs::write(&real, b"{}").unwrap();
    let link = dir.path().join("config.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let stale = real_dir.join(".aifm.json.x1Y2z3.tmp");
    fs::File::create(&stale)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(2 * 60 * 60))
        .unwrap();
    load(&link);
    assert!(!stale.exists());
    assert!(real.exists() && link.exists());
}

#[cfg(unix)]
#[test]
fn existing_backups_are_made_owner_only_on_load() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, b"{}").unwrap();
    let names = [
        "config.json.bak",
        "config.json.1700000000.bak",
        "config.json.v0.bak",
    ];
    for name in names {
        let p = dir.path().join(name);
        fs::write(&p, b"{}").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let other = dir.path().join("notes.bak");
    fs::write(&other, b"x").unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o644)).unwrap();

    load(&path);
    for name in names {
        assert_eq!(mode(&dir.path().join(name)), 0o600, "{}", name);
    }
    assert_eq!(mode(&other), 0o644, "an unrelated file was changed");
}

#[cfg(unix)]
#[test]
fn saving_keeps_the_config_mode_without_group_or_other_write() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let cfg = AppConfig::default();

    cfg.save_to(&path).unwrap();
    assert_eq!(mode(&path), 0o600, "a new config is owner-only");

    for (before, after) in [(0o640, 0o640), (0o666, 0o644), (0o604, 0o604)] {
        fs::set_permissions(&path, fs::Permissions::from_mode(before)).unwrap();
        cfg.save_to(&path).unwrap();
        assert_eq!(mode(&path), after, "{:o}", before);
    }

    // Through a symlink the target keeps its mode and the link stays a link.
    let real = dir.path().join("real.json");
    fs::write(&real, b"{}").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o660)).unwrap();
    let link = dir.path().join("linked.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    cfg.save_to(&link).unwrap();
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(mode(&real), 0o640);
}

#[test]
fn a_leftover_in_place_backup_is_reported_with_the_key_notice_after_load() {
    use ai_file_manager::config::in_place_backup_path;

    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    // A version 0 file whose key cannot be moved: the key notice is shown too.
    fs::write(
        &path,
        br#"{"ai": {"large_ai_provider": "OpenAiApi", "endpoint_url": "https://api.openai.com/v1", "api_key": "sk-0123456789abcdef"}}"#,
    )
    .unwrap();
    let data = dir.path().join("data");
    let recovery = data.join("recovery");
    fs::create_dir_all(&recovery).unwrap();
    let backup = in_place_backup_path(&path, &recovery);
    fs::write(&backup, b"{}").unwrap();
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    let make = |name: &str, old: bool| {
        let p = recovery.join(name);
        let f = fs::File::create(&p).unwrap();
        if old {
            f.set_modified(two_hours_ago).unwrap();
        }
        p
    };
    let stale = make(".inplace.a1B2c3.tmp", true);
    let fresh = make(".inplace.d4E5f6.tmp", false);
    let other = make("notes.tmp", true);

    let cfg = AppConfig::load_with(
        &path,
        KeyStoreHandle(Arc::new(MemoryKeyStore::failing())),
        Some(data.clone()),
    );
    assert_eq!(cfg.in_place_backup_left.as_deref(), Some(backup.as_path()));
    let recovery_notice = cfg
        .in_place_backup_notice(ai_file_manager::config::Language::English)
        .unwrap();
    let key_notice = cfg
        .ai
        .key_notice(ai_file_manager::config::Language::English)
        .unwrap();
    let both = cfg
        .startup_notice(ai_file_manager::config::Language::English)
        .unwrap();
    assert!(
        both.contains(&recovery_notice) && both.contains(&key_notice),
        "{}",
        both
    );
    assert!(!stale.exists(), "an old in-place temp file stays");
    assert!(fresh.exists() && other.exists() && backup.exists());

    // Without a data folder nothing is looked up.
    let cfg = load(&path);
    assert_eq!(cfg.in_place_backup_left, None);
}

#[cfg(unix)]
#[test]
fn a_backup_name_linking_to_a_foreign_file_does_not_change_that_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, b"{}").unwrap();
    let foreign = dir.path().join("someone-elses.txt");
    fs::write(&foreign, b"x").unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o644)).unwrap();
    let link = dir.path().join("config.json.x.bak");
    std::os::unix::fs::symlink(&foreign, &link).unwrap();

    load(&path);
    assert_eq!(mode(&foreign), 0o644);
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}
