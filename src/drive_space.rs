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
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const EXPIRED_RETRY: Duration = Duration::from_secs(60);

struct Slot {
    path: PathBuf,
    rx: Option<std::sync::mpsc::Receiver<(u64, std::io::Result<Volume>)>>,
    volume: Option<Volume>,
    failed: bool,
    expired: bool,
    asked: Instant,
    generation: u64,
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
            let wait = if self.slots[index].expired {
                EXPIRED_RETRY
            } else {
                REFRESH
            };
            let due = self.slots[index].asked.elapsed() >= wait;
            let retry = self.slots[index].failed && due;
            let refresh = self.slots[index].volume.is_some() && due;
            if retry || refresh {
                self.arm(index);
            }
            return;
        }
        if self.slots.len() >= SLOT_CAP {
            // An in-flight receiver stays. Dropping it would let the same path
            // start a second blocked thread while the first is still running.
            let idle = self
                .slots
                .iter()
                .position(|slot| slot.rx.is_none() && !slot.failed)
                .or_else(|| self.slots.iter().position(|slot| slot.rx.is_none()));
            let Some(idle) = idle else {
                return;
            };
            self.slots.remove(idle);
        }
        self.slots.push(Slot {
            path: path.to_path_buf(),
            rx: None,
            volume: None,
            failed: false,
            expired: false,
            asked: Instant::now(),
            generation: 0,
        });
        let index = self.slots.len() - 1;
        self.arm(index);
    }

    fn arm(&mut self, index: usize) {
        let probe = self.slots[index].path.clone();
        let generation = self.slots[index].generation.wrapping_add(1);
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("drive-space".into())
            .spawn(move || {
                let _ = tx.send((generation, disk::volume_space(&probe)));
            });
        let slot = &mut self.slots[index];
        slot.asked = Instant::now();
        slot.failed = spawned.is_err();
        slot.expired = false;
        slot.generation = generation;
        slot.rx = spawned.is_ok().then_some(rx);
    }

    /// Applies whatever the workers have finished. Does not wait.
    pub fn poll(&mut self) {
        for slot in &mut self.slots {
            let Some(rx) = slot.rx.as_ref() else {
                continue;
            };
            match rx.try_recv() {
                Ok((generation, Ok(volume))) if generation == slot.generation => {
                    slot.volume = Some(volume);
                    slot.failed = false;
                    slot.expired = false;
                    slot.rx = None;
                }
                Ok((generation, Err(_))) if generation == slot.generation => {
                    slot.failed = true;
                    // A late error after a timeout must not keep the stale volume.
                    slot.expired = false;
                    slot.rx = None;
                }
                Ok(_) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if slot.asked.elapsed() >= PROBE_TIMEOUT {
                        // Keep the last volume and the in-flight receiver. A
                        // retry must not start a second thread while this one
                        // is still blocked in the kernel.
                        slot.expired = true;
                        slot.asked = Instant::now();
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    slot.failed = true;
                    // Same as a late error: the timeout hold ends with the channel.
                    slot.expired = false;
                    slot.rx = None;
                }
            }
        }
    }

    pub fn waiting(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.rx.is_some() && !slot.failed && !slot.expired)
    }

    pub fn volume(&self, path: &Path) -> Option<Volume> {
        self.slots.iter().find_map(|slot| {
            if slot.path != path {
                return None;
            }
            // A timed-out probe keeps the last answer. A hard failure clears it.
            if slot.failed && !slot.expired {
                return None;
            }
            slot.volume
        })
    }

    /// Test hook: a receiver that is not ready yet.
    #[cfg(test)]
    pub fn hold(
        &mut self,
        path: PathBuf,
        rx: std::sync::mpsc::Receiver<(u64, std::io::Result<Volume>)>,
    ) {
        self.slots.push(Slot {
            path,
            rx: Some(rx),
            volume: None,
            failed: false,
            expired: false,
            asked: Instant::now(),
            generation: 1,
        });
    }

    /// Test hook: keep a sender so a late answer can still be delivered.
    #[cfg(test)]
    pub fn hold_with_sender(
        &mut self,
        path: PathBuf,
    ) -> std::sync::mpsc::Sender<(u64, std::io::Result<Volume>)> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.hold(path, rx);
        tx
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
        let _ = &tx;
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
        let (tx, rx) = std::sync::mpsc::channel::<(u64, std::io::Result<Volume>)>();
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

    #[test]
    fn an_expired_probe_frees_its_slot() {
        let mut watch = SpaceWatch::default();
        let mut held = Vec::new();
        for i in 0..SLOT_CAP {
            let path = PathBuf::from(format!("/hung-{i}"));
            held.push(watch.hold_with_sender(path));
        }
        for i in 0..SLOT_CAP {
            watch.age(Path::new(&format!("/hung-{i}")), PROBE_TIMEOUT);
        }
        watch.poll();
        assert!(!watch.waiting());
        assert!(
            watch.slots.iter().all(|slot| slot.rx.is_some()),
            "an expired probe dropped its in-flight receiver"
        );
        let dir = tempfile::tempdir().unwrap();
        watch.request(dir.path());
        assert!(
            watch.slots.iter().all(|slot| slot.path != dir.path()),
            "a new path took a slot whose probe was still running"
        );
        assert_eq!(watch.slots.len(), SLOT_CAP);
        drop(held);
        watch.poll();
        watch.request(dir.path());
        assert!(
            watch.slots.iter().any(|slot| slot.path == dir.path()),
            "a new path was not probed after the hung slots finished"
        );
        let started = Instant::now();
        while watch.volume(dir.path()).is_none() && started.elapsed() < Duration::from_secs(2) {
            watch.poll();
        }
        assert!(watch.volume(dir.path()).is_some());
    }

    #[test]
    fn a_full_watch_does_not_start_a_second_probe_for_a_hung_path() {
        let mut watch = SpaceWatch::default();
        let mut held = Vec::new();
        for i in 0..SLOT_CAP {
            let path = PathBuf::from(format!("/hung-cap-{i}"));
            held.push(watch.hold_with_sender(path));
        }
        for i in 0..SLOT_CAP {
            watch.age(Path::new(&format!("/hung-cap-{i}")), PROBE_TIMEOUT);
        }
        watch.poll();
        let generations: Vec<u64> = watch.slots.iter().map(|slot| slot.generation).collect();
        watch.request(Path::new("/hung-cap-0"));
        watch.request(Path::new("/other-while-full"));
        assert_eq!(watch.slots.len(), SLOT_CAP);
        assert_eq!(
            watch
                .slots
                .iter()
                .map(|slot| slot.generation)
                .collect::<Vec<_>>(),
            generations
        );
        assert!(watch.slots.iter().all(|slot| slot.rx.is_some()));
        assert!(watch
            .slots
            .iter()
            .all(|slot| slot.path != Path::new("/other-while-full")));
        drop(held);
    }

    #[test]
    fn a_hard_failure_clears_the_previous_free_space() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/failed");
        let tx = watch.hold_with_sender(path.clone());
        let volume = Volume {
            total: 200,
            free: 80,
        };
        tx.send((1, Ok(volume))).unwrap();
        watch.poll();
        assert_eq!(watch.volume(&path), Some(volume));
        let (held, rx) = std::sync::mpsc::channel();
        let slot = watch
            .slots
            .iter_mut()
            .find(|slot| slot.path == path)
            .unwrap();
        slot.rx = Some(rx);
        slot.generation = 2;
        slot.failed = false;
        slot.expired = false;
        held.send((2, Err(std::io::Error::other("gone")))).unwrap();
        watch.poll();
        assert!(watch.slots[0].failed);
        assert_eq!(
            watch.volume(&path),
            None,
            "a hard failure kept the previous free space"
        );
    }

    #[test]
    fn a_late_answer_from_an_expired_probe_is_kept() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/late");
        let tx = watch.hold_with_sender(path.clone());
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        assert!(watch.slots[0].expired);
        assert!(watch.slots[0].rx.is_some());
        let volume = Volume {
            total: 100,
            free: 40,
        };
        let _ = tx.send((1, Ok(volume)));
        watch.poll();
        assert_eq!(watch.volume(&path), Some(volume));
    }

    #[test]
    fn expired_paths_are_retried_only_after_the_retry_wait() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/hung");
        let tx = watch.hold_with_sender(path.clone());
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        watch.request(&path);
        assert!(
            watch.slots[0].rx.is_some(),
            "expired path started a second probe while the first was still running"
        );
        drop(tx);
        watch.poll();
        watch.age(&path, EXPIRED_RETRY);
        watch.request(&path);
        assert!(watch.slots[0].rx.is_some());
    }

    #[test]
    fn a_timeout_keeps_the_previous_free_space() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/stale");
        let tx = watch.hold_with_sender(path.clone());
        let volume = Volume {
            total: 200,
            free: 80,
        };
        tx.send((1, Ok(volume))).unwrap();
        watch.poll();
        assert_eq!(watch.volume(&path), Some(volume));
        let (held, rx) = std::sync::mpsc::channel();
        let slot = watch
            .slots
            .iter_mut()
            .find(|slot| slot.path == path)
            .unwrap();
        slot.rx = Some(rx);
        slot.asked = Instant::now();
        slot.expired = false;
        slot.failed = false;
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        assert_eq!(
            watch.volume(&path),
            Some(volume),
            "timeout cleared the previous free space"
        );
        let _ = held;
    }

    #[test]
    fn a_late_failure_after_timeout_clears_the_stale_volume() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/late-fail");
        let tx = watch.hold_with_sender(path.clone());
        let volume = Volume {
            total: 200,
            free: 80,
        };
        tx.send((1, Ok(volume))).unwrap();
        watch.poll();
        assert_eq!(watch.volume(&path), Some(volume));
        let (held, rx) = std::sync::mpsc::channel();
        let slot = watch
            .slots
            .iter_mut()
            .find(|slot| slot.path == path)
            .unwrap();
        slot.rx = Some(rx);
        slot.generation = 2;
        slot.failed = false;
        slot.expired = false;
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        assert!(watch.slots[0].expired);
        assert_eq!(watch.volume(&path), Some(volume));
        held.send((2, Err(std::io::Error::other("gone")))).unwrap();
        watch.poll();
        assert!(watch.slots[0].failed);
        assert!(!watch.slots[0].expired);
        assert_eq!(
            watch.volume(&path),
            None,
            "a late failure after timeout kept the stale free space"
        );
    }

    #[test]
    fn a_late_disconnect_after_timeout_clears_the_stale_volume() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/late-drop");
        let tx = watch.hold_with_sender(path.clone());
        let volume = Volume {
            total: 200,
            free: 80,
        };
        tx.send((1, Ok(volume))).unwrap();
        watch.poll();
        assert_eq!(watch.volume(&path), Some(volume));
        let (held, rx) = std::sync::mpsc::channel();
        let slot = watch
            .slots
            .iter_mut()
            .find(|slot| slot.path == path)
            .unwrap();
        slot.rx = Some(rx);
        slot.generation = 2;
        slot.failed = false;
        slot.expired = false;
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        assert!(watch.slots[0].expired);
        drop(held);
        watch.poll();
        assert!(watch.slots[0].failed);
        assert!(!watch.slots[0].expired);
        assert_eq!(
            watch.volume(&path),
            None,
            "a late disconnect after timeout kept the stale free space"
        );
    }

    #[test]
    fn a_hung_path_does_not_start_a_second_probe() {
        let mut watch = SpaceWatch::default();
        let path = PathBuf::from("/hung-once");
        let _tx = watch.hold_with_sender(path.clone());
        watch.age(&path, PROBE_TIMEOUT);
        watch.poll();
        let generation = watch.slots[0].generation;
        watch.age(&path, EXPIRED_RETRY);
        watch.request(&path);
        assert_eq!(watch.slots.len(), 1);
        assert_eq!(watch.slots[0].generation, generation);
        assert!(watch.slots[0].rx.is_some());
    }
}
