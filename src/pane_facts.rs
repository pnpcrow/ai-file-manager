//! Facts the docked pane shows beside the selected file.
//!
//! Folder totals, photo rows and the rule classification each run on a worker.
//! Changing the selection drops the previous job, including a result that arrives
//! afterwards. Nothing here classifies with an AI or moves a file.

use crate::config::Language;
use crate::exif_info::{self, PhotoInfo};
use crate::folder_scan::{self, Tally};
use crate::fs_engine::FileEntry;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

enum Class {
    Empty,
    Pending,
    None,
    Hit { folder: String, reason: String },
}

struct ClassJob {
    gen: u64,
    rx: Receiver<Option<(String, String)>>,
}

/// One selection's folder totals, photo rows and rule class.
#[derive(Default)]
pub struct PaneFacts {
    path: Option<PathBuf>,
    gen: u64,
    folder: Option<folder_scan::Job>,
    tally: Option<Tally>,
    scanning: bool,
    photo_job: Option<(u64, exif_info::Job)>,
    photo: Option<PhotoInfo>,
    class_job: Option<ClassJob>,
    class: Class,
}

impl Default for Class {
    fn default() -> Self {
        Self::Empty
    }
}

impl PaneFacts {
    /// Starts the workers for `entry`. A stored proposal is shown as-is and no
    /// rule worker is started for it. `None` cancels the previous work.
    pub fn sync(
        &mut self,
        entry: Option<&FileEntry>,
        lang: Language,
        stored: Option<(String, String)>,
    ) {
        let path = entry.map(|entry| entry.path.clone());
        if path == self.path {
            return;
        }
        self.cancel();
        self.path = path;
        self.gen = self.gen.wrapping_add(1);
        self.tally = None;
        self.scanning = false;
        self.photo = None;
        self.class = Class::Empty;
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir && entry.category != crate::fs_engine::FileCategory::ParentDir {
            self.folder = Some(folder_scan::begin(entry.path.clone()));
            self.scanning = true;
        }
        if wants_photo(entry) {
            self.photo_job = Some((self.gen, exif_info::begin(entry.path.clone())));
        }
        if entry.is_dir {
            return;
        }
        if let Some((folder, reason)) = stored {
            self.class = Class::Hit { folder, reason };
            return;
        }
        let gen = self.gen;
        let owned = entry.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("pane-class".into())
            .spawn(move || {
                let _ = tx.send(crate::ai_needle3::rule_preview(&owned, lang));
            });
        if spawned.is_err() {
            self.class = Class::None;
            return;
        }
        self.class = Class::Pending;
        self.class_job = Some(ClassJob { gen, rx });
    }

    /// Applies finished workers. A result from an older selection is dropped.
    pub fn poll(&mut self) {
        let mut next: Option<(Tally, bool)> = None;
        let mut done = false;
        if let Some(job) = self.folder.as_ref() {
            while let Ok(msg) = job.rx.try_recv() {
                match msg {
                    folder_scan::Msg::Started(_) => {}
                    folder_scan::Msg::Progress(tally) => next = Some((tally, true)),
                    folder_scan::Msg::Done(tally) => {
                        next = Some((tally, false));
                        done = true;
                        break;
                    }
                }
            }
        }
        if let Some((tally, scanning)) = next {
            self.tally = Some(tally);
            self.scanning = scanning;
        }
        if done {
            self.folder = None;
        }
        let photo_stale = self
            .photo_job
            .as_ref()
            .is_some_and(|(gen, _)| *gen != self.gen);
        let photo_ready = if photo_stale {
            None
        } else {
            self.photo_job
                .as_ref()
                .and_then(|(_, job)| job.rx.try_recv().ok())
        };
        if photo_stale || photo_ready.is_some() {
            self.photo_job = None;
        }
        if let Some(info) = photo_ready {
            self.photo = info;
        }
        let class_stale = self
            .class_job
            .as_ref()
            .is_some_and(|job| job.gen != self.gen);
        let class_ready = if class_stale {
            None
        } else {
            self.class_job
                .as_ref()
                .and_then(|job| job.rx.try_recv().ok())
        };
        if class_stale || class_ready.is_some() {
            self.class_job = None;
        }
        if let Some(hit) = class_ready {
            self.class = match hit {
                Some((folder, reason)) => Class::Hit { folder, reason },
                None => Class::None,
            };
        }
    }

    pub fn scanning(&self) -> bool {
        self.scanning
    }

    pub fn tally(&self) -> Option<&Tally> {
        self.tally.as_ref()
    }

    pub fn photo(&self) -> Option<&PhotoInfo> {
        self.photo.as_ref()
    }

    /// `Ok` is a folder and the rule that matched. `Err(())` is no matching rule.
    /// `None` means the answer is not ready, or this selection is a folder.
    pub fn class(&self) -> Option<Result<(&str, &str), ()>> {
        match &self.class {
            Class::Hit { folder, reason } => Some(Ok((folder, reason))),
            Class::None => Some(Err(())),
            Class::Empty | Class::Pending => None,
        }
    }

    fn cancel(&mut self) {
        if let Some(job) = self.folder.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.photo_job = None;
        self.class_job = None;
    }
}

fn wants_photo(entry: &FileEntry) -> bool {
    matches!(
        entry.extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "jfif" | "heic" | "heif" | "tif" | "tiff"
    )
}

/// The path this selection is about. Tests use it to see that a switch stuck.
#[cfg(test)]
fn selected(facts: &PaneFacts) -> Option<&std::path::Path> {
    facts.path.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_engine::{FileCategory, FileEntry};
    use std::path::PathBuf;

    fn file(path: &str) -> FileEntry {
        let path = PathBuf::from(path);
        FileEntry {
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            extension: path
                .extension()
                .map(|ext| ext.to_string_lossy().into_owned())
                .unwrap_or_default(),
            category: FileCategory::from_path(&path, false),
            path,
            is_dir: false,
            is_hidden: false,
            is_readonly: false,
            size: 4,
            modified: None,
            modified_str: "-".into(),
        }
    }

    #[test]
    fn a_rule_names_its_folder_and_a_miss_says_none() {
        let hit = crate::ai_needle3::rule_preview(&file("/in/invoice.pdf"), Language::Korean)
            .expect("invoice matches a rule");
        assert!(hit.0.contains("Finance"), "{}", hit.0);
        assert!(hit.1.contains("invoice"), "{}", hit.1);
        assert!(crate::ai_needle3::rule_preview(&file("/in/zzz.bin"), Language::Korean).is_none());
    }

    #[test]
    fn a_late_result_is_dropped_and_the_file_is_not_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let invoice = tmp.path().join("invoice.pdf");
        let other = tmp.path().join("zzz.bin");
        std::fs::write(&invoice, b"same-bytes").unwrap();
        std::fs::write(&other, b"other-bytes").unwrap();
        let before = std::fs::read(&invoice).unwrap();
        let mut facts = PaneFacts::default();
        let first = FileEntry::from_path(invoice.clone()).unwrap();
        facts.sync(Some(&first), Language::Korean, None);
        let second = FileEntry::from_path(other).unwrap();
        facts.sync(Some(&second), Language::Korean, None);
        let mut saw = false;
        for _ in 0..50 {
            facts.poll();
            if facts.class().is_some() {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(saw, "the second file's class did not arrive");
        assert!(facts.class().unwrap().is_err(), "the invoice result stuck");
        assert_eq!(selected(&facts), Some(second.path.as_path()));
        assert_eq!(std::fs::read(&invoice).unwrap(), before);
    }

    #[test]
    fn a_stored_proposal_is_shown_without_a_worker() {
        let mut facts = PaneFacts::default();
        let entry = file("/in/notes.txt");
        facts.sync(
            Some(&entry),
            Language::Korean,
            Some(("Kept/Folder".into(), "저장된 근거".into())),
        );
        match facts.class() {
            Some(Ok((folder, reason))) => {
                assert_eq!(folder, "Kept/Folder");
                assert_eq!(reason, "저장된 근거");
            }
            other => panic!("stored class missing: {other:?}"),
        }
        assert!(facts.class_job.is_none());
    }
}
