//! Rebuildable local SQLite index. Only CouchDB is authoritative.

use std::{
    env,
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, params};

use crate::{
    Record,
    resolve::resolve,
    storage::{self, Checkpoint, Database},
};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"Shgw");
const VERSION: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot rebuild index from CouchDB: {0}")]
    Source(#[from] storage::Error),
    #[error("set an absolute XDG_CACHE_HOME or HOME for the local index")]
    NoCacheHome,
    #[error(
        "expected an owned cache root without group or other write access and a private shigawire directory (0700)"
    )]
    UnsafeDirectory,
    #[error("cache directory replaced during rebuild, retry with a stable cache location")]
    DirectoryReplaced,
    #[error(
        "unrecognized index file or SQLite sidecar, inspect and move it aside before rebuilding"
    )]
    UnexpectedFile,
    #[error("cannot access the local index: {0}")]
    Io(#[from] io::Error),
    #[error("cannot write the local SQLite index: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Replace the local index from the start of the changes feed through the
/// first empty page. Concurrent writes may extend the scan or arrive after it.
/// An error leaves any prior index in place. Never use it as a fallback.
pub fn rebuild(db: &Database) -> Result<(), Error> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let root = absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .ok_or(Error::NoCacheHome)?;

    rebuild_in(&root, db.url(), || {
        let mut history = Vec::new();
        let mut since = Checkpoint::default();
        loop {
            let (count, next) = db.read_changes(&since, 32.try_into().unwrap(), |record| {
                history.push(record);
                Ok::<_, storage::Error>(())
            })?;
            if count == 0 {
                return Ok(history);
            }
            since = next;
        }
    })
}

fn private_directory(root: &Path) -> Result<PathBuf, Error> {
    let dir = root.join("shigawire");
    let uid = rustix::process::geteuid().as_raw();
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(root)?;
    let parent = root.metadata()?;
    if parent.uid() != uid || parent.mode() & 0o022 != 0 {
        return Err(Error::UnsafeDirectory);
    }
    builder.create(&dir)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err(Error::UnsafeDirectory);
    }

    Ok(dir)
}

fn rebuild_in(
    root: &Path,
    url: &str,
    scan: impl FnOnce() -> Result<Vec<Record>, storage::Error>,
) -> Result<(), Error> {
    // Serialize scans as well as publication so an older scan cannot win a race.
    let dir = private_directory(root)?;
    let lock = File::open(&dir)?;
    lock.lock()?;
    let path = dir.join("index.sqlite3");
    check_destination(&path)?;

    let records = scan()?;
    let visible = resolve(&records)
        .map_err(|_| storage::Error::Conflict)?
        .visible;
    let file = tempfile::Builder::new()
        .prefix("index.sqlite3.tmp-")
        .tempfile_in(&dir)?;
    // Eviction can replace the directory while a scan holds the old lock.
    // Check after creating the staging file, before writing any history.
    let locked = lock.metadata()?;
    let current = dir.symlink_metadata()?;
    if (locked.dev(), locked.ino()) != (current.dev(), current.ino()) {
        return Err(Error::DirectoryReplaced);
    }
    let mut conn = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA journal_mode = MEMORY;")?;
    let tx = conn.transaction()?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.execute_batch(
        "CREATE TABLE source(url TEXT NOT NULL) STRICT;
         CREATE TABLE records(
             id TEXT PRIMARY KEY,
             record TEXT NOT NULL,
             visible INTEGER NOT NULL CHECK(visible IN (0,1))
         ) STRICT;",
    )?;
    tx.execute("INSERT INTO source VALUES (?)", [url])?;
    {
        // resolve has rejected conflicting deliveries under the same ID.
        let mut insert =
            tx.prepare("INSERT INTO records VALUES (?, ?, ?) ON CONFLICT(id) DO NOTHING")?;
        for record in &records {
            let id = record.entry().id;
            let json = serde_json::to_string(record).expect("records serialize as JSON");
            insert.execute(params![id.0.to_string(), json, visible.contains(&id)])?;
        }
    }
    tx.commit()?;
    conn.close().map_err(|(_, error)| error)?;
    check_destination(&path)?;
    // A cache migration may have copied the staging file mid-transaction.
    file.reopen()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

// Never open the old database with SQLite or pair a replacement with a stale journal.
fn check_destination(path: &Path) -> Result<(), Error> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(_) => return Err(Error::UnexpectedFile),
        }
    }
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_file() || meta.nlink() != 1 => return Err(Error::UnexpectedFile),
        Ok(_) => (),
    }
    // SQLite stores the big-endian application ID at byte offset 68.
    let mut header = [0; 72];
    let mut file = File::open(path)?;
    if let Err(e) = file.read_exact(&mut header) {
        return Err(match e.kind() {
            ErrorKind::UnexpectedEof => Error::UnexpectedFile,
            _ => e.into(),
        });
    }
    if !header.starts_with(b"SQLite format 3\0") || header[68..] != APPLICATION_ID.to_be_bytes() {
        return Err(Error::UnexpectedFile);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
