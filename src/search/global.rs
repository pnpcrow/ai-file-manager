//! A search across every indexed folder whose path is known.
//!
//! Each folder has its own index. Opening all of them as engines would pass
//! [`super::engine`]’s cap and keep a writer lock on each. This opens one
//! index at a time, read only, searches it, and drops it. The folder that is
//! already open is not opened again: its hits are passed in.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::index::{self, reaches_through_link, Hit};
use super::query::SearchIntent;
use super::tokenize::Morph;

/// One index whose folder path is stored and still a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownIndex {
    pub dir: PathBuf,
    pub root: PathBuf,
}

/// What [`catalog`] found under a search directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCatalog {
    pub known: Vec<KnownIndex>,
    /// Indexes with no usable path. Opening that folder records it.
    pub unknown: usize,
    /// A path was stored, and that folder is no longer a directory.
    pub missing: usize,
}

/// What to ask each index. `vector` is the question vector for `model_key`.
pub struct ReadQuery {
    pub intent: SearchIntent,
    pub vector: Option<Vec<f32>>,
    pub model_key: Option<String>,
    pub dim: usize,
    pub morph: Option<Morph>,
    pub limit: usize,
}

/// A hit and the indexed folder it was read from.
#[derive(Debug, Clone, PartialEq)]
pub struct SourcedHit {
    pub hit: Hit,
    pub source: PathBuf,
}

/// Progress of one global search. `hits` is what has been merged so far.
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalView {
    pub done: usize,
    pub total: usize,
    pub current: Option<PathBuf>,
    pub finished: bool,
    pub cancelled: bool,
    pub hits: Vec<SourcedHit>,
    pub unknown: usize,
    pub missing: usize,
    /// Indexes opened read-only. The current folder's engine is not one of these.
    pub opened: usize,
}

/// Indexes under `search_root`. A directory that is not an index is skipped.
/// A recorded folder that is gone is counted in [`IndexCatalog::missing`] and
/// is not opened. A meta file that cannot be read counts as unknown and is
/// not deleted.
pub fn catalog(search_root: &Path) -> IndexCatalog {
    let mut out = IndexCatalog {
        known: Vec::new(),
        unknown: 0,
        missing: 0,
    };
    let Ok(rd) = fs::read_dir(search_root) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        if !is_index_dir(&dir) {
            continue;
        }
        match index::read_index_root(&dir) {
            None => out.unknown += 1,
            Some(root) if root.is_dir() => out.known.push(KnownIndex { dir, root }),
            Some(_) => out.missing += 1,
        }
    }
    out
}

fn is_index_dir(dir: &Path) -> bool {
    dir.join("files.json").is_file() || dir.join("fulltext").is_dir()
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

/// The inputs of [`search_catalog`], apart from the progress callbacks.
#[derive(Copy, Clone)]
pub struct CatalogJob<'a> {
    pub search_root: &'a Path,
    pub current: &'a Path,
    pub seed: &'a [Hit],
    pub query: &'a ReadQuery,
    pub cancel: &'a AtomicBool,
    pub slot: &'a Mutex<()>,
}

/// Searches every known index except `current`, which is already represented
/// by `seed`. One index is open at a time: `slot` is held from the open through
/// `on_open` and the search, then released. `cancel` is read between indexes.
/// `publish` is called with the merged hits so far, including before the first
/// extra index and after a cancel.
pub fn search_catalog(
    job: &CatalogJob<'_>,
    mut publish: impl FnMut(&GlobalView),
    mut on_open: impl FnMut(),
) -> GlobalView {
    let CatalogJob {
        search_root,
        current,
        seed,
        query,
        cancel,
        slot,
    } = *job;
    let found = catalog(search_root);
    let others: Vec<KnownIndex> = found
        .known
        .into_iter()
        .filter(|k| !same_path(&k.root, current))
        .collect();
    let include_current = current.is_dir() || !seed.is_empty();
    let total = others.len() + usize::from(include_current);
    let mut lists: Vec<(PathBuf, Vec<Hit>)> = Vec::new();
    let mut done = 0;
    if include_current {
        lists.push((current.to_path_buf(), seed.to_vec()));
        done = 1;
    }
    let mut view = GlobalView {
        done,
        total,
        current: None,
        finished: false,
        cancelled: false,
        hits: merge_lists(&lists, query.limit),
        unknown: found.unknown,
        missing: found.missing,
        opened: 0,
    };
    publish(&view);
    for index in &others {
        if cancel.load(Ordering::SeqCst) {
            view.cancelled = true;
            view.finished = true;
            view.current = None;
            publish(&view);
            return view;
        }
        view.current = Some(index.root.clone());
        publish(&view);
        let hits = {
            let _guard = slot.lock().unwrap_or_else(|p| p.into_inner());
            if cancel.load(Ordering::SeqCst) {
                None
            } else {
                Some(
                    match index::FolderIndex::open_read(
                        &index.root,
                        &index.dir,
                        query.morph.clone(),
                        query.model_key.as_deref(),
                        query.dim,
                    ) {
                        Ok(ix) => {
                            view.opened += 1;
                            on_open();
                            ix.search(&query.intent, query.vector.as_deref(), query.limit)
                                .unwrap_or_default()
                        }
                        Err(_) => Vec::new(),
                    },
                )
            }
        };
        let Some(hits) = hits else {
            view.cancelled = true;
            view.finished = true;
            view.current = None;
            publish(&view);
            return view;
        };
        lists.push((index.root.clone(), hits));
        done += 1;
        view.done = done;
        view.hits = merge_lists(&lists, query.limit);
        publish(&view);
    }
    view.finished = true;
    view.current = None;
    view.hits = merge_lists(&lists, query.limit);
    publish(&view);
    view
}

/// One row per path. A path under a directory link of its source is dropped.
/// The same path from a parent index and a child index is kept once: the
/// source shown is the longer root, and the rank is the better of the two.
fn merge_lists(lists: &[(PathBuf, Vec<Hit>)], limit: usize) -> Vec<SourcedHit> {
    struct Best {
        hit: Hit,
        source: PathBuf,
        rank: usize,
        specificity: usize,
    }
    let mut best: BTreeMap<PathBuf, Best> = BTreeMap::new();
    for (source, hits) in lists {
        let specificity = source.components().count();
        for (rank, hit) in hits.iter().enumerate() {
            if reaches_through_link(source, &hit.path) {
                continue;
            }
            match best.get_mut(&hit.path) {
                Some(kept) => {
                    kept.hit.by_words |= hit.by_words;
                    kept.hit.by_meaning |= hit.by_meaning;
                    if rank < kept.rank {
                        kept.rank = rank;
                    }
                    if specificity > kept.specificity {
                        kept.source = source.clone();
                        kept.specificity = specificity;
                    }
                }
                None => {
                    best.insert(
                        hit.path.clone(),
                        Best {
                            hit: hit.clone(),
                            source: source.clone(),
                            rank,
                            specificity,
                        },
                    );
                }
            }
        }
    }
    let mut rows: Vec<Best> = best.into_values().collect();
    rows.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| a.hit.path.cmp(&b.hit.path))
    });
    rows.truncate(limit);
    rows.into_iter()
        .map(|b| SourcedHit {
            hit: b.hit,
            source: b.source,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::index::FolderIndex;
    use crate::search::query::parse;
    use jiff::civil::Date;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn day() -> Date {
        Date::new(2026, 12, 9).unwrap()
    }

    fn index_tree(search: &Path, root: &Path) {
        let dir = index::folder_dir(search, root);
        let mut ix = FolderIndex::open(root, &dir, None).unwrap();
        let changes = ix.scan();
        for rel in changes.removed.iter().chain(&changes.changed) {
            ix.update(rel).unwrap();
        }
        ix.commit().unwrap();
    }

    fn query(words: &str) -> ReadQuery {
        ReadQuery {
            intent: parse(words, day()),
            vector: None,
            model_key: None,
            dim: 0,
            morph: None,
            limit: 50,
        }
    }

    fn run(
        search: &Path,
        current: &Path,
        seed: &[Hit],
        q: &ReadQuery,
        cancel: &AtomicBool,
    ) -> GlobalView {
        let slot = Mutex::new(());
        search_catalog(
            &CatalogJob {
                search_root: search,
                current,
                seed,
                query: q,
                cancel,
                slot: &slot,
            },
            |_| {},
            || {},
        )
    }

    /// Parent and child are both indexed. A file that lives in both indexes is
    /// one result, labelled with the child folder.
    #[test]
    fn overlapping_indexes_are_merged_once() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        let child = parent.join("sub");
        fs::create_dir_all(&child).unwrap();
        fs::write(parent.join("a.txt"), "alphaunique").unwrap();
        fs::write(child.join("b.txt"), "betaunique sharedword").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &parent);
        index_tree(&search, &child);
        let parent_ix =
            FolderIndex::open_read(&parent, &index::folder_dir(&search, &parent), None, None, 0)
                .unwrap();
        let seed = parent_ix
            .search(&query("sharedword").intent, None, 50)
            .unwrap();
        assert_eq!(seed.len(), 1, "the parent index did not find the file");
        let view = run(
            &search,
            &parent,
            &seed,
            &query("sharedword"),
            &AtomicBool::new(false),
        );
        assert!(!view.cancelled);
        assert!(view.finished);
        assert_eq!(view.unknown, 0);
        assert_eq!(view.missing, 0);
        assert_eq!(view.hits.len(), 1, "the file was returned twice: {view:?}");
        assert_eq!(view.hits[0].hit.path, child.join("b.txt"));
        assert_eq!(view.hits[0].source, child);
        let alpha = run(
            &search,
            &parent,
            &[],
            &query("alphaunique"),
            &AtomicBool::new(false),
        );
        // The parent engine's seed is empty here, so the parent index is not
        // opened (it is the current folder). alphaunique lives only there.
        assert!(alpha.hits.is_empty(), "the current folder was opened again");
        let seeded = parent_ix
            .search(&query("alphaunique").intent, None, 50)
            .unwrap();
        let alpha = run(
            &search,
            &parent,
            &seeded,
            &query("alphaunique"),
            &AtomicBool::new(false),
        );
        assert_eq!(alpha.hits.len(), 1);
        assert_eq!(alpha.hits[0].source, parent);
    }

    /// A recorded folder that is gone is skipped. The other index is searched.
    #[test]
    fn a_missing_folder_is_left_out_of_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("kept");
        let gone = tmp.path().join("gone");
        fs::create_dir_all(&kept).unwrap();
        fs::create_dir_all(&gone).unwrap();
        fs::write(kept.join("a.txt"), "keptmarker").unwrap();
        fs::write(gone.join("b.txt"), "gonemarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &kept);
        index_tree(&search, &gone);
        fs::remove_dir_all(&gone).unwrap();
        let found = catalog(&search);
        assert_eq!(found.missing, 1);
        assert_eq!(found.unknown, 0);
        assert_eq!(found.known.len(), 1);
        assert_eq!(found.known[0].root, kept);
        let view = run(
            &search,
            &kept,
            &[],
            &query("gonemarker"),
            &AtomicBool::new(false),
        );
        assert!(view.hits.is_empty());
        assert_eq!(view.missing, 1);
        assert!(view.finished);
    }

    /// An index with no path file is counted and not opened.
    #[test]
    fn an_index_with_no_path_is_unknown_and_not_searched() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("docs");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.txt"), "secretmarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &folder);
        let dir = index::folder_dir(&search, &folder);
        fs::remove_file(dir.join("root.json")).unwrap();
        let found = catalog(&search);
        assert_eq!(found.unknown, 1);
        assert!(found.known.is_empty());
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("secretmarker"),
            &AtomicBool::new(false),
        );
        assert!(view.hits.is_empty(), "an unknown index was searched");
        assert_eq!(view.unknown, 1);
        assert!(dir.join("files.json").is_file(), "the index was deleted");
    }

    /// Cancel between indexes leaves the rest unopened.
    #[test]
    fn a_cancelled_search_does_not_open_the_next_index() {
        let tmp = tempfile::tempdir().unwrap();
        let search = tmp.path().join("search");
        let current = tmp.path().join("current");
        fs::create_dir(&current).unwrap();
        for name in ["one", "two", "three"] {
            let root = tmp.path().join(name);
            fs::create_dir(&root).unwrap();
            fs::write(root.join("a.txt"), format!("{name}marker")).unwrap();
            index_tree(&search, &root);
        }
        let cancel = AtomicBool::new(false);
        let opened = AtomicUsize::new(0);
        let slot = Mutex::new(());
        let q = query("marker");
        let view = search_catalog(
            &CatalogJob {
                search_root: &search,
                current: &current,
                seed: &[],
                query: &q,
                cancel: &cancel,
                slot: &slot,
            },
            |_| {},
            || {
                if opened.fetch_add(1, Ordering::SeqCst) == 0 {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
        );
        assert!(view.cancelled);
        assert!(view.finished);
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        assert_eq!(view.opened, 1);
        assert!(view.hits.len() <= 1);
    }

    /// Two searches share one open index. The slot is what enforces that.
    #[test]
    fn read_only_searches_share_one_open_index() {
        let tmp = tempfile::tempdir().unwrap();
        let search = tmp.path().join("search");
        let current = tmp.path().join("current");
        fs::create_dir(&current).unwrap();
        for name in ["one", "two"] {
            let root = tmp.path().join(name);
            fs::create_dir(&root).unwrap();
            fs::write(root.join("a.txt"), "marker").unwrap();
            index_tree(&search, &root);
        }
        let slot = Mutex::new(());
        let live = AtomicUsize::new(0);
        let max = AtomicUsize::new(0);
        let cancel = AtomicBool::new(false);
        let q = query("marker");
        let search_one = |slot: &Mutex<()>| {
            search_catalog(
                &CatalogJob {
                    search_root: &search,
                    current: &current,
                    seed: &[],
                    query: &q,
                    cancel: &cancel,
                    slot,
                },
                |_| {},
                || {
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(40));
                    live.fetch_sub(1, Ordering::SeqCst);
                },
            )
        };
        std::thread::scope(|s| {
            s.spawn(|| search_one(&slot));
            s.spawn(|| search_one(&slot));
        });
        assert_eq!(
            max.load(Ordering::SeqCst),
            1,
            "two indexes were open at once"
        );
    }

    /// A result path whose parent is a directory link is not merged in.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_hit_under_a_directory_link_is_left_out_of_the_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "secretmarker").unwrap();
        fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(&outside, root.join("link"))
                .expect("directory symlink in tempdir");
        }
        assert!(index::linked_dir(&root.join("link")));
        let linked = root.join("link").join("secret.txt");
        let plain = root.join("keep.txt");
        fs::write(&plain, "keepmarker").unwrap();
        let seed = vec![
            Hit {
                path: linked,
                by_words: true,
                by_meaning: false,
            },
            Hit {
                path: plain.clone(),
                by_words: true,
                by_meaning: false,
            },
        ];
        let search = tmp.path().join("search");
        fs::create_dir(&search).unwrap();
        let view = run(
            &search,
            &root,
            &seed,
            &query("marker"),
            &AtomicBool::new(false),
        );
        assert_eq!(view.hits.len(), 1, "the link path was kept: {view:?}");
        assert_eq!(view.hits[0].hit.path, plain);
        assert_eq!(view.hits[0].source, root);
    }
}
