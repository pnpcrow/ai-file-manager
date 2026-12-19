//! Background free-space probes for the sidebar and the status bar.
//!
//! One path has at most one probe in flight. A finished answer is asked again
//! after a few seconds, and a failure can be asked again after that same wait.
//! The slot list is capped. The UI only [`try_recv`]s, so a slow network drive
//! or an empty optical disc never blocks a frame.

use crate::llm::disk::{self, Volume};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SLOT_CAP: usize = 8;
const REFRESH: Duration = Duration::from_secs(4);

struct Slot {
    path: PathBuf,
    rx: Option<std::sync::mpsc::Receiver<std::io::Result<Volume>>>,
    volume: Option<Volume>,
    failed: bool,
    asked: Instant,
}

#[derive(Default)]
pub struct SpaceWatch {
    slots: Vec<Slot>,
}

impl SpaceWatch {
    /// Asks for `path` when it is new, stale, or ready to retry after a failure.
    /// A path that already has a probe in flight is left alone.
    pub fn request(&mut self, path: &Path) {
        if let Some(index) = self.slots.iter().position(|slot| slot.path == path) {
            if self.slots[index].rx.is_some() {
                return;
            }
            let due = self.slots[index].asked.elapsed() >= REFRESH;
            let retry = self.slots[index].failed && due;
            let refresh = self.slots[index].volume.is_some() && due;
            if retry || refresh {
                self.arm(index);
            }
            return;
        }
        if self.slots.len() >= SLOT_CAP {
            let Some(idle) = self.slots.iter().position(|slot| slot.rx.is_none()) else {
                return;
            };
            self.slots.remove(idle);
        }
        self.slots.push(Slot {
            path: path.to_path_buf(),
            rx: None,
            volume: None,
            failed: false,
            asked: Instant::now(),
        });
        let index = self.slots.len() - 1;
        self.arm(index);
    }

    fn arm(&mut self, index: usize) {
        let probe = self.slots[index].path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("drive-space".into())
            .spawn(move || {
                let _ = tx.send(disk::volume_space(&probe));
            });
        let slot = &mut self.slots[index];
        slot.asked = Instant::now();
        slot.failed = spawned.is_err();
        slot.rx = spawned.is_ok().then_some(rx);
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
                    slot.failed = false;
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
            asked: Instant::now(),
        });
    }

    /// Test hook: pretend the last ask was `by` ago.
    #[cfg(test)]
    pub fn age(&mut self, path: &Path, by: Duration) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.path == path) {
            slot.asked = Instant::now() - by;
        }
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
        watch.request(dir.path());
        assert!(
            watch.slots[0].rx.is_none(),
            "a fresh answer is not probed again"
        );
    }

    #[test]
    fn a_failed_probe_is_asked_again_only_after_the_wait() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/slow");
        watch.hold(path.clone(), rx);
        drop(tx);
        watch.poll();
        assert!(watch.volume(&path).is_none());
        watch.request(&path);
        assert!(watch.slots[0].rx.is_none());
        watch.age(&path, REFRESH);
        watch.request(&path);
        assert!(watch.slots[0].rx.is_some());
        assert_eq!(watch.slots.len(), 1);
    }

    #[test]
    fn the_slot_list_stays_within_the_cap() {
        let mut watch = SpaceWatch::default();
        let mut dirs = Vec::new();
        for _ in 0..SLOT_CAP + 4 {
            dirs.push(tempfile::tempdir().unwrap());
        }
        for dir in &dirs {
            watch.request(dir.path());
        }
        assert!(watch.slots.len() <= SLOT_CAP, "{}", watch.slots.len());
    }
}
