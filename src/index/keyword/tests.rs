use std::{fs::File, os::unix::fs::PermissionsExt};

use super::*;
use crate::{Operation, Scope, index::update_in};

mod equivalence;

#[test]
fn literal_queries_scope_and_rank_on_fresh_and_reused_index() {
    let records: Vec<Record> =
        serde_json::from_str(include_str!("../../fixtures/v1.json")).unwrap();
    let make = |text: &str, scope| {
        Record::new(
            records[0].entry().capture.clone(),
            Operation::Remember {
                author: crate::Author::User,
                markdown: text.into(),
                scope,
                supersedes: Default::default(),
            },
        )
        .unwrap()
    };
    let key = "example.org/a/Ω";
    let high = make("LUX-471 LUX-471", Scope::Projects([key.to_string()].into()));
    let mut tied = [(); 2].map(|_| make("LUX-471 --dry_run café x::y", Scope::Global));
    tied.sort_by_key(|record| record.entry().id);
    let unrelated = make("LUX and 471 dry or run x and y", Scope::Global);
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let global = Recall::Projects(Default::default());
    let selected = Recall::Projects([key.to_string()].into());
    let verify = |snapshot: Snapshot| {
        let dir = File::open(root.path().join("shigawire")).unwrap();
        assert!(matches!(
            dir.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        let find = |selection, text, limit| {
            search(snapshot.clone(), selection, &expression(text).unwrap())
                .unwrap()
                .finish(None, limit)
        };
        assert_eq!(
            find(&Recall::All, "LUX-471", 1),
            std::slice::from_ref(&high)
        );
        assert_eq!(find(&selected, "LUX-471", 1), std::slice::from_ref(&high));
        assert_eq!(find(&global, "LUX-471", 1), tied[..1]);
        for text in [
            "lux-471",
            "--dry_run",
            "x::y",
            "cafe",
            "missing café",
            "\"café\"* (",
            "café\n+*",
        ] {
            assert_eq!(find(&global, text, 10), tied, "{text}");
        }
        assert_eq!(find(&global, "OR", 10), std::slice::from_ref(&unrelated));
        for text in [
            "\"\" * () - :!",
            "NOT NEAR(*",
            "markdown:café",
            "';DROP TABLE keywords;--",
        ] {
            assert!(find(&global, text, 10).is_empty(), "{text}");
        }
        Ok(())
    };
    let mut data = Some([
        tied[1].clone(),
        high.clone(),
        tied[0].clone(),
        unrelated.clone(),
        high.clone(),
    ]);
    for _ in 0..2 {
        update_in(
            root.path(),
            "source",
            Mode::Refresh,
            verify,
            |since, records| {
                if let Some(data) = data.take() {
                    records.extend(data);
                }
                Ok(since.clone())
            },
        )
        .unwrap();
    }
}

#[test]
fn repeated_terms_generate_one_phrase_each() {
    assert_eq!(expression("x y x y").unwrap(), expression("x y").unwrap());
}

#[test]
fn reject_blank_nul_and_oversized_queries() {
    assert!(expression(&"Ω".repeat(128)).is_ok());
    for query in ["  ", "a\0b", &"x-".repeat(65), &"Ω".repeat(129)] {
        assert!(matches!(expression(query), Err(Error::InvalidQuery)));
    }
}

#[test]
fn fusion_rewards_overlap_ignores_raw_scores_and_breaks_ties_by_id() {
    let [a, b, c, d] =
        [1, 2, 3, 4].map(|n| RecordId(uuid::NonNilUuid::new(uuid::Uuid::from_u128(n)).unwrap()));
    assert_eq!(
        fuse(&[b, a, c], &[(d, 0.99), (c, 0.98), (a, -0.1)]),
        [a, c, b, d]
    );
    assert_eq!(fuse(&[b, a], &[(a, 0.01)]), [a, b]);
    assert_eq!(fuse(&[], &[(c, 1.), (a, 0.)]), [c, a]);
}

#[test]
fn equal_reciprocal_sums_from_different_ranks_tie_by_id() {
    let id = |n| RecordId(uuid::NonNilUuid::new(uuid::Uuid::from_u128(n)).unwrap());
    let mut keywords: Vec<_> = (3..=14).map(id).collect();
    let mut semantic: Vec<_> = (15..=53).map(|n| (id(n), 0.)).collect();
    // 1/72 + 1/88 = 1/66 + 1/99 = 5/198.
    keywords[11] = id(1);
    semantic[27].0 = id(1);
    keywords[5] = id(2);
    semantic[38].0 = id(2);
    assert_eq!(&fuse(&keywords, &semantic)[..2], &[id(1), id(2)]);
}
