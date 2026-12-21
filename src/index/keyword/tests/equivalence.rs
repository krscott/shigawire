use super::*;
use crate::{
    RecordId,
    index::tests::{checkpoint, fixture, private_root},
    storage,
};

fn hits(snapshot: Snapshot<'_>) -> Result<[Vec<RecordId>; 2], Error> {
    let query = expression("use")?;
    let find = |projects| -> Result<Vec<_>, Error> {
        Ok(
            search(snapshot.clone(), &Recall::Projects(projects), &query)?
                .finish(None, 10)
                .iter()
                .map(|record| record.entry().id)
                .collect(),
        )
    };
    Ok([
        find(Default::default())?,
        find(["example.org/team/maps".into()].into())?,
    ])
}

#[test]
fn scoped_hits_match_rebuild_after_interruption_late_delivery_and_damage() {
    let [restore, forget, correction, independent, target] = fixture();
    // Both branches replace the global target. The project correction also
    // replaces an independent global memory that arrives after the correction.
    let sibling = Record::new(
        target.entry().capture.clone(),
        Operation::Remember {
            author: crate::Author::User,
            markdown: "Use miles.".into(),
            scope: Scope::Global,
            supersedes: [target.entry().id].into(),
        },
    )
    .unwrap();
    let history = [target, sibling, forget, correction, independent, restore];
    let [original, branch, _, merged, _, _] = history.each_ref().map(|r| r.entry().id);
    let cache = private_root();
    let clean = private_root();
    let position = |n: usize| checkpoint(&n.to_string());
    let check = |start: usize, end: usize, expected| {
        let run = |root, mode, from| {
            let mut cursor = from;
            update_in(root, "source", mode, hits, |since, records| {
                assert!(*since == position(cursor));
                records.extend_from_slice(&history[cursor..end]);
                cursor = end;
                Ok(position(end))
            })
            .unwrap()
        };
        let actual = run(cache.path(), Mode::Refresh, start);
        assert_eq!(actual, run(clean.path(), Mode::Rebuild, 0));
        assert_eq!(actual, expected, "after {end} records");
    };
    check(0, 1, [vec![original], vec![original]]);
    check(1, 2, [vec![branch], vec![branch]]);

    // A complete page followed by a partial one must not return cached hits
    // or advance the checkpoint past the Forget.
    let failed = update_in(
        cache.path(),
        "source",
        Mode::Refresh,
        hits,
        |since, records| {
            if *since == position(2) {
                records.push(history[2].clone());
                return Ok(position(3));
            }
            assert!(*since == position(3));
            records.push(history[3].clone());
            Err(storage::Error::Transport)
        },
    );
    assert!(matches!(
        failed,
        Err(Error::Source(storage::Error::Transport))
    ));
    check(2, 4, [vec![], vec![]]);
    check(4, 5, [vec![], vec![]]);
    check(5, 5, [vec![], vec![]]);
    check(5, 6, [vec![branch], vec![branch, merged]]);

    Connection::open(cache.path().join("shigawire/index.sqlite3"))
        .unwrap()
        .execute("INSERT INTO keywords(keywords) VALUES ('delete-all')", [])
        .unwrap();
    check(0, 6, [vec![branch], vec![branch, merged]]);
    check(6, 6, [vec![branch], vec![branch, merged]]);
}
