//! Embedding vectors of one folder for one model, in a file of the app's own format,
//! searched exactly by comparing the question with every vector (no approximate
//! index, no database).
//!
//! File layout (all integers little-endian):
//!
//! ```text
//! magic      8 bytes  "AIFMVEC\0"
//! version    u32      FORMAT_VERSION
//! dim        u32      vector length
//! count      u64      number of records
//! model_len  u16      length of the model id
//! model      bytes    model id, UTF-8
//! records    count ×  { path_len u32, path bytes (UTF-8), chunk u32, dim × f32 }
//! checksum   32 bytes SHA-256 of everything before it
//! ```
//!
//! A file is written to a temporary file in the same folder, flushed to disk and then
//! renamed over the old one, so a crash leaves either the old or the new file. A file
//! with a wrong magic, version, model, dimension, length or checksum is reported as
//! damaged; the caller drops it and embeds the files again.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"AIFMVEC\0";
pub const FORMAT_VERSION: u32 = 1;
/// Longest vector accepted (Qwen3-Embedding goes up to 1024, larger models to 4096).
pub const MAX_DIM: usize = 8192;
/// Most vectors kept per folder and model (about 80 MB at 1024 dimensions).
pub const MAX_VECTORS: usize = 20_000;
const MAX_MODEL_ID: usize = 256;
const MAX_PATH_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: String,
    pub chunk: u32,
    /// Unit length.
    pub vector: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoadError {
    Missing,
    /// Made for another model or vector length: not an error, just not usable.
    OtherModel,
    Damaged(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct VectorFile {
    model_id: String,
    dim: usize,
    entries: Vec<Entry>,
}

/// `v` scaled to unit length; `None` for a zero, infinite or NaN vector.
pub fn normalized(mut v: Vec<f32>) -> Option<Vec<f32>> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    v.iter_mut().for_each(|x| *x /= norm);
    Some(v)
}

/// File name for a model's vectors: a readable part and a hash of the full id, so two
/// ids never share a file.
pub fn file_name(model_id: &str) -> String {
    let readable: String = model_id
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .take(48)
        .collect();
    let hash = hex::encode(&Sha256::digest(model_id.as_bytes())[..6]);
    format!("{readable}-{hash}.vec")
}

impl VectorFile {
    pub fn new(model_id: &str, dim: usize) -> Result<VectorFile, String> {
        if dim == 0 || dim > MAX_DIM {
            return Err(format!("vector length {dim} is not supported"));
        }
        if model_id.is_empty() || model_id.len() > MAX_MODEL_ID {
            return Err("bad model id".into());
        }
        Ok(VectorFile {
            model_id: model_id.to_string(),
            dim,
            entries: Vec::new(),
        })
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }
    pub fn dim(&self) -> usize {
        self.dim
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The paths that have vectors.
    pub fn paths(&self) -> BTreeSet<&str> {
        self.entries.iter().map(|e| e.path.as_str()).collect()
    }

    /// Puts `vectors` (one per chunk, in order) in place of `path`'s old ones.
    /// Returns how many were kept: vectors of the wrong length or with no direction
    /// are dropped, and nothing is added past [`MAX_VECTORS`].
    pub fn replace(&mut self, path: &str, vectors: Vec<Vec<f32>>) -> usize {
        self.remove(path);
        let room = MAX_VECTORS.saturating_sub(self.entries.len());
        let mut kept = 0;
        for (chunk, v) in vectors.into_iter().enumerate() {
            if kept == room {
                break;
            }
            if v.len() != self.dim {
                continue;
            }
            if let Some(vector) = normalized(v) {
                self.entries.push(Entry {
                    path: path.to_string(),
                    chunk: chunk as u32,
                    vector,
                });
                kept += 1;
            }
        }
        kept
    }

    pub fn remove(&mut self, path: &str) {
        self.entries.retain(|e| e.path != path);
    }

    pub fn retain_paths(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.entries.retain(|e| keep(&e.path));
    }

    /// The closest files to `query` by cosine similarity, comparing with every vector;
    /// a file scores as its best chunk. At most `limit`, best first.
    pub fn search(&self, query: &[f32], limit: usize) -> Vec<(String, f32)> {
        if query.len() != self.dim || limit == 0 {
            return Vec::new();
        }
        let Some(q) = normalized(query.to_vec()) else {
            return Vec::new();
        };
        let mut best: std::collections::HashMap<&str, f32> = std::collections::HashMap::new();
        for e in &self.entries {
            let s: f32 = e.vector.iter().zip(&q).map(|(a, b)| a * b).sum();
            let slot = best.entry(e.path.as_str()).or_insert(f32::MIN);
            if s > *slot {
                *slot = s;
            }
        }
        let mut out: Vec<(String, f32)> =
            best.into_iter().map(|(p, s)| (p.to_string(), s)).collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        out
    }

    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(64 + self.entries.len() * (self.dim * 4 + 64));
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        b.extend_from_slice(&(self.dim as u32).to_le_bytes());
        b.extend_from_slice(&(self.entries.len() as u64).to_le_bytes());
        b.extend_from_slice(&(self.model_id.len() as u16).to_le_bytes());
        b.extend_from_slice(self.model_id.as_bytes());
        for e in &self.entries {
            b.extend_from_slice(&(e.path.len() as u32).to_le_bytes());
            b.extend_from_slice(e.path.as_bytes());
            b.extend_from_slice(&e.chunk.to_le_bytes());
            for x in &e.vector {
                b.extend_from_slice(&x.to_le_bytes());
            }
        }
        let sum = Sha256::digest(&b);
        b.extend_from_slice(&sum);
        b
    }

    /// Reads the bytes of a vector file made for `model_id` and `dim`.
    pub fn decode(bytes: &[u8], model_id: &str, dim: usize) -> Result<VectorFile, LoadError> {
        let damaged = |why: &str| LoadError::Damaged(why.to_string());
        if bytes.len() < MAGIC.len() + 32 || &bytes[..8] != MAGIC {
            return Err(damaged("not a vector file"));
        }
        let (body, sum) = bytes.split_at(bytes.len() - 32);
        if Sha256::digest(body).as_slice() != sum {
            return Err(damaged("checksum does not match"));
        }
        let mut r = Reader { b: body, at: 8 };
        let version = r.u32().ok_or_else(|| damaged("short header"))?;
        if version != FORMAT_VERSION {
            return Err(LoadError::OtherModel);
        }
        let file_dim = r.u32().ok_or_else(|| damaged("short header"))? as usize;
        let count = r.u64().ok_or_else(|| damaged("short header"))?;
        let mlen = r.u16().ok_or_else(|| damaged("short header"))? as usize;
        if mlen > MAX_MODEL_ID {
            return Err(damaged("bad model id"));
        }
        let model = r.take(mlen).ok_or_else(|| damaged("short header"))?;
        if model != model_id.as_bytes() || file_dim != dim {
            return Err(LoadError::OtherModel);
        }
        let mut f = VectorFile::new(model_id, dim).map_err(|e| damaged(&e))?;
        if count > MAX_VECTORS as u64 {
            return Err(damaged("too many records"));
        }
        for _ in 0..count {
            let plen = r.u32().ok_or_else(|| damaged("short record"))? as usize;
            if plen > MAX_PATH_BYTES {
                return Err(damaged("bad path length"));
            }
            let path = r.take(plen).ok_or_else(|| damaged("short record"))?;
            let path = std::str::from_utf8(path).map_err(|_| damaged("bad path"))?;
            let chunk = r.u32().ok_or_else(|| damaged("short record"))?;
            let raw = r.take(dim * 4).ok_or_else(|| damaged("short record"))?;
            let vector: Vec<f32> = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
            if vector.iter().any(|x| !x.is_finite()) {
                return Err(damaged("bad number"));
            }
            f.entries.push(Entry {
                path: path.to_string(),
                chunk,
                vector,
            });
        }
        if r.at != body.len() {
            return Err(damaged("extra bytes"));
        }
        Ok(f)
    }

    pub fn load(path: &Path, model_id: &str, dim: usize) -> Result<VectorFile, LoadError> {
        match fs::read(path) {
            Ok(bytes) => VectorFile::decode(&bytes, model_id, dim),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(LoadError::Missing),
            Err(e) => Err(LoadError::Damaged(e.to_string())),
        }
    }

    /// Writes the file safely: temporary file, flush to disk, rename over.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let dir = path.parent().ok_or("no folder")?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".vec-")
            .suffix(".tmp")
            .tempfile_in(dir)
            .map_err(|e| e.to_string())?;
        tmp.write_all(&self.encode()).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.b.get(self.at..end)?;
        self.at = end;
        Some(s)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8)
            .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> VectorFile {
        let mut f = VectorFile::new("qwen3-embedding-0.6b", 3).unwrap();
        f.replace(
            "/a/계약.txt",
            vec![vec![1.0, 0.0, 0.0], vec![0.0, 2.0, 0.0]],
        );
        f.replace("/a/b.md", vec![vec![0.0, 0.0, 5.0]]);
        f
    }

    #[test]
    fn search_compares_every_vector_and_scores_a_file_by_its_best_chunk() {
        let f = sample();
        let r = f.search(&[0.0, 1.0, 0.1], 10);
        assert_eq!(r[0].0, "/a/계약.txt");
        assert!((r[0].1 - 0.995).abs() < 0.01, "{r:?}");
        assert_eq!(r[1].0, "/a/b.md");
        assert_eq!(
            f.search(&[0.0, 0.0, 1.0], 1),
            [("/a/b.md".to_string(), 1.0)]
        );
        assert!(f.search(&[1.0, 0.0], 10).is_empty());
        assert!(f.search(&[0.0, 0.0, 0.0], 10).is_empty());
        assert!(f.search(&[1.0, 0.0, 0.0], 0).is_empty());
    }

    #[test]
    fn a_sealed_file_with_too_many_records_is_damaged() {
        let mut f = VectorFile::new("m", 1).unwrap();
        f.entries = (0..=MAX_VECTORS)
            .map(|i| Entry {
                path: format!("/p{i}"),
                chunk: 0,
                vector: vec![1.0],
            })
            .collect();
        let bytes = f.encode();
        assert_eq!(
            VectorFile::decode(&bytes, "m", 1).err(),
            Some(LoadError::Damaged("too many records".into()))
        );
        f.entries.pop();
        assert_eq!(
            VectorFile::decode(&f.encode(), "m", 1).unwrap().len(),
            MAX_VECTORS
        );
    }

    #[test]
    fn replace_drops_bad_vectors_and_old_chunks() {
        let mut f = sample();
        assert_eq!(f.len(), 3);
        let kept = f.replace(
            "/a/계약.txt",
            vec![
                vec![1.0, 1.0],
                vec![0.0; 3],
                vec![f32::NAN, 0.0, 0.0],
                vec![0.0, 0.0, 1.0],
            ],
        );
        assert_eq!(kept, 1);
        assert_eq!(f.len(), 2);
        assert_eq!(
            f.entries
                .iter()
                .find(|e| e.path == "/a/계약.txt")
                .unwrap()
                .chunk,
            3
        );
        f.remove("/a/b.md");
        assert_eq!(f.paths().into_iter().collect::<Vec<_>>(), ["/a/계약.txt"]);
        f.retain_paths(|_| false);
        assert!(f.is_empty());
    }

    #[test]
    fn no_more_than_the_cap_is_kept() {
        let mut f = VectorFile::new("m", 1).unwrap();
        let many = vec![vec![1.0]; MAX_VECTORS + 5];
        assert_eq!(f.replace("/x", many), MAX_VECTORS);
        assert_eq!(f.replace("/y", vec![vec![1.0]]), 0);
    }

    #[test]
    fn a_saved_file_loads_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v").join(file_name("qwen3-embedding-0.6b"));
        let f = sample();
        f.save(&p).unwrap();
        assert_eq!(VectorFile::load(&p, "qwen3-embedding-0.6b", 3).unwrap(), f);
        f.save(&p).unwrap();
        let leftovers: Vec<_> = fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        assert_eq!(
            VectorFile::load(&dir.path().join("none.vec"), "m", 3),
            Err(LoadError::Missing)
        );
    }

    #[test]
    fn another_model_or_length_is_not_used() {
        let bytes = sample().encode();
        assert_eq!(
            VectorFile::decode(&bytes, "lfm2.5-embedding-350m", 3),
            Err(LoadError::OtherModel)
        );
        assert_eq!(
            VectorFile::decode(&bytes, "qwen3-embedding-0.6b", 4),
            Err(LoadError::OtherModel)
        );
    }

    #[test]
    fn any_changed_byte_is_noticed() {
        let bytes = sample().encode();
        for i in [
            0,
            9,
            13,
            20,
            30,
            bytes.len() / 2,
            bytes.len() - 40,
            bytes.len() - 1,
        ] {
            let mut bad = bytes.clone();
            bad[i] ^= 0x01;
            assert!(
                matches!(
                    VectorFile::decode(&bad, "qwen3-embedding-0.6b", 3),
                    Err(LoadError::Damaged(_))
                ),
                "byte {i}"
            );
        }
        for cut in [0, 7, 40, bytes.len() - 1] {
            assert!(matches!(
                VectorFile::decode(&bytes[..cut], "qwen3-embedding-0.6b", 3),
                Err(LoadError::Damaged(_))
            ));
        }
    }

    /// A file whose checksum matches but whose records do not add up.
    fn resealed(mut body: Vec<u8>) -> Vec<u8> {
        let sum = Sha256::digest(&body);
        body.extend_from_slice(&sum);
        body
    }

    #[test]
    fn records_that_do_not_add_up_are_damage() {
        let good = sample().encode();
        let body = good[..good.len() - 32].to_vec();
        let mut extra = body.clone();
        extra.push(0);
        let mut short = body.clone();
        short.pop();
        let mut count = body.clone();
        count[16] = 9; // count says 9 records
        let mut nan = body.clone();
        let last = nan.len() - 4;
        nan[last..].copy_from_slice(&f32::NAN.to_le_bytes());
        let mut version = body.clone();
        version[8] = 2;
        for (what, b) in [
            ("extra", extra),
            ("short", short),
            ("count", count),
            ("nan", nan),
        ] {
            assert!(
                matches!(
                    VectorFile::decode(&resealed(b), "qwen3-embedding-0.6b", 3),
                    Err(LoadError::Damaged(_))
                ),
                "{what}"
            );
        }
        assert_eq!(
            VectorFile::decode(&resealed(version), "qwen3-embedding-0.6b", 3),
            Err(LoadError::OtherModel)
        );
    }

    #[test]
    fn file_names_are_safe_and_distinct() {
        let a = file_name("Qwen/Qwen3-Embedding-0.6B");
        let b = file_name("Qwen_Qwen3-Embedding-0.6B");
        assert_ne!(a, b);
        assert!(
            a.starts_with("qwen_qwen3-embedding-0.6b-") && a.ends_with(".vec"),
            "{a}"
        );
        let odd = file_name("../../x:y\\z");
        assert!(
            !odd.contains('/') && !odd.contains('\\') && !odd.contains(':'),
            "{odd}"
        );
    }

    #[test]
    fn bad_dimensions_and_ids_are_refused() {
        assert!(VectorFile::new("m", 0).is_err());
        assert!(VectorFile::new("m", MAX_DIM + 1).is_err());
        assert!(VectorFile::new("", 3).is_err());
        assert!(VectorFile::new(&"x".repeat(MAX_MODEL_ID + 1), 3).is_err());
    }
}
