//! Item vectors by content hash, in memory and in one append-only file per model and item-text
//! version, so a restarted daemon does not embed the vault again. Holds item vectors only:
//! queries never reach disk.

use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

/// Bump when the text embedded for an item changes (description + tags + body prefix), so
/// vectors made from the old text are never reused.
pub const ITEM_TEXT_VERSION: u32 = 1;

pub struct VectorCache {
    vectors: HashMap<String, Vec<f32>>,
    file: PathBuf,
}

impl VectorCache {
    /// Opens (or starts) the cache of `model_id` under `dir`, reading what earlier runs saved.
    pub fn open(dir: &Path, model_id: &str, text_version: u32) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        let name = format!("{}.v{text_version}.bin", model_id.replace('/', "--"));
        let file = dir.join(name);
        let vectors = match fs::read(&file) {
            Ok(bytes) => parse(&bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(err) => return Err(err).with_context(|| file.display().to_string()),
        };
        Ok(Self { vectors, file })
    }

    pub fn get(&self, hash: &str) -> Option<&[f32]> {
        self.vectors.get(hash).map(Vec::as_slice)
    }

    /// Remembers the vectors and appends them to the file, skipping hashes it already has.
    pub fn insert(&mut self, mut entries: Vec<(String, Vec<f32>)>) -> Result<()> {
        entries.retain(|(hash, _)| !self.vectors.contains_key(hash));
        if entries.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        for (hash, vector) in &entries {
            write_record(&mut bytes, hash, vector);
        }
        self.vectors.extend(entries);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .with_context(|| self.file.display().to_string())?;
        file.write_all(&bytes)?;
        Ok(())
    }
}

/// A record is `hash length (u32)`, the hash, `dimension (u32)`, then the f32s, little endian.
fn write_record(bytes: &mut Vec<u8>, hash: &str, vector: &[f32]) {
    bytes.extend((hash.len() as u32).to_le_bytes());
    bytes.extend(hash.as_bytes());
    bytes.extend((vector.len() as u32).to_le_bytes());
    for value in vector {
        bytes.extend(value.to_le_bytes());
    }
}

/// Reads records until the bytes run out; a record cut short by a crash is dropped.
fn parse(mut bytes: &[u8]) -> HashMap<String, Vec<f32>> {
    let mut vectors = HashMap::new();
    while let Some((hash, vector)) = read_record(&mut bytes) {
        vectors.insert(hash, vector);
    }
    vectors
}

fn read_record(bytes: &mut &[u8]) -> Option<(String, Vec<f32>)> {
    let hash_len = read_u32(bytes)? as usize;
    let hash = String::from_utf8(take(bytes, hash_len)?.to_vec()).ok()?;
    let dim = read_u32(bytes)? as usize;
    let raw = take(bytes, dim.checked_mul(4)?)?;
    let vector = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|value| f32::from_le_bytes(*value))
        .collect();
    Some((hash, vector))
}

fn read_u32(bytes: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(take(bytes, 4)?.try_into().ok()?))
}

fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, tail) = bytes.split_at_checked(len)?;
    *bytes = tail;
    Some(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn a_new_hash_misses_even_for_the_same_id() {
        let dir = TempDir::new().unwrap();
        let mut cache = VectorCache::open(dir.path(), "m@1", 1).unwrap();
        cache
            .insert(vec![("hash-v1".into(), vec![1.0, 0.0])])
            .unwrap();
        assert!(cache.get("hash-v1").is_some());
        assert!(cache.get("hash-v2").is_none());
    }

    #[test]
    fn the_disk_cache_survives_a_restart_and_is_keyed_by_model_and_text_version() {
        let dir = TempDir::new().unwrap();
        let mut cache = VectorCache::open(dir.path(), "org/m@1", 1).unwrap();
        cache.insert(vec![("h".into(), vec![0.5, -2.0])]).unwrap();
        cache.insert(vec![("g".into(), vec![3.0])]).unwrap();

        let again = VectorCache::open(dir.path(), "org/m@1", 1).unwrap();
        assert_eq!(again.get("h"), Some(&[0.5, -2.0][..]));
        assert_eq!(again.get("g"), Some(&[3.0][..]));
        assert!(
            VectorCache::open(dir.path(), "org/m@2", 1)
                .unwrap()
                .get("h")
                .is_none()
        );
        assert!(
            VectorCache::open(dir.path(), "org/m@1", 2)
                .unwrap()
                .get("h")
                .is_none()
        );
    }

    #[test]
    fn inserting_a_known_hash_again_does_not_grow_the_file() {
        let dir = TempDir::new().unwrap();
        let mut cache = VectorCache::open(dir.path(), "m@1", 1).unwrap();
        cache.insert(vec![("h".into(), vec![1.0, 2.0])]).unwrap();
        let file = dir.path().join("m@1.v1.bin");
        let size = fs::metadata(&file).unwrap().len();

        cache.insert(vec![("h".into(), vec![1.0, 2.0])]).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().len(), size);
    }

    #[test]
    fn a_record_cut_short_by_a_crash_is_dropped() {
        let dir = TempDir::new().unwrap();
        let mut cache = VectorCache::open(dir.path(), "m@1", 1).unwrap();
        cache.insert(vec![("h".into(), vec![1.0, 2.0])]).unwrap();
        let file = dir.path().join("m@1.v1.bin");
        let mut bytes = fs::read(&file).unwrap();
        bytes.extend([9, 0, 0, 0, b'x']);
        fs::write(&file, bytes).unwrap();

        let again = VectorCache::open(dir.path(), "m@1", 1).unwrap();
        assert_eq!(again.get("h"), Some(&[1.0, 2.0][..]));
    }
}
