use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

use super::*;
use crate::index::tests::{private_root, rebuild_in};

fn id(n: u128) -> RecordId {
    RecordId(uuid::NonNilUuid::new(uuid::Uuid::from_u128(n)).unwrap())
}

fn encode(text: &str) -> Result<Embedding, embedding::Error> {
    let mut vector = [0.; 384];
    match text {
        "query" | "best" => vector[0] = 1.,
        "near" => vector[..2].copy_from_slice(&[0.6, 0.8]),
        "far" => vector[0] = -1.,
        "empty" => return Err(embedding::Error::Empty),
        _ => return Err(embedding::Error::Output),
    }
    Ok(vector)
}

fn run(root: &Path, model: &[u8], texts: &[(u128, &str)], limit: u32) -> (Ranking, Vec<String>) {
    let mut calls = vec![];
    let result = search_in(
        root,
        model,
        |text| {
            calls.push(text.to_owned());
            encode(text)
        },
        "query",
        &texts.iter().map(|&(n, text)| (id(n), text)).collect(),
        limit,
    )
    .unwrap();
    (result, calls)
}

#[test]
fn rank_only_current_inputs_across_replacements_and_model_changes() {
    let root = private_root();
    let root = root.path();
    let rebuild = || rebuild_in(root, "http://localhost/notes", || Ok(vec![])).unwrap();
    rebuild();
    let (result, calls) = run(
        root,
        b"a",
        &[(4, "best"), (3, "near"), (2, "near"), (1, "far")],
        2,
    );
    assert_eq!(calls, ["query", "far", "near", "best"]);
    assert_eq!(result.hits, [(id(4), 1.), (id(2), f64::from(0.6_f32))]);

    rebuild();
    // The old best is no longer eligible. The same ID in another
    // database can have different Markdown.
    let eligible = [(1, "near"), (2, "far"), (3, "near")];
    let (result, calls) = run(root, b"a", &eligible, 100);
    assert_eq!(calls, ["query"]);
    assert_eq!(
        result.hits.iter().map(|hit| hit.0).collect::<Vec<_>>(),
        [id(1), id(3), id(2)]
    );
    assert_eq!(result.hits[2].1, -1.);
    assert_eq!(run(root, b"b", &eligible, 100).1, ["query", "near", "far"]);
    assert_eq!(
        run(root, b"b", &[(1, "near"), (2, "best")], 2).1,
        ["query", "best"]
    );
    assert!(run(root, b"a", &[], 1).0.hits.is_empty());
}

#[test]
fn skip_tokenless_memories_but_roll_back_on_inference_errors() {
    let root = private_root();
    let root = root.path();
    let (result, _) = run(root, b"a", &[(1, "empty"), (2, "far")], 2);
    assert_eq!(result.skipped, 1);
    assert_eq!(result.hits, [(id(2), -1.)]);
    let eligible = [(id(1), "near"), (id(2), "bad")].into();
    for limit in [0, 101] {
        assert!(matches!(
            search_in(root, b"a", |_| panic!(), "query", &eligible, limit),
            Err(Error::InvalidLimit)
        ));
    }
    for query in ["empty", "query"] {
        assert!(matches!(
            search_in(root, b"a", encode, query, &eligible, 2),
            Err(Error::Embedding(_))
        ));
    }
    assert_eq!(
        run(root, b"a", &[(1, "near"), (2, "far")], 2).1,
        ["query", "near"]
    );
}

#[test]
fn repair_damaged_values_and_reject_non_unit_vectors() {
    let root = private_root();
    let root = root.path();
    let eligible = [(1, "best")];
    run(root, b"a", &eligible, 1);
    let path = root.join("shigawire/vectors/cache.sqlite3");
    let conn = Connection::open(&path).unwrap();
    conn.execute("UPDATE vectors SET value = zeroblob(1536)", [])
        .unwrap();
    drop(conn);
    assert_eq!(run(root, b"a", &eligible, 1).1, ["query", "best"]);
    for x in [f32::NAN, f32::INFINITY, 0., 2.] {
        let mut bytes = [0; size_of::<Embedding>()];
        bytes[..4].copy_from_slice(&x.to_le_bytes());
        assert!(decode(b"k", &bytes, checksum(b"k", &bytes).to_vec()).is_none());
    }
}

#[test]
fn follow_only_the_trusted_cache_root() {
    let root = private_root();
    let alias = root.path().join("link");
    symlink(root.path(), &alias).unwrap();
    run(&alias, b"a", &[(1, "best")], 1);
    assert_eq!(run(root.path(), b"a", &[(1, "best")], 1).1, ["query"]);

    let dir = alias.join("shigawire/vectors");
    let moved = root.path().join("moved");
    fs::rename(&dir, &moved).unwrap();
    symlink(moved, dir).unwrap();
    assert!(matches!(
        search_in(&alias, b"a", encode, "query", &BTreeMap::new(), 1),
        Err(Error::Cache(crate::index::Error::UnsafeDirectory))
    ));
}

#[test]
fn refuse_unsafe_or_unrecognized_files_without_modifying_them() {
    let root = private_root();
    let root = root.path();
    let dir = root.join("shigawire/vectors");
    let path = dir.join("cache.sqlite3");
    run(root, b"a", &[(1, "best")], 1);
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    let attempt = || search_in(root, b"a", encode, "query", &[(id(1), "far")].into(), 1);
    let journal = dir.join("cache.sqlite3-journal");
    symlink("missing", &journal).unwrap();
    assert!(attempt().is_err());
    fs::remove_file(journal).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(attempt().is_err());
    fs::write(&path, b"unrelated").unwrap();
    assert!(attempt().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"unrelated");
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert!(attempt().is_err());
}
