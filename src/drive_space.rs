//! Background free-space probes for the sidebar and the status bar.
//!
//! Each path is asked at most once. The UI only [`try_recv`]s, so a slow
//! network drive or an empty optical disc never blocks a frame. A failure
//! hides that path's bar and leaves the drive row itself in place.

use crate::llm::disk::{self, Volume};
use std::path::{Path, PathBuf};

struct Slot {
    path: PathBuf,
    rx: Option<std::sync::mpsc::Receiver<std::io::Result<Volume>>>,
    volume: Option<Volume>,
    failed: bool,
}

#[derive(Default)]
pub struct SpaceWatch {
    slots: Vec<Slot>,
}

impl SpaceWatch {
    /// Asks for `path` if this watch has not asked yet.
    pub fn request(&mut self, path: &Path) {
        if self.slots.iter().any(|slot| slot.path == path) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let probe = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("drive-space".into())
            .spawn(move || {
                let _ = tx.send(disk::volume_space(&probe));
            });
        self.slots.push(Slot {
            path: path.to_path_buf(),
            rx: spawned.is_ok().then_some(rx),
            volume: None,
            failed: spawned.is_err(),
        });
    }

    /// Applies whatever the workers have finished. Does not wait.
    pub fn poll(&mut self) {
        for slot in &mut self.slots {
            let Some(rx) = slot.rx.as_ref() else {
                continue;
            };
            match rx.try_recv() {
                Ok(Ok(volume)) => {
                    slot.volume = Some(volume);
                    slot.rx = None;
                }
                Ok(Err(_)) => {
                    slot.failed = true;
                    slot.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    slot.failed = true;
                    slot.rx = None;
                }
            }
        }
    }

    pub fn waiting(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.rx.is_some() && !slot.failed)
    }

    pub fn volume(&self, path: &Path) -> Option<Volume> {
        self.slots.iter().find_map(|slot| {
            (slot.path == path && !slot.failed)
                .then_some(slot.volume)
                .flatten()
        })
    }

    /// Test hook: a receiver that is not ready yet.
    #[cfg(test)]
    pub fn hold(&mut self, path: PathBuf, rx: std::sync::mpsc::Receiver<std::io::Result<Volume>>) {
        self.slots.push(Slot {
            path,
            rx: Some(rx),
            volume: None,
            failed: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn poll_uses_try_recv_and_does_not_block() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watch = SpaceWatch::default();
        watch.hold(PathBuf::from("/slow"), rx);
        let started = Instant::now();
        watch.poll();
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(watch.volume(Path::new("/slow")).is_none());
        drop(tx);
        watch.poll();
        assert!(watch.volume(Path::new("/slow")).is_none());
    }

    #[test]
    fn a_second_request_does_not_start_another_probe() {
        let mut watch = SpaceWatch::default();
        let dir = tempfile::tempdir().unwrap();
        watch.request(dir.path());
        watch.request(dir.path());
        assert_eq!(watch.slots.len(), 1);
        let started = Instant::now();
        while watch.volume(dir.path()).is_none() && started.elapsed() < Duration::from_secs(2) {
            watch.poll();
        }
        let volume = watch.volume(dir.path()).expect("space");
        assert!(volume.total > 0);
        assert!(disk::used_fraction(volume.total, volume.free) <= 1.0);
    }
}
