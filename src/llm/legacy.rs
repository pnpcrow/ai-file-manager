//! Finds model folders left by earlier versions of the app, so the user can be told
//! they are no longer used. Nothing here deletes or moves anything.
//!
//! Earlier versions kept model files in `models/` next to where the app ran (the
//! working folder or the folder of the program), and versions with the verified
//! download hub kept them in `<data folder>/ai-file-manager/models`. The installer
//! keeps its files in `blobs/` instead.

use std::fs;
use std::path::{Path, PathBuf};

/// A leftover folder and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyModels {
    pub dir: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

/// File extensions earlier versions downloaded or created.
const MODEL_EXTENSIONS: [&str; 4] = ["gguf", "n3m", "onnx", "part"];

/// Checks `<cwd>/models`, `<exe folder>/models` and `<data root>/models`. Only folders
/// that hold model files are returned; each folder is listed once (no recursion).
pub fn find_legacy_model_dirs(
    cwd: Option<&Path>,
    exe_dir: Option<&Path>,
    data_root: Option<&Path>,
) -> Vec<LegacyModels> {
    let mut out: Vec<LegacyModels> = Vec::new();
    for base in [cwd, exe_dir, data_root].into_iter().flatten() {
        let dir = base.join("models");
        let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if out.iter().any(|l| l.dir == canon) {
            continue;
        }
        if let Some(found) = scan(&canon) {
            out.push(found);
        }
    }
    out
}

fn scan(dir: &Path) -> Option<LegacyModels> {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let mut files = 0;
    let mut bytes = 0;
    for e in fs::read_dir(dir).ok()?.flatten() {
        let path = e.path();
        let is_model = path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| MODEL_EXTENSIONS.iter().any(|m| x.eq_ignore_ascii_case(m)));
        if !is_model {
            continue;
        }
        if let Ok(m) = fs::symlink_metadata(&path) {
            if m.is_file() {
                files += 1;
                bytes += m.len();
            }
        }
    }
    (files > 0).then(|| LegacyModels {
        dir: dir.to_path_buf(),
        files,
        bytes,
    })
}

/// The folders for this run of the app.
pub fn find_for_this_run(data_root: Option<&Path>) -> Vec<LegacyModels> {
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    find_legacy_model_dirs(cwd.as_deref(), exe_dir.as_deref(), data_root)
}

/// The notice shown for leftover folders, or `None` when there are none.
pub fn notice(found: &[LegacyModels], is_ko: bool) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let list: Vec<String> = found
        .iter()
        .map(|l| {
            format!(
                "{} ({} {}, {:.1} MB)",
                l.dir.display(),
                l.files,
                if is_ko { "개" } else { "files" },
                l.bytes as f64 / 1e6
            )
        })
        .collect();
    Some(if is_ko {
        format!(
            "ℹ 이전 버전이 쓰던 모델 폴더가 있습니다. 이 앱은 이제 그 파일을 쓰지 않습니다. 필요 없으면 직접 지워도 됩니다(앱은 지우지 않습니다): {}",
            list.join(", ")
        )
    } else {
        format!(
            "ℹ Model folders from an earlier version were found. The app no longer uses those files. You can delete them yourself if you do not need them (the app does not delete them): {}",
            list.join(", ")
        )
    })
}
