//! Supersession of immutable memory records.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Operation, Record, RecordId};

/// All IDs supplied with more than one distinct record.
#[derive(Debug, PartialEq, Eq)]
pub struct ConflictingRecords {
    pub ids: BTreeSet<RecordId>,
}

/// Return the known Remember IDs that no supplied Remember supersedes.
///
/// This computes supersession only. Tips are **not** safe for recall. Pass the
/// full available history, including hidden and superseded records, and apply
/// visibility rules to the resulting tips using that full history. A Forget
/// may target a superseded ancestor of a tip. Removing a correction from
/// the input could resurrect the memory it replaced.
///
/// Supersession is assumed to reference earlier memories. Missing targets are
/// allowed. This does not validate chronology or target kinds across records:
/// every ID named by a supersession is excluded, even in a cycle.
///
/// Identical deliveries count once. Conflicting records under any ID reject
/// the input. Forget and Restore participate only in this identity check.
pub fn supersession_tips<'a>(
    records: impl IntoIterator<Item = &'a Record>,
) -> Result<BTreeSet<RecordId>, ConflictingRecords> {
    let mut by_id = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for record in records {
        let id = record.entry().id;
        if let Some(previous) = by_id.insert(id, record)
            && previous != record
        {
            conflicts.insert(id);
        }
    }
    if !conflicts.is_empty() {
        return Err(ConflictingRecords { ids: conflicts });
    }

    let mut memories = BTreeSet::new();
    let mut superseded = BTreeSet::new();
    for (id, record) in by_id {
        if let Operation::Remember { supersedes, .. } = &record.entry().operation {
            memories.insert(id);
            superseded.extend(supersedes.iter().copied());
        }
    }
    memories.retain(|id| !superseded.contains(id));
    Ok(memories)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActivityId, Author, Authorization, Capture, Entry, Scope, Versioned};
    use uuid::{NonNilUuid, Uuid};

    fn id(n: u128) -> RecordId {
        RecordId(NonNilUuid::try_from(Uuid::from_u128(n)).unwrap())
    }

    fn remember(n: u128, parents: &[u128]) -> Record {
        Record::try_from(Versioned::V1(Entry {
            id: id(n),
            capture: Capture {
                activity_id: ActivityId(id(100).0),
                captured_at_ms: 0,
                authorization: Authorization::Requested,
                sources: vec![],
            },
            operation: Operation::Remember {
                markdown: "Same text".into(),
                author: Author::User,
                scope: Scope::Global,
                supersedes: parents.iter().copied().map(id).collect(),
            },
        }))
        .unwrap()
    }

    fn check_orders(records: &mut [&Record], start: usize, expected: &BTreeSet<RecordId>) {
        if start == records.len() {
            let order = records.iter().copied();
            assert_eq!(&supersession_tips(order.clone()).unwrap(), expected);
            assert_eq!(
                &supersession_tips(order.clone().chain(order)).unwrap(),
                expected
            );
            return;
        }
        for i in start..records.len() {
            records.swap(start, i);
            check_orders(records, start + 1, expected);
            records.swap(start, i);
        }
    }

    #[test]
    fn concurrent_corrections_remain_until_both_are_superseded() {
        let a = remember(1, &[]);
        let b = remember(2, &[1]);
        let c = remember(3, &[1]);
        let d = remember(4, &[2, 3]);
        let only_b = remember(5, &[2]);

        let concurrent = BTreeSet::from([id(2), id(3)]);
        check_orders(&mut [&b, &c], 0, &concurrent);
        check_orders(&mut [&a, &b, &c], 0, &concurrent);
        check_orders(
            &mut [&a, &b, &c, &only_b],
            0,
            &BTreeSet::from([id(3), id(5)]),
        );
        check_orders(&mut [&a, &b, &c, &d], 0, &BTreeSet::from([id(4)]));

        // Without either intermediate record, no known edge reaches A.
        check_orders(&mut [&a, &d], 0, &BTreeSet::from([id(1), id(4)]));
        check_orders(&mut [&a, &b, &d], 0, &BTreeSet::from([id(4)]));
    }

    #[test]
    fn consolidation_leaves_unrelated_identical_memories_alone() {
        let a = remember(5, &[]);
        let b = remember(2, &[]);
        let c = remember(3, &[]);
        let merged = remember(4, &[5, 2]);
        check_orders(&mut [], 0, &BTreeSet::new());
        check_orders(&mut [&a, &b, &c], 0, &BTreeSet::from([id(5), id(2), id(3)]));
        check_orders(
            &mut [&merged, &a, &b, &c],
            0,
            &BTreeSet::from([id(3), id(4)]),
        );
    }

    #[test]
    fn supersession_ignores_scope_and_visibility_operations() {
        let [restore, forget, correction, first, second]: [Record; 5] =
            serde_json::from_str(include_str!("fixtures/v1.json")).unwrap();
        check_orders(
            &mut [&forget, &second],
            0,
            &BTreeSet::from([second.entry().id]),
        );

        let mut entry = correction.entry().clone();
        entry.capture.captured_at_ms = i64::MIN;
        let correction = Record::try_from(Versioned::V1(entry)).unwrap();
        let expected = BTreeSet::from([correction.entry().id]);
        check_orders(
            &mut [&restore, &forget, &correction, &first, &second],
            0,
            &expected,
        );
    }

    #[test]
    fn conflicts_reject_the_whole_input_in_any_order() {
        let mut entry = remember(2, &[]).entry().clone();
        entry.capture.captured_at_ms = 1;
        let different_capture = Record::try_from(Versioned::V1(entry)).unwrap();
        let records = [
            remember(1, &[]),
            remember(2, &[]),
            remember(1, &[3]),
            different_capture,
        ];
        let expected = Err(ConflictingRecords {
            ids: BTreeSet::from([id(1), id(2)]),
        });
        assert_eq!(supersession_tips(&records), expected);
        assert_eq!(supersession_tips(records.iter().rev()), expected);
    }
}
