use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

const URL: &str = "http://127.0.0.1:5984/notes";

fn private_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn fixture() -> [Record; 5] {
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
