//! Read-only preview diagnosis for one folder.
//!
//! ```text
//! preview_diag.exe C:\Users\pnpcr\afm-test\preview
//! preview_diag.exe --write-guard C:\Users\pnpcr\afm-test\preview
//! preview_diag.exe --ffmpeg-dir C:\Users\pnpcr\afm-test\ffmpeg C:\Users\pnpcr\afm-test\preview
//! ```
//!
//! `--write-guard` prints the write path's nofollow judgment and does not
//! preview. It does not create, change, or delete anything.
//!
//! `--ffmpeg-dir` downloads the pinned FFmpeg into that directory, then
//! decodes video only with the executable there. The app data folder and a
//! binary beside this program are not used. The app's own default path is
//! unchanged when this flag is absent.
//!
//! Prints one line for the folder and one line for each child (files and
//! folders, not recursive). Each line is the body
//! [`ai_file_manager::preview::QuickLookPreview::load_entry`] chose, plus the
//! nofollow probe and, on Windows, `GetFileAttributesW` and the reparse tag.
//!
//! Without `--ffmpeg-dir`, nothing is written. A cloud placeholder may be
//! recalled when that same preview open reads the file bytes. `AIFM_DIAG_LOG`
//! is the app's log, not this example's.

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut write_guard = false;
    let mut ffmpeg_dir = None;
    let mut target = None;
    while let Some(arg) = args.next() {
        if arg == "--write-guard" {
            write_guard = true;
            continue;
        }
        if arg == "--ffmpeg-dir" {
            let Some(dir) = args.next() else {
                eprintln!(
                    "usage: preview_diag [--write-guard] [--ffmpeg-dir <dir>] <folder-or-file>"
                );
                std::process::exit(2);
            };
            ffmpeg_dir = Some(PathBuf::from(dir));
            continue;
        }
        target = Some(PathBuf::from(arg));
        break;
    }
    let Some(path) = target else {
        eprintln!("usage: preview_diag [--write-guard] [--ffmpeg-dir <dir>] <folder-or-file>");
        std::process::exit(2);
    };
    if let Some(dir) = ffmpeg_dir {
        if write_guard {
            eprintln!("--ffmpeg-dir downloads a file; it is not a write-guard check");
            std::process::exit(2);
        }
        match ai_file_manager::diag::install_ffmpeg(&dir) {
            Ok(line) => println!("{line}"),
            Err(err) => {
                eprintln!("ffmpeg {err}");
                std::process::exit(1);
            }
        }
    }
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
