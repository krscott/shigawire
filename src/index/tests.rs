use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

const URL: &str = "http://127.0.0.1:5984/notes";

pub(super) fn private_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

pub(super) fn fixture() -> [Record; 5] {
    serde_json::from_str(include_str!("../fixtures/v1.json")).unwrap()
}

fn open(root: &Path) -> Connection {
    let dir = root.join("shigawire");
    let path = dir.join("index.sqlite3");
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(dir.read_dir().unwrap().count(), 1);
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

#[test]
fn rebuild_resolves_all_projects_before_marking_visible_records() {
    let root = private_root();
    let root = root.path();
    let [restore, forget, correction, independent, target] = fixture();
    let mut history = vec![
        forget,
        independent,
        target,
        correction.clone(),
        correction.clone(),
    ];
    for restored in [false, true] {
        if restored {
            history.push(restore.clone());
        }
        rebuild_in(root, URL, || Ok(history.clone())).unwrap();
        let conn = open(root);
        let mut statement = conn
            .prepare("SELECT id, record, visible FROM records")
            .unwrap();
        let mut rows = statement.query([]).unwrap();
        let mut count = 0;
        while let Some(row) = rows.next().unwrap() {
            let record: Record = serde_json::from_str(&row.get::<_, String>(1).unwrap()).unwrap();
            assert!(history.contains(&record));
            assert_eq!(
                row.get::<_, String>(0).unwrap(),
                record.entry().id.0.to_string()
            );
            assert_eq!(
                row.get::<_, bool>(2).unwrap(),
                restored && record == correction
            );
            count += 1;
        }
        assert_eq!(count, history.len() - 1);
    }
}

#[test]
fn late_correction_connects_a_missing_forget_target() {
    let dir = private_root();
    let [_, forget, correction, independent, target] = fixture();
    let mut forget = serde_json::json!(forget);
    forget["operation"]["forget"]["memory"] = serde_json::json!(correction.entry().id);
    let forget: Record = serde_json::from_value(forget).unwrap();
    for (records, expected) in [
        (vec![forget.clone(), independent.clone(), target.clone()], 2),
        (vec![correction, forget, independent, target], 0),
    ] {
        rebuild_in(dir.path(), URL, || Ok(records)).unwrap();
        let count: i64 = open(dir.path())
            .query_row("SELECT count(*) FROM records WHERE visible", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, expected);
    }
}

#[test]
fn failed_scan_and_id_conflicts_leave_previous_file_untouched() {
    let dir = private_root();
    let root = dir.path();
    let path = root.join("shigawire/index.sqlite3");
    rebuild_in(root, URL, || Ok(fixture().into())).unwrap();
    let before = fs::read(&path).unwrap();
    for error in [storage::Error::Transport, storage::Error::InvalidDocument] {
        assert!(matches!(
            rebuild_in(root, URL, || Err(error)),
            Err(Error::Source(_))
        ));
    }
    let mut history = fixture();
    let mut other = serde_json::to_value(&history[0]).unwrap();
    other["id"] = serde_json::json!(history[2].entry().id);
    history[0] = serde_json::from_value(other).unwrap();
    assert!(matches!(
        rebuild_in(root, URL, || Ok(history.into())),
        Err(Error::Source(storage::Error::Conflict))
    ));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn replaces_outdated_or_damaged_index_even_for_an_empty_source() {
    let dir = private_root();
    let root = dir.path();
    let path = root.join("shigawire/index.sqlite3");
    rebuild_in(root, URL, || Ok(fixture().into())).unwrap();
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 0)
        .unwrap();
    for corrupt in [false, true] {
        if corrupt {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(100)
                .unwrap();
        }
        let other = "http://127.0.0.1:5984/other";
        rebuild_in(root, other, || Ok(vec![])).unwrap();
        let conn = open(root);
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, VERSION);
        let source: String = conn
            .query_row("SELECT url FROM source", [], |row| row.get(0))
            .unwrap();
        assert_eq!(source, other);
        let count: i64 = conn
            .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn replacing_the_directory_during_a_scan_cannot_publish_stale_history() {
    let root = private_root();
    let root = root.path();
    let result = rebuild_in(root, URL, || {
        fs::rename(root.join("shigawire"), root.join("old")).unwrap();
        rebuild_in(root, URL, || Ok(vec![])).unwrap();
        Ok(fixture().into())
    });
    assert!(matches!(result, Err(Error::DirectoryReplaced)));
    let count: i64 = open(root)
        .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn switching_the_cache_root_symlink_during_a_scan_is_detected() {
    let first = private_root();
    let second = private_root();
    let alias = first.path().join("link");
    symlink(first.path(), &alias).unwrap();
    rebuild_in(second.path(), URL, || Ok(vec![])).unwrap();
    let result = rebuild_in(&alias, URL, || {
        fs::remove_file(&alias).unwrap();
        symlink(second.path(), &alias).unwrap();
        Ok(fixture().into())
    });
    assert!(matches!(result, Err(Error::DirectoryReplaced)));
}

#[test]
fn rejects_shared_or_redirected_directories_and_unrecognized_files() {
    let dir = private_root();
    let root = dir.path();
    let app = root.join("shigawire");
    let path = app.join("index.sqlite3");
    let attempt = || rebuild_in(root, URL, || panic!("must reject before scanning"));
    symlink(root, &app).unwrap();
    assert!(matches!(attempt(), Err(Error::UnsafeDirectory)));
    fs::remove_file(&app).unwrap();
    fs::create_dir(&app).unwrap();
    fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(attempt(), Err(Error::UnsafeDirectory)));
    fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
    for name in [
        "index.sqlite3-journal",
        "index.sqlite3-wal",
        "index.sqlite3-shm",
        "index.sqlite3",
    ] {
        symlink("missing", app.join(name)).unwrap();
        assert!(matches!(attempt(), Err(Error::UnexpectedFile)));
        fs::remove_file(app.join(name)).unwrap();
    }
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE unrelated(id)")
        .unwrap();
    let before = fs::read(&path).unwrap();
    assert!(matches!(attempt(), Err(Error::UnexpectedFile)));
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::write(&path, "unknown").unwrap();
    assert!(matches!(attempt(), Err(Error::UnexpectedFile)));
    assert_eq!(fs::read_to_string(&path).unwrap(), "unknown");
}

pub(super) fn checkpoint(token: &str) -> Checkpoint {
    Checkpoint::try_from(token.to_owned()).unwrap()
}

pub(super) fn rebuild_in(
    root: &Path,
    url: &str,
    scan: impl FnOnce() -> Result<Vec<Record>, storage::Error>,
) -> Result<(), Error> {
    let mut scan = Some(scan);
    update_in(
        root,
        url,
        Mode::Rebuild,
        |_| Ok(()),
        |since, records| {
            if let Some(scan) = scan.take() {
                assert!(*since == Checkpoint::default());
                records.extend(scan()?);
            }
            Ok(checkpoint("rebuilt"))
        },
    )
}

fn refresh_in(root: &Path, since: &str, delta: Vec<Record>, end: &str) -> Result<(), Error> {
    let mut delta = Some(delta);
    update_in(
        root,
        URL,
        Mode::Refresh,
        |_| Ok(()),
        |position, records| {
            if let Some(page) = delta.take() {
                assert!(*position == checkpoint(since));
                if !page.is_empty() {
                    records.extend(page);
                    return Ok(checkpoint("intermediate"));
                }
            } else {
                assert!(*position == checkpoint("intermediate"));
            }
            Ok(checkpoint(end))
        },
    )
}

fn rows(root: &Path) -> Vec<(String, bool)> {
    open(root)
        .prepare("SELECT record, visible FROM records ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn incremental_visibility_matches_rebuild_after_replay_forget_and_restore() {
    let dir = private_root();
    let root = dir.path();
    let clean = private_root();
    let [restore, forget, correction, independent, target] = fixture();
    let mut history = vec![independent, target.clone()];
    rebuild_in(root, URL, || Ok(history.clone())).unwrap();
    for (since, page, next) in [
        ("rebuilt", vec![target, forget], "forgotten"),
        ("forgotten", vec![correction.clone(), correction], "hidden"),
        ("hidden", vec![restore], "restored"),
    ] {
        history.extend_from_slice(&page);
        refresh_in(root, since, page, next).unwrap();
        rebuild_in(clean.path(), URL, || Ok(history.clone())).unwrap();
        assert_eq!(rows(root), rows(clean.path()));
    }
}

#[test]
fn empty_poll_saves_opaque_checkpoint_and_unchanged_poll_skips_publication() {
    let dir = private_root();
    let root = dir.path();
    let token = "opaque+/=&?";
    refresh_in(root, "0", fixture().into(), "page").unwrap();
    refresh_in(root, "page", vec![], token).unwrap();
    let path = root.join("shigawire/index.sqlite3");
    let before = File::open(&path).unwrap();
    refresh_in(root, token, vec![], token).unwrap();
    assert_eq!(
        before.metadata().unwrap().ino(),
        path.metadata().unwrap().ino()
    );
    let result = update_in(
        root,
        URL,
        Mode::Refresh,
        |_| Ok(()),
        |since, _| {
            assert!(*since == checkpoint(token));
            fs::remove_file(&path).unwrap();
            Ok(since.clone())
        },
    );
    assert!(matches!(result, Err(Error::IndexChanged)));
}

#[test]
fn interruption_and_conflicting_replay_preserve_the_last_complete_scan() {
    let dir = private_root();
    let root = dir.path();
    let [restore, forget, _, _, target] = fixture();
    rebuild_in(root, URL, || Ok(vec![target.clone()])).unwrap();
    let path = root.join("shigawire/index.sqlite3");
    let before = fs::read(&path).unwrap();
    for error in [storage::Error::Transport, storage::Error::InvalidDocument] {
        let mut failure = Some(error);
        let result = update_in(
            root,
            URL,
            Mode::Refresh,
            |_| Ok(()),
            |since, records| {
                if *since == checkpoint("rebuilt") {
                    records.push(forget.clone());
                    return Ok(checkpoint("partial"));
                }
                assert!(*since == checkpoint("partial"));
                records.push(restore.clone());
                Err(failure.take().unwrap())
            },
        );
        assert!(matches!(result, Err(Error::Source(_))));
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    let mut entry = target.entry().clone();
    entry.capture.captured_at_ms += 1;
    let conflict = Record::try_from(crate::Versioned::V1(entry)).unwrap();
    assert!(matches!(
        refresh_in(root, "rebuilt", vec![conflict], "invalid"),
        Err(Error::Source(storage::Error::Conflict))
    ));
    assert_eq!(fs::read(path).unwrap(), before);
    refresh_in(root, "rebuilt", vec![forget], "complete").unwrap();
    assert!(rows(root).iter().all(|(_, visible)| !visible));
}

#[test]
fn wrong_source_version_and_damaged_caches_restart_from_zero() {
    let dir = private_root();
    let root = dir.path();
    let path = root.join("shigawire/index.sqlite3");
    rebuild_in(root, "http://127.0.0.1:5984/other", || Ok(vec![])).unwrap();
    refresh_in(root, "0", fixture().into(), "valid").unwrap();
    for damage in [
        "PRAGMA user_version = 2",
        "UPDATE keywords_idx SET term = x'3078'",
        "UPDATE keywords_docsize SET sz = x'01'",
        "UPDATE records SET rowid = 100 WHERE rowid = 5",
        "INSERT INTO keywords(rowid, markdown) VALUES (100, 'extra')",
        "DELETE FROM keywords_data",
        "DROP TABLE keywords",
        "PRAGMA writable_schema = ON;
         UPDATE sqlite_schema SET sql = replace(sql, 'fts5', 'gts5') WHERE name = 'keywords'",
        "UPDATE source SET checkpoint = '\"now\"'",
        "UPDATE source SET checkpoint = '\"different\"'",
        "DELETE FROM records WHERE rowid = 2",
        "UPDATE records SET visible = 1 - visible",
        "PRAGMA journal_mode = WAL",
    ] {
        Connection::open(&path)
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        refresh_in(root, "0", fixture().into(), "valid").unwrap();
        refresh_in(root, "valid", vec![], "valid").unwrap();
        assert_eq!(rows(root).len(), 5);
    }
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(100)
        .unwrap();
    refresh_in(root, "0", vec![], "empty").unwrap();
    assert!(rows(root).is_empty());
}
