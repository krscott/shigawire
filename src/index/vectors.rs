//! Exact MiniLM search over a caller's validated snapshot.

use std::{collections::BTreeMap, fs::File, io, path::Path};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::{
    RecordId,
    embedding::{self, Embedding, MiniLm},
};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"Shgv");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected a vector search limit from 1 to 100")]
    InvalidLimit,
    #[error(transparent)]
    Embedding(#[from] embedding::Error),
    #[error("cannot embed memory {}: {source}", id.0)]
    Memory {
        id: RecordId,
        #[source]
        source: embedding::Error,
    },
    #[error("cannot prepare the private shigawire/vectors cache: {0}")]
    Cache(#[from] super::Error),
    #[error("cannot access the vector cache: {0}")]
    Io(#[from] io::Error),
    #[error("cannot use the SQLite vector cache: {0}. If damaged, move shigawire/vectors aside")]
    Sqlite(#[from] rusqlite::Error),
}

#[derive(Debug, Default)]
pub struct Ranking {
    /// Descending cosine similarity, breaking ties by ascending ID.
    pub hits: Vec<(RecordId, f64)>,
    /// Eligible memories whose Markdown produced no tokens.
    pub skipped: usize,
}

/// Supply only visible, in-scope IDs and their exact Markdown from one
/// validated snapshot. A failure returns no ranking. Callers can still use
/// keyword results independently of model loading, inference and cache errors.
pub fn search(
    model: &mut MiniLm,
    query: &str,
    eligible: &BTreeMap<RecordId, &str>,
    limit: u32,
) -> Result<Ranking, Error> {
    search_at(&super::cache_root()?, model, query, eligible, limit)
}

pub(crate) fn search_at(
    root: &Path,
    model: &mut MiniLm,
    query: &str,
    eligible: &BTreeMap<RecordId, &str>,
    limit: u32,
) -> Result<Ranking, Error> {
    // The immutable Nix bundle path covers the graph, tokenizer and runtime.
    let encoder = Sha256::new()
        .chain_update(embedding::ENCODING)
        .chain_update(embedding::bundle()?.as_os_str().as_encoded_bytes())
        .finalize();
    search_in(
        root,
        &encoder,
        |text| model.embed(text),
        query,
        eligible,
        limit,
    )
}

fn search_in(
    root: &Path,
    encoder: &[u8],
    mut embed: impl FnMut(&str) -> Result<Embedding, embedding::Error>,
    query: &str,
    eligible: &BTreeMap<RecordId, &str>,
    limit: u32,
) -> Result<Ranking, Error> {
    if !(1..=super::MAX_LIMIT).contains(&limit) {
        return Err(Error::InvalidLimit);
    }
    let query = embed(query)?;
    let query_norm_sq = dot(&query, &query);
    let mut ranking = Ranking::default();

    // SQLite NOFOLLOW also rejects symlinks in ancestors. Resolve the trusted
    // root only, leaving private components subject to symlink checks.
    super::prepare_root(root)?;
    let app = super::private_subdirectory(&root.canonicalize()?, "shigawire")?;
    let dir = super::private_subdirectory(&app, "vectors")?;
    // Serialize vector updates separately from publication of the main index.
    let lock = File::open(&dir)?;
    lock.lock()?;
    super::check_directory(&lock, &dir)?;
    let conn = open(&dir, &lock)?;
    let mut lookup = conn.prepare(
        "SELECT value, checksum FROM vectors WHERE key = ?
         AND typeof(value) = 'blob' AND typeof(checksum) = 'blob'",
    )?;
    let mut save = conn.prepare("INSERT OR REPLACE INTO vectors VALUES (?, ?, ?)")?;
    // Each row stands alone. Bound lost inference work on interruption.
    let mut tx = conn.unchecked_transaction()?;
    let mut pending = 0;
    for (&id, &markdown) in eligible {
        // Identical Markdown is interchangeable across IDs and databases.
        // Neither the query nor the source text is stored in the cache.
        let key = Sha256::new()
            .chain_update(encoder)
            .chain_update(markdown)
            .finalize();
        let cached = lookup
            .query_row([&key[..]], |row| {
                Ok(decode(
                    &key,
                    row.get_ref(0)?.as_blob()?,
                    row.get_ref(1)?.as_blob()?,
                ))
            })
            .optional()?
            .flatten();
        let vector = if let Some(vector) = cached {
            vector
        } else {
            let vector = match embed(markdown) {
                Err(embedding::Error::Empty) => {
                    ranking.skipped += 1;
                    continue;
                }
                Err(source) => {
                    tx.commit()?;
                    return Err(Error::Memory { id, source });
                }
                Ok(vector) => vector,
            };
            let bytes: Vec<u8> = vector.iter().flat_map(|x| x.to_le_bytes()).collect();
            save.execute(params![&key[..], &bytes, checksum(&key, &bytes)])?;
            pending += 1;
            if pending == 64 {
                tx.commit()?;
                tx = conn.unchecked_transaction()?;
                pending = 0;
            }
            vector
        };
        // Storing unit vectors as f32 can change their lengths enough to
        // reverse the order of nearly identical matches.
        let norms = (query_norm_sq * dot(&vector, &vector)).sqrt();
        let score = (dot(&query, &vector) / norms).clamp(-1., 1.);
        // BTreeMap visits ties in ID order. Keep only the best k scores.
        let pos = ranking.hits.partition_point(|&(_, other)| other >= score);
        if pos < limit as usize {
            ranking.hits.insert(pos, (id, score));
            ranking.hits.truncate(limit as usize);
        }
    }
    tx.commit()?;
    Ok(ranking)
}

fn open(dir: &Path, lock: &File) -> Result<Connection, Error> {
    let path = dir.join("cache.sqlite3");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    // Only this in-place database can recover its own rollback journal.
    // An empty TRUNCATE journal can outlive an evicted database.
    let existing = super::check_file(&path, APPLICATION_ID)?.is_some();
    super::check_sidecars(&path, true)?;
    if !existing {
        if path.try_exists()? {
            return Err(super::Error::UnexpectedFile.into());
        }
        let file = tempfile::NamedTempFile::new_in(dir)?;
        let conn = Connection::open_with_flags(file.path(), flags)?;
        conn.pragma_update(None, "application_id", APPLICATION_ID)?;
        conn.execute_batch(
            "CREATE TABLE vectors(
                 key BLOB PRIMARY KEY,
                 value BLOB NOT NULL,
                 checksum BLOB NOT NULL
             ) STRICT;",
        )?;
        conn.close().map_err(|(_, e)| e)?;
        file.persist_noclobber(&path).map_err(|e| e.error)?;
    }
    let conn = Connection::open_with_flags(path, flags)?;
    super::check_directory(lock, dir)?;
    // Keep the journal open across batches and truncate it on commit.
    // Reopening or deleting it by name after eviction could damage a new cache.
    conn.execute_batch(
        "PRAGMA temp_store = MEMORY; PRAGMA trusted_schema = OFF;
         PRAGMA locking_mode = EXCLUSIVE; PRAGMA journal_mode = TRUNCATE;",
    )?;
    Ok(conn)
}

fn dot(a: &Embedding, b: &Embedding) -> f64 {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| f64::from(x) * f64::from(y))
        .sum()
}

fn checksum(key: &[u8], bytes: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(key)
        .chain_update(bytes)
        .finalize()
        .into()
}

fn decode(key: &[u8], bytes: &[u8], expected: &[u8]) -> Option<Embedding> {
    if bytes.len() != size_of::<Embedding>() || checksum(key, bytes).as_slice() != expected {
        return None;
    }
    let mut vector = [0.; 384];
    for (x, chunk) in vector.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *x = f32::from_le_bytes(*chunk);
    }
    ((dot(&vector, &vector) - 1.).abs() < 1e-5).then_some(vector)
}

#[cfg(test)]
mod tests;
