//! With classification off, "Organize" gives exactly the plan it gave before AI
//! classification existed: `fixtures/organize_off.txt` was written by this test on
//! main at 70b603d (`AIFM_WRITE_FIXTURE=1`).

use ai_file_manager::ai_needle3::{Needle3Engine, OrganizeStrategy};
use ai_file_manager::ai_runtime::builtin_organize_templates;
use ai_file_manager::fs_engine::{FileCategory, FileEntry};
use std::fmt::Write;
use std::path::{Path, PathBuf};

const NAMES: &[&str] = &[
    "Screenshot 2026-10-01.png",
    "스크린샷_캡처.jpg",
    "IMG_0001.HEIC",
    "DSC_1234.jpg",
    "사진 모음.png",
    "invoice_2026_Q3.pdf",
    "영수증-스타벅스.jpg",
    "세금계산서.xlsx",
    "견적서 v2.docx",
    "계약서_최종.hwp",
    "report final.pptx",
    "회의록 10월.md",
    "기획안 draft.txt",
    "setup_v1.2.exe",
    "installer.msi",
    "patch.zip",
    "backup-2026.tar.gz",
    "db_dump.sql",
    "archive.7z",
    "main.rs",
    "index.html",
    "styles.css",
    "notes.txt",
    "song.mp3",
    "movie.mkv",
    "paper.pdf",
    "data.csv",
    "README",
    "proj-alpha_spec.docx",
    "proj-alpha_logo.png",
    "naïve café menu.pdf",
    "UPPER CASE REPORT.PDF",
    "mixed 한글 English 2026.jpeg",
    "font.ttf",
    "tool.dll",
];

fn entries(dir: &Path) -> Vec<FileEntry> {
    let mut v = vec![FileEntry {
        name: "..".into(),
        path: dir.parent().unwrap().to_path_buf(),
        extension: String::new(),
        category: FileCategory::ParentDir,
        is_dir: true,
        is_hidden: false,
        is_readonly: false,
        size: 0,
        modified: None,
        modified_str: String::new(),
    }];
    v.push(FileEntry {
        name: "subfolder".into(),
        path: dir.join("subfolder"),
        extension: String::new(),
        category: FileCategory::Directory,
        is_dir: true,
        is_hidden: false,
        is_readonly: false,
        size: 0,
        modified: None,
        modified_str: "2026-09-01 08:00".into(),
    });
    for (i, name) in NAMES.iter().enumerate() {
        let path = dir.join(name);
        v.push(FileEntry {
            name: name.to_string(),
            extension: path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_string(),
            category: FileCategory::from_path(&path, false),
            path,
            is_dir: false,
            is_hidden: false,
            is_readonly: false,
            size: 1000 * i as u64,
            modified: None,
            modified_str: format!("2026-{:02}-15 10:00", 1 + i % 12),
        });
    }
    v
}

/// `path` under `dir` with `/` on every OS.
fn relative(dir: &Path, path: &Path) -> String {
    let rel = path
        .strip_prefix(dir)
        .expect("the target is under the folder");
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

fn dump() -> String {
    let dir = PathBuf::from("/data/inbox");
    let entries = entries(&dir);
    let mut out = String::new();
    let mut engine = Needle3Engine::default();
    let runs: Vec<(OrganizeStrategy, usize)> = (0..builtin_organize_templates().len())
        .map(|i| (OrganizeStrategy::TemplateRules, i))
        .chain([
            (OrganizeStrategy::ByFileCategory, 0),
            (OrganizeStrategy::ByModifiedYearMonth, 0),
            (OrganizeStrategy::ByProjectPrefix, 0),
        ])
        .collect();
    for (strategy, tpl) in runs {
        for is_ko in [true, false] {
            engine.organize_strategy = strategy;
            engine.active_organize_template_idx = tpl;
            let lang = if is_ko {
                ai_file_manager::config::Language::Korean
            } else {
                ai_file_manager::config::Language::English
            };
            engine.generate_organize_plan(&dir, &entries, lang);
            writeln!(out, "## {:?} {} ko={}", strategy, tpl, is_ko).unwrap();
            for p in &engine.organize_proposals {
                writeln!(
                    out,
                    "{} | {} | {} | {:.4} | {} | {}",
                    p.file_name,
                    p.target_subfolder,
                    relative(&dir, &p.target_path),
                    p.confidence,
                    p.reason,
                    p.selected
                )
                .unwrap();
            }
        }
    }
    out
}

#[test]
fn the_plan_with_classification_off_is_the_plan_of_main() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/organize_off.txt");
    let got = dump();
    if std::env::var_os("AIFM_WRITE_FIXTURE").is_some() {
        std::fs::write(&path, &got).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap();
    assert_eq!(got, want);
}
