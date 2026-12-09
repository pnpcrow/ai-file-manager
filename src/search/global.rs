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

use super::index::{self, global_hit_excluded, Hit};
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
#[derive(Debug, Clone, PartialEq, Default)]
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
    /// Indexes that could not be opened or searched. Not counted as empty.
    pub unread: usize,
    /// The search thread panicked. `finished` is set as well.
    pub panicked: bool,
}

/// Indexes under `search_root`. A directory that is not an index is skipped.
/// A hash-named symlink is not followed. A recorded folder that is gone is
/// counted in [`IndexCatalog::missing`] and is not opened. A folder that is a
/// directory link, or that sits under one, is left out of global search, and
/// so is a folder whose directory id no longer matches. A meta file that
/// cannot be read counts as unknown and is not deleted.
pub fn catalog(search_root: &Path) -> IndexCatalog {
    let mut out = IndexCatalog {
        known: Vec::new(),
        unknown: 0,
        missing: 0,
    };
    let Ok(rd) = fs::read_dir(search_root) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        // `is_dir` would follow a symlink into another directory.
        if index::linked_dir(&dir) || !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if !is_index_dir(&dir) {
            continue;
        }
        let Some(stored) = index::read_index_root(&dir) else {
            out.unknown += 1;
            continue;
        };
        if index::global_root_excluded(&stored.path) || index::dir_replaced(&stored.path, stored.id)
        {
            continue;
        }
        if stored.path.is_dir() {
            out.known.push(KnownIndex {
                dir,
                root: stored.path,
            });
        } else {
            out.missing += 1;
        }
    }
    out
}

fn is_index_dir(dir: &Path) -> bool {
    dir.join("files.json").is_file() || dir.join("fulltext").is_dir()
}

fn same_path(a: &Path, b: &Path) -> bool {
    merge_key(a) == merge_key(b)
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

/// What one index contributed. `Cancelled` stops the whole search.
enum ReadOne {
    Hits(Vec<Hit>),
    Failed,
    Cancelled,
}

/// Searches every known index except `current`, which is already represented
/// by `seed`. One index is open at a time: `slot` is held only while that
/// index is open. `cancel` is read before the open, after it, and during the
/// query. A failed open or search counts in [`GlobalView::unread`] and is not
/// an empty success. `publish` is called with the merged hits so far.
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
    // A link the user has open is searched by 「이 폴더」 only. Its engine
    // hits are not mixed into the global list, and the index is not opened.
    let current_ok = !index::global_root_excluded(current);
    let include_current = current_ok && (current.is_dir() || !seed.is_empty());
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
        hits: merge_lists(&lists, query.limit),
        unknown: found.unknown,
        missing: found.missing,
        ..GlobalView::default()
    };
    publish(&view);
    for index in &others {
        if cancel.load(Ordering::SeqCst) {
            return finish_cancelled(&mut view, &mut publish);
        }
        view.current = Some(index.root.clone());
        publish(&view);
        let read = {
            let _guard = slot.lock().unwrap_or_else(|p| p.into_inner());
            if cancel.load(Ordering::SeqCst) {
                ReadOne::Cancelled
            } else {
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
                        if cancel.load(Ordering::SeqCst) {
                            ReadOne::Cancelled
                        } else {
                            match ix.search_stopping(
                                &query.intent,
                                query.vector.as_deref(),
                                index::MERGE_POOL,
                                cancel,
                            ) {
                                Ok(Some(hits)) => ReadOne::Hits(hits),
                                Ok(None) => ReadOne::Cancelled,
                                Err(_) => ReadOne::Failed,
                            }
                        }
                    }
                    Err(_) => ReadOne::Failed,
                }
            }
        };
        match read {
            ReadOne::Cancelled => return finish_cancelled(&mut view, &mut publish),
            ReadOne::Failed => view.unread += 1,
            ReadOne::Hits(hits) => lists.push((index.root.clone(), hits)),
        }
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

fn finish_cancelled(view: &mut GlobalView, publish: &mut impl FnMut(&GlobalView)) -> GlobalView {
    view.cancelled = true;
    view.finished = true;
    view.current = None;
    publish(view);
    view.clone()
}

/// One row per file. A path outside its source, under a directory link, or
/// from a root that is itself a link is dropped. The same file from a parent
/// index and a child index is kept once: the source shown is the longer root,
/// and the score is the better of the two. The cut happens after that merge.
/// The key ignores Windows case and a `\\?\` prefix.
fn merge_lists(lists: &[(PathBuf, Vec<Hit>)], limit: usize) -> Vec<SourcedHit> {
    struct Best {
        hit: Hit,
        source: PathBuf,
        specificity: usize,
    }
    let mut best: BTreeMap<PathBuf, Best> = BTreeMap::new();
    for (source, hits) in lists {
        let specificity = merge_key(source).components().count();
        for hit in hits {
            if global_hit_excluded(source, &hit.path) {
                continue;
            }
            let key = merge_key(&hit.path);
            match best.get_mut(&key) {
                Some(kept) => {
                    kept.hit.by_words |= hit.by_words;
                    kept.hit.by_meaning |= hit.by_meaning;
                    if hit.score > kept.hit.score {
                        kept.hit.score = hit.score;
                    }
                    if specificity > kept.specificity {
                        kept.source = source.clone();
                        kept.hit.path = hit.path.clone();
                        kept.specificity = specificity;
                    }
                }
                None => {
                    best.insert(
                        key,
                        Best {
                            hit: hit.clone(),
                            source: source.clone(),
                            specificity,
                        },
                    );
                }
            }
        }
    }
    let mut rows: Vec<Best> = best.into_values().collect();
    rows.sort_by(|a, b| {
        b.hit
            .score
            .total_cmp(&a.hit.score)
            .then_with(|| merge_key(&a.hit.path).cmp(&merge_key(&b.hit.path)))
    });
    rows.truncate(limit);
    rows.into_iter()
        .map(|b| SourcedHit {
            hit: b.hit,
            source: b.source,
        })
        .collect()
}

/// A path key that treats `C:\Foo` and `\\?\c:\foo` as the same file.
fn merge_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(normalize_win_path(&path.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Strips a verbatim `\\?\` prefix and folds case. Separators become `\`.
#[cfg(any(windows, test))]
fn normalize_win_path(raw: &str) -> String {
    let unprefixed = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    };
    unprefixed.replace('/', "\\").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{merge_lists, normalize_win_path};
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
                score: 1.0,
            },
            Hit {
                path: plain.clone(),
                by_words: true,
                by_meaning: false,
                score: 1.0,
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

    fn symlink_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("directory symlink in tempdir");
        #[cfg(windows)]
        {
            let made = std::os::windows::fs::symlink_dir(target, link).is_ok();
            if !made {
                let script = format!("mklink /J \"{}\" \"{}\"", link.display(), target.display());
                let status = std::process::Command::new("cmd")
                    .args(["/C", &script])
                    .status();
                assert!(
                    status.is_ok_and(|s| s.success()),
                    "cannot create a directory symlink or junction"
                );
            }
        }
    }

    /// (a) A folder that was a directory link when the user opened it is not
    /// in the global catalog or its results. 「이 폴더」 still finds the file.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_folder_opened_as_a_link_is_absent_from_global_search() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a.txt"), "linkmarker").unwrap();
        let link = tmp.path().join("link");
        symlink_dir(&real, &link);
        let search = tmp.path().join("search");
        index_tree(&search, &link);
        let found = catalog(&search);
        assert!(found.known.is_empty(), "a link root was listed: {found:?}");
        assert_eq!(found.unknown, 0);
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("linkmarker"),
            &AtomicBool::new(false),
        );
        assert!(view.hits.is_empty(), "a link root was searched: {view:?}");
        assert_eq!(view.opened, 0);
        let ix = FolderIndex::open_read(&link, &index::folder_dir(&search, &link), None, None, 0)
            .unwrap();
        assert_eq!(
            ix.search(&query("linkmarker").intent, None, 10)
                .unwrap()
                .len(),
            1,
            "this folder dropped a link the user opened"
        );
    }

    /// (b) An index whose path goes through a directory link is left out too.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn an_index_opened_under_a_link_is_absent_from_global_search() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(real.join("sub")).unwrap();
        fs::write(real.join("sub").join("a.txt"), "undermarker").unwrap();
        let link = tmp.path().join("link");
        symlink_dir(&real, &link);
        let search = tmp.path().join("search");
        index_tree(&search, &link.join("sub"));
        assert!(
            catalog(&search).known.is_empty(),
            "a folder under a link was listed"
        );
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("undermarker"),
            &AtomicBool::new(false),
        );
        assert!(view.hits.is_empty(), "{view:?}");
        assert_eq!(view.opened, 0);
    }

    /// (c) Hits from the open engine are not mixed in when that folder is a link.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_seed_from_a_link_root_is_not_mixed_into_global_results() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a.txt"), "seedmarker").unwrap();
        let link = tmp.path().join("link");
        symlink_dir(&real, &link);
        let search = tmp.path().join("search");
        index_tree(&search, &link);
        let ix = FolderIndex::open_read(&link, &index::folder_dir(&search, &link), None, None, 0)
            .unwrap();
        let seed = ix.search(&query("seedmarker").intent, None, 10).unwrap();
        assert_eq!(seed.len(), 1, "the open folder had no hit to seed");
        let view = run(
            &search,
            &link,
            &seed,
            &query("seedmarker"),
            &AtomicBool::new(false),
        );
        assert!(
            view.hits.is_empty(),
            "seed from a link root was kept: {view:?}"
        );
        assert_eq!(view.opened, 0);
    }

    /// Indexed as a real folder, then replaced by a directory link. The old
    /// hits are not returned and the link target is not read.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_folder_replaced_by_a_link_is_absent_from_global_search() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "wasreal").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        fs::remove_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("a.txt"), "wasreal").unwrap();
        symlink_dir(&outside, &root);
        assert!(index::global_root_excluded(&root));
        assert!(catalog(&search).known.is_empty());
        let ix = FolderIndex::open_read(&root, &index::folder_dir(&search, &root), None, None, 0)
            .unwrap();
        let seed = ix.search(&query("wasreal").intent, None, 10).unwrap();
        assert!(!seed.is_empty(), "the old index lost the file");
        let view = run(
            &search,
            &root,
            &seed,
            &query("wasreal"),
            &AtomicBool::new(false),
        );
        assert!(
            view.hits.is_empty(),
            "the replaced folder was searched: {view:?}"
        );
        assert_eq!(view.opened, 0);
    }

    /// A directory created again at the same path is skipped until that folder
    /// is opened, which records the new id.
    #[test]
    fn a_recreated_folder_is_left_out_until_it_is_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "oldmarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        let dir = index::folder_dir(&search, &root);
        let saved = index::read_index_root(&dir).unwrap().id.expect("id");
        fs::remove_dir_all(&root).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("b.txt"), "newmarker").unwrap();
        let now = index::dir_id(&root).unwrap();
        // A filesystem may reuse the inode immediately. The catalog skips a
        // stored id that is not the directory's id now, which is what a
        // recreated folder is when the id does change.
        if now == saved {
            let mut meta: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join("root.json")).unwrap()).unwrap();
            meta["id"]["ino"] = serde_json::json!(saved.ino.wrapping_add(1));
            fs::write(dir.join("root.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        }
        assert!(index::dir_replaced(
            &root,
            index::read_index_root(&dir).unwrap().id
        ));
        assert!(catalog(&search).known.is_empty(), "the old id was trusted");
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let stale = run(
            &search,
            &elsewhere,
            &[],
            &query("oldmarker"),
            &AtomicBool::new(false),
        );
        assert!(stale.hits.is_empty(), "stale hits were returned: {stale:?}");
        let dir = index::folder_dir(&search, &root);
        let mut ix = FolderIndex::open(&root, &dir, None).unwrap();
        let changes = ix.scan();
        for rel in changes.removed.iter().chain(&changes.changed) {
            ix.update(rel).unwrap();
        }
        ix.commit().unwrap();
        drop(ix);
        assert_eq!(catalog(&search).known.len(), 1);
        let fresh = run(
            &search,
            &elsewhere,
            &[],
            &query("newmarker"),
            &AtomicBool::new(false),
        );
        assert_eq!(fresh.hits.len(), 1, "{fresh:?}");
        let old = run(
            &search,
            &elsewhere,
            &[],
            &query("oldmarker"),
            &AtomicBool::new(false),
        );
        assert!(old.hits.is_empty(), "the old file was still a hit");
    }

    /// No directory id yet: the index is searched. The link check still applies.
    #[test]
    fn an_index_without_a_directory_id_is_still_searched() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "idmarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        let dir = index::folder_dir(&search, &root);
        let v1 = serde_json::json!({
            "version": 1,
            "encoded": hex::encode(root.as_os_str().as_encoded_bytes()),
        });
        fs::write(dir.join("root.json"), serde_json::to_vec(&v1).unwrap()).unwrap();
        assert!(index::read_index_root(&dir).unwrap().id.is_none());
        assert_eq!(catalog(&search).known.len(), 1);
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("idmarker"),
            &AtomicBool::new(false),
        );
        assert_eq!(view.hits.len(), 1, "{view:?}");
    }

    /// The hash directory is a symlink. Catalog does not follow it.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_symlinked_index_directory_is_not_in_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "hidemarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        let dir = index::folder_dir(&search, &root);
        let moved = tmp.path().join("moved");
        fs::rename(&dir, &moved).unwrap();
        symlink_dir(&moved, &dir);
        assert!(catalog(&search).known.is_empty());
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("hidemarker"),
            &AtomicBool::new(false),
        );
        assert!(view.hits.is_empty(), "{view:?}");
        assert_eq!(view.opened, 0);
    }

    /// A broken word index is a failure, not an empty result.
    #[test]
    fn an_unreadable_index_is_counted_and_not_an_empty_success() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "brokenmarker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        let dir = index::folder_dir(&search, &root);
        fs::remove_dir_all(dir.join("fulltext")).unwrap();
        assert_eq!(catalog(&search).known.len(), 1);
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("brokenmarker"),
            &AtomicBool::new(false),
        );
        assert_eq!(view.unread, 1, "{view:?}");
        assert!(view.hits.is_empty());
        assert!(view.finished);
        assert!(!view.cancelled);
        assert_eq!(view.opened, 0);
    }

    #[test]
    fn a_cancel_before_the_first_open_reads_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.txt"), "marker").unwrap();
        let search = tmp.path().join("search");
        index_tree(&search, &root);
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let view = run(
            &search,
            &elsewhere,
            &[],
            &query("marker"),
            &AtomicBool::new(true),
        );
        assert!(view.cancelled);
        assert!(view.finished);
        assert_eq!(view.opened, 0);
        assert_eq!(view.unread, 0);
    }

    #[test]
    fn merged_hits_keep_the_higher_score_and_are_cut_after() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        let child = parent.join("sub");
        fs::create_dir_all(&child).unwrap();
        let file = child.join("b.txt");
        fs::write(&file, "x").unwrap();
        let low = parent.join("low.txt");
        let high = parent.join("high.txt");
        fs::write(&low, "x").unwrap();
        fs::write(&high, "x").unwrap();
        let hit = |path: PathBuf, score: f64| Hit {
            path,
            by_words: true,
            by_meaning: false,
            score,
        };
        let once = merge_lists(
            &[
                (parent.clone(), vec![hit(file.clone(), 0.2)]),
                (child.clone(), vec![hit(file.clone(), 0.05)]),
            ],
            10,
        );
        assert_eq!(once.len(), 1, "the file was returned twice: {once:?}");
        assert_eq!(once[0].source, child);
        assert_eq!(once[0].hit.score, 0.2);
        let cut = merge_lists(
            &[(
                parent.clone(),
                vec![hit(low.clone(), 0.01), hit(high.clone(), 0.9)],
            )],
            1,
        );
        assert_eq!(cut.len(), 1);
        assert_eq!(cut[0].hit.path, high);
    }

    #[test]
    fn a_path_outside_its_source_is_dropped_from_the_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        fs::create_dir(&root).unwrap();
        let inside = root.join("keep.txt");
        fs::write(&inside, "x").unwrap();
        let lists = [(
            root.clone(),
            vec![
                Hit {
                    path: tmp.path().join("outside.txt"),
                    by_words: true,
                    by_meaning: false,
                    score: 5.0,
                },
                Hit {
                    path: root.join("..").join("nope.txt"),
                    by_words: true,
                    by_meaning: false,
                    score: 5.0,
                },
                Hit {
                    path: inside.clone(),
                    by_words: true,
                    by_meaning: false,
                    score: 0.1,
                },
            ],
        )];
        let got = merge_lists(&lists, 10);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].hit.path, inside);
    }

    #[test]
    fn verbatim_and_case_collapse_on_the_merge_key() {
        assert_eq!(
            normalize_win_path(r"\\?\C:\Foo\Bar"),
            normalize_win_path(r"c:\foo\bar")
        );
        assert_eq!(
            normalize_win_path(r"\\?\UNC\Server\Share\A"),
            normalize_win_path(r"\\server\share\a")
        );
        assert_eq!(normalize_win_path(r"C:/Foo"), normalize_win_path(r"c:\foo"));
    }
}
