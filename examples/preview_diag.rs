//! Read-only preview diagnosis for one folder.
//!
//! ```text
//! preview_diag.exe C:\Users\pnpcr\afm-test\preview
//! preview_diag.exe --write-guard C:\Users\pnpcr\afm-test\preview
//! ```
//!
//! `--write-guard` prints the write path's nofollow judgment and does not
//! preview. It does not create, change, or delete anything.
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
    let mut args = std::env::args_os().skip(1);
    let mut write_guard = false;
    let mut target = None;
    for arg in args.by_ref() {
        if arg == "--write-guard" {
            write_guard = true;
            continue;
        }
        target = Some(PathBuf::from(arg));
        break;
    }
    let Some(path) = target else {
        eprintln!("usage: preview_diag [--write-guard] <folder-or-file>");
        std::process::exit(2);
    };
    let line = if write_guard {
        ai_file_manager::diag::report_write_guard(&path)
    } else {
        ai_file_manager::diag::report_line(&path)
    };
    println!("{line}");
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
        let line = if write_guard {
            ai_file_manager::diag::report_write_guard(&child)
        } else {
            ai_file_manager::diag::report_line(&child)
        };
        println!("{line}");
    }
}
