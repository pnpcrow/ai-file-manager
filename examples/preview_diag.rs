//! Read-only preview diagnosis for one folder.
//!
//! ```text
//! preview_diag.exe C:\Users\pnpcr\afm-test\preview
//! ```
//!
//! Prints one line for the folder and one line for each child (files and
//! folders, not recursive). Each line is the body
//! [`ai_file_manager::preview::QuickLookPreview::load_entry`] chose, plus the
//! nofollow probe and, on Windows, `GetFileAttributesW` and the reparse tag.
//!
//! Nothing is written. A cloud placeholder may be recalled when that same
//! preview open reads the file bytes. `AIFM_DIAG_LOG` is the app's log, not
//! this example's.

use std::path::PathBuf;

fn main() {
    let Some(arg) = std::env::args_os().nth(1) else {
        eprintln!("usage: preview_diag <folder-or-file>");
        std::process::exit(2);
    };
    let path = PathBuf::from(arg);
    println!("{}", ai_file_manager::diag::report_line(&path));
    if !path.is_dir() {
        return;
    }
    let mut names = Vec::new();
    match std::fs::read_dir(&path) {
        Ok(entries) => {
            for entry in entries.flatten() {
                names.push(entry.path());
            }
        }
        Err(err) => {
            eprintln!(
                "read_dir {} raw={:?}: {err}",
                path.display(),
                err.raw_os_error()
            );
            std::process::exit(1);
        }
    }
    names.sort();
    for child in names {
        println!("{}", ai_file_manager::diag::report_line(&child));
    }
}
