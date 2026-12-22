//! Rebuildable local SQLite index. Only CouchDB is authoritative.

use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, ErrorKind, Read},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, params};

use crate::{
    Operation, Record, RecordId,
    resolve::resolve,
    storage::{self, Checkpoint, Database},
};

pub mod vectors;

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"Shgw");
const VERSION: i32 = 3;
const MAX_LIMIT: u32 = 100;

mod keyword;
pub use keyword::{RecallResult, keyword, recall};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot update index from CouchDB: {0}")]
    Source(#[from] storage::Error),
    #[error("expected a nonblank search query up to 128 characters without NUL characters")]
    InvalidQuery,
    #[error("expected a recall limit from 1 to 100")]
    InvalidLimit,
    #[error("set an absolute XDG_CACHE_HOME or HOME for the local index")]
    NoCacheHome,
    #[error(
        "expected an owned cache root without group or other write access and private shigawire cache directories (0700)"
    )]
    UnsafeDirectory,
    #[error("cache directory replaced during update, retry with a stable cache location")]
    DirectoryReplaced,
    #[error("index changed during refresh, retry with a stable cache location")]
    IndexChanged,
    #[error(
        "unsafe or unrecognized cache file or SQLite sidecar, inspect and move it aside before retrying"
    )]
    UnexpectedFile,
    #[error("cannot access the local index: {0}")]
    Io(#[from] io::Error),
    #[error("cannot access the local SQLite index: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Replace the local index from the start of the changes feed through the
/// first empty page. Concurrent writes may extend the scan or arrive after it.
/// An error leaves any prior index in place. Never use it as a fallback.
pub fn rebuild(db: &Database) -> Result<(), Error> {
    update(db, Mode::Rebuild, |_| Ok(()))
}

/// Resume from the last successful scan, rebuilding on a cache miss.
/// Always polls local CouchDB through an empty page. After replacing, restoring
/// or purging a database at the same URL, call [`rebuild`] first.
pub fn refresh(db: &Database) -> Result<(), Error> {
    update(db, Mode::Refresh, |_| Ok(()))
}

enum Mode {
    Rebuild,
    Refresh,
}

fn cache_root() -> Result<PathBuf, Error> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .ok_or(Error::NoCacheHome)
}

#[cfg_attr(test, derive(Clone))]
struct Snapshot<'a> {
    conn: &'a Connection,
    records: Vec<Record>,
    visible: BTreeSet<RecordId>,
}

// Query the same connection we validated or built while still holding the lock.
// Another database can replace the published path as soon as the lock drops.
fn update<T>(
    db: &Database,
    mode: Mode,
    read: impl FnOnce(Snapshot<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    update_in(&cache_root()?, db.url(), mode, read, |since, records| {
        let (_, next) = db.read_changes(since, 32.try_into().unwrap(), |record| {
            records.push(record);
            Ok::<_, storage::Error>(())
        })?;
        Ok(next)
    })
}

fn prepare_root(root: &Path) -> Result<(), Error> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let parent = root.metadata()?;
    if parent.uid() != rustix::process::geteuid().as_raw() || parent.mode() & 0o022 != 0 {
        return Err(Error::UnsafeDirectory);
    }
    Ok(())
}

fn private_subdirectory(root: &Path, name: &str) -> Result<PathBuf, Error> {
    let dir = root.join(name);
    let uid = rustix::process::geteuid().as_raw();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err(Error::UnsafeDirectory);
    }

    Ok(dir)
}

fn update_in<T>(
    root: &Path,
    url: &str,
    mode: Mode,
    read: impl FnOnce(Snapshot<'_>) -> Result<T, Error>,
    mut page: impl FnMut(&Checkpoint, &mut Vec<Record>) -> Result<Checkpoint, storage::Error>,
) -> Result<T, Error> {
    // Serialize scans as well as publication so an older scan cannot win a race.
    prepare_root(root)?;
    let dir = private_subdirectory(root, "shigawire")?;
    let lock = File::open(&dir)?;
    lock.lock()?;
    let path = dir.join("index.sqlite3");
    let previous = check_destination(&path)?;

    // Recover from cache damage by scanning from zero. Source errors always
    // propagate, including errors after partially processing a page.
    let cached = match (mode, previous) {
        (Mode::Refresh, Some(meta)) => load(&path, url).ok().flatten().map(|cached| {
            (
                Some((meta, cached.conn, cached.visible)),
                cached.since,
                cached.records,
            )
        }),
        _ => None,
    };
    let (mut unchanged, mut since, mut records) = cached.unwrap_or_default();
    loop {
        let before = records.len();
        let next = page(&since, &mut records)?;
        if records.len() == before {
            if let Some((original, conn, visible)) = unchanged
                && next == since
            {
                check_directory(&lock, &dir)?;
                if check_destination(&path)? != Some(original) {
                    return Err(Error::IndexChanged);
                }
                return read(Snapshot {
                    conn: &conn,
                    records,
                    visible,
                });
            }
            since = next;
            break;
        }
        unchanged = None;
        since = next;
    }

    let visible = resolve(&records)
        .map_err(|_| storage::Error::Conflict)?
        .visible;
    let file = tempfile::Builder::new()
        .prefix("index.sqlite3.tmp-")
        .tempfile_in(&dir)?;
    // Eviction can replace the directory while a scan holds the old lock.
    // Check after creating the staging file, before writing any history.
    check_directory(&lock, &dir)?;
    let mut conn = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA journal_mode = MEMORY;")?;
    let tx = conn.transaction()?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.execute_batch(
        "CREATE TABLE source(
             url TEXT NOT NULL,
             checkpoint TEXT NOT NULL,
             checksum INTEGER NOT NULL
         ) STRICT;
         CREATE TABLE records(
             id TEXT PRIMARY KEY,
             record TEXT NOT NULL,
             visible INTEGER NOT NULL CHECK(visible IN (0,1))
         ) STRICT;
         CREATE VIRTUAL TABLE keywords USING fts5(markdown, content='');",
    )?;
    let checkpoint = serde_json::to_string(&since).expect("checkpoints serialize as JSON");
    let mut checksum = DefaultHasher::new();
    (url, &checkpoint).hash(&mut checksum);
    {
        // resolve has rejected conflicting deliveries under the same ID.
        let mut insert =
            tx.prepare("INSERT INTO records VALUES (?, ?, ?) ON CONFLICT(id) DO NOTHING")?;
        let mut index = tx.prepare("INSERT INTO keywords(rowid, markdown) VALUES (?, ?)")?;
        for record in &records {
            let id = record.entry().id;
            let json = serde_json::to_string(record).expect("records serialize as JSON");
            let row = (id.0.to_string(), json, visible.contains(&id));
            if insert.execute(params![row.0, row.1, row.2])? == 1 {
                let rowid = tx.last_insert_rowid();
                (rowid, &row).hash(&mut checksum);
                if row.2
                    && let Operation::Remember { markdown, .. } = &record.entry().operation
                {
                    index.execute(params![rowid, markdown])?;
                }
            }
        }
    }
    // FTS5 flushes pending postings at commit. The staging file stays private
    // until the checksum and checkpoint have also been written.
    tx.commit()?;
    keyword::hash_index(&conn, &mut checksum)?;
    conn.execute(
        "INSERT INTO source VALUES (?, ?, ?)",
        params![url, checkpoint, checksum.finish() as i64],
    )?;
    let result = read(Snapshot {
        conn: &conn,
        records,
        visible,
    })?;
    conn.close().map_err(|(_, error)| error)?;
    check_destination(&path)?;
    // A cache migration may have copied the staging file mid-transaction.
    file.reopen()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(result)
}

struct Cached {
    conn: Connection,
    since: Checkpoint,
    records: Vec<Record>,
    visible: BTreeSet<RecordId>,
}

// SQLite integrity checks alone cannot detect lost rows or changes to valid
// JSON, visibility or the checkpoint. This checksum is for accidental damage
// in a trusted cache. A change to Rust's hash format just forces a rebuild.
fn load(path: &Path, url: &str) -> rusqlite::Result<Option<Cached>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA trusted_schema = OFF;")?;
    let version: i32 = conn.query_one("PRAGMA user_version", [], |row| row.get(0))?;
    if version != VERSION
        || conn.query_one("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))? != "ok"
    {
        return Ok(None);
    }
    let (source, token, expected): (String, String, i64) =
        conn.query_one("SELECT url, checkpoint, checksum FROM source", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    if source != url {
        return Ok(None);
    }
    let Ok(since) = serde_json::from_str(&token) else {
        return Ok(None);
    };
    let mut checksum = DefaultHasher::new();
    (url, token).hash(&mut checksum);
    let mut records = Vec::new();
    let mut visible = BTreeSet::new();
    let mut stmt = conn.prepare("SELECT rowid, id, record, visible FROM records ORDER BY rowid")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let data: (String, String, bool) = (row.get(1)?, row.get(2)?, row.get(3)?);
        (row.get::<_, i64>(0)?, &data).hash(&mut checksum);
        let Ok(record) = serde_json::from_str::<Record>(&data.1) else {
            return Ok(None);
        };
        if data.2 {
            visible.insert(record.entry().id);
        }
        records.push(record);
    }
    drop(rows);
    drop(stmt);
    keyword::hash_index(&conn, &mut checksum)?;
    Ok((checksum.finish() as i64 == expected).then_some(Cached {
        conn,
        since,
        records,
        visible,
    }))
}

fn check_directory(file: &File, path: &Path) -> Result<(), Error> {
    let original = file.metadata()?;
    let current = path.symlink_metadata()?;
    if (original.dev(), original.ino()) != (current.dev(), current.ino()) {
        return Err(Error::DirectoryReplaced);
    }
    Ok(())
}

// Never pair a replacement with a stale journal. Return an identity only when
// it is safe to open for reuse, including no WAL mode (which can create sidecars).
#[derive(PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    ctime: (i64, i64),
}

fn check_destination(path: &Path) -> Result<Option<Identity>, Error> {
    check_sidecars(path, false)?;
    check_file(path, APPLICATION_ID)
}

fn check_sidecars(path: &Path, recover_journal: bool) -> Result<(), Error> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(&sidecar) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
            Ok(meta)
                if recover_journal
                    && suffix == "-journal"
                    && meta.is_file()
                    && meta.nlink() == 1
                    && meta.uid() == rustix::process::geteuid().as_raw()
                    && meta.mode() & 0o777 == 0o600 =>
            {
                // SQLite leaves the first eight bytes zero until it syncs the
                // rollback journal. Don't let recovery unlink unrelated files.
                if meta.len() > 0 {
                    if meta.len() < 8 || !path.try_exists()? {
                        return Err(Error::UnexpectedFile);
                    }
                    let mut header = [0; 8];
                    File::open(sidecar)?.read_exact(&mut header)?;
                    if !matches!(u64::from_be_bytes(header), 0 | 0xd9d505f920a163d7) {
                        return Err(Error::UnexpectedFile);
                    }
                }
            }
            Ok(_) => return Err(Error::UnexpectedFile),
        }
    }
    Ok(())
}

fn check_file(path: &Path, application_id: i32) -> Result<Option<Identity>, Error> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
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
    if !header.starts_with(b"SQLite format 3\0") || header[68..] != application_id.to_be_bytes() {
        return Err(Error::UnexpectedFile);
    }
    let meta = file.metadata()?;
    Ok((header[18..20] == [1, 1]
        && meta.uid() == rustix::process::geteuid().as_raw()
        && meta.mode() & 0o777 == 0o600)
        .then_some(Identity {
            device: meta.dev(),
            inode: meta.ino(),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }))
}

#[cfg(test)]
mod tests;
