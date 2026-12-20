//! Supersession and reversible logical forgetting of immutable memory records.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Operation, Record, RecordId};

/// All IDs supplied with more than one distinct record.
#[derive(Debug, PartialEq, Eq)]
pub struct ConflictingRecords {
    pub ids: BTreeSet<RecordId>,
}

/// Return the known Remember IDs that no supplied Remember supersedes.
///
/// This computes supersession only. Tips are **not** safe for recall. Use
/// [`resolve`] on the full available history to account for logical forgetting.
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
    let records = unique_records(records)?;
    Ok(supersession(&records).0)
}

fn unique_records<'a>(
    records: impl IntoIterator<Item = &'a Record>,
) -> Result<BTreeMap<RecordId, &'a Record>, ConflictingRecords> {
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

    Ok(by_id)
}

fn supersession(records: &BTreeMap<RecordId, &Record>) -> (BTreeSet<RecordId>, BTreeSet<RecordId>) {
    let mut memories = BTreeSet::new();
    let mut replaced = BTreeSet::new();
    for (&id, record) in records {
        if let Operation::Remember { supersedes, .. } = &record.entry().operation {
            memories.insert(id);
            replaced.extend(supersedes.iter().copied());
        }
    }
    let superseded = memories
        .extract_if(.., |id| replaced.contains(id))
        .collect();
    (memories, superseded)
}

/// Classification of known Remember IDs. A memory can be both hidden and superseded.
#[derive(Debug, PartialEq, Eq)]
pub struct Resolution {
    /// Current tips after logical forgetting, before any scope filtering.
    pub visible: BTreeSet<RecordId>,
    /// Memories covered by at least one active Forget, including earlier versions.
    pub hidden: BTreeSet<RecordId>,
    /// Memories replaced by a correction or consolidation, even a hidden one.
    pub superseded: BTreeSet<RecordId>,
}

/// Resolve the full available history, including hidden and superseded records.
///
/// Each Restore cancels exactly the Forget IDs it names, regardless of delivery
/// order. Each remaining Forget hides its target, its ancestors, and all
/// corrections derived from any of them. Forgetting one input of a consolidation
/// hides the consolidation without crossing back to its other independent inputs.
///
/// The identity and reference assumptions of [`supersession_tips`] apply.
/// A missing parent ID still connects known corrections and forgets targeting it.
/// No links through unseen records are inferred. Recompute when more records arrive.
pub fn resolve<'a>(
    records: impl IntoIterator<Item = &'a Record>,
) -> Result<Resolution, ConflictingRecords> {
    let records = unique_records(records)?;
    let (mut visible, superseded) = supersession(&records);
    let mut children: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
    let mut restored = BTreeSet::new();
    for (&id, record) in &records {
        match &record.entry().operation {
            Operation::Remember { supersedes, .. } => {
                for parent in supersedes {
                    children.entry(*parent).or_default().push(id);
                }
            }
            Operation::Restore { forgets } => restored.extend(forgets.iter().copied()),
            Operation::Forget { .. } => {}
        }
    }

    let mut pending = Vec::new();
    for (&id, record) in &records {
        if let Operation::Forget { memory } = record.entry().operation
            && !restored.contains(&id)
        {
            pending.push(memory);
        }
    }

    // Finish walking up before following any links down. A descendant may
    // consolidate independent histories that the Forget did not target.
    let mut hidden = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if hidden.insert(id)
            && let Some(record) = records.get(&id)
            && let Operation::Remember { supersedes, .. } = &record.entry().operation
        {
            pending.extend(supersedes);
        }
    }
    pending.extend(&hidden);
    while let Some(id) = pending.pop() {
        if let Some(next) = children.get(&id) {
            for &child in next {
                if hidden.insert(child) {
                    pending.push(child);
                }
            }
        }
    }

    hidden.retain(|id| visible.contains(id) || superseded.contains(id));
    visible.retain(|id| !hidden.contains(id));
    Ok(Resolution {
        visible,
        hidden,
        superseded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActivityId, Author, Authorization, Capture, Entry, Scope, Versioned};
    use uuid::{NonNilUuid, Uuid};

    fn id(n: u128) -> RecordId {
        RecordId(NonNilUuid::try_from(Uuid::from_u128(n)).unwrap())
    }

    fn record(n: u128, operation: Operation) -> Record {
        Record::try_from(Versioned::V1(Entry {
            id: id(n),
            capture: Capture {
                activity_id: ActivityId(id(100).0),
                // Later corrections and restores can have earlier timestamps.
                captured_at_ms: -i64::try_from(n).unwrap(),
                authorization: Authorization::Requested,
                sources: vec![],
            },
            operation,
        }))
        .unwrap()
    }

    fn ids(values: &[u128]) -> BTreeSet<RecordId> {
        values.iter().copied().map(id).collect()
    }

    fn remember(n: u128, parents: &[u128]) -> Record {
        record(
            n,
            Operation::Remember {
                markdown: "Same text".into(),
                author: Author::User,
                scope: Scope::Global,
                supersedes: ids(parents),
            },
        )
    }

    fn forget(n: u128, target: u128) -> Record {
        record(n, Operation::Forget { memory: id(target) })
    }

    fn restore(n: u128, forgets: &[u128]) -> Record {
        record(
            n,
            Operation::Restore {
                forgets: ids(forgets),
            },
        )
    }

    fn each_order(records: &mut [&Record], start: usize, check: &impl Fn(&[&Record])) {
        if start == records.len() {
            check(records);
            check(&records.repeat(2));
            return;
        }
        for i in start..records.len() {
            records.swap(start, i);
            each_order(records, start + 1, check);
            records.swap(start, i);
        }
    }

    fn check_orders(records: &mut [&Record], expected: &BTreeSet<RecordId>) {
        each_order(records, 0, &|order| {
            assert_eq!(&supersession_tips(order.iter().copied()).unwrap(), expected);
        });
    }

    #[test]
    fn concurrent_corrections_remain_until_both_are_superseded() {
        let a = remember(1, &[]);
        let b = remember(2, &[1]);
        let c = remember(3, &[1]);
        let d = remember(4, &[2, 3]);
        let only_b = remember(5, &[2]);

        let concurrent = BTreeSet::from([id(2), id(3)]);
        check_orders(&mut [&b, &c], &concurrent);
        check_orders(&mut [&a, &b, &c], &concurrent);
        check_orders(&mut [&a, &b, &c, &only_b], &BTreeSet::from([id(3), id(5)]));
        check_orders(&mut [&a, &b, &c, &d], &BTreeSet::from([id(4)]));

        // Without either intermediate record, no known edge reaches A.
        check_orders(&mut [&a, &d], &BTreeSet::from([id(1), id(4)]));
        check_orders(&mut [&a, &b, &d], &BTreeSet::from([id(4)]));
    }

    #[test]
    fn consolidation_leaves_unrelated_identical_memories_alone() {
        let a = remember(5, &[]);
        let b = remember(2, &[]);
        let c = remember(3, &[]);
        let merged = remember(4, &[5, 2]);
        check_orders(&mut [], &BTreeSet::new());
        check_orders(&mut [&a, &b, &c], &BTreeSet::from([id(5), id(2), id(3)]));
        check_orders(&mut [&merged, &a, &b, &c], &BTreeSet::from([id(3), id(4)]));
    }

    #[test]
    fn supersession_ignores_scope_and_visibility_operations() {
        let [restore, forget, correction, first, second]: [Record; 5] =
            serde_json::from_str(include_str!("fixtures/v1.json")).unwrap();
        check_orders(
            &mut [&forget, &second],
            &BTreeSet::from([second.entry().id]),
        );

        let mut entry = correction.entry().clone();
        entry.capture.captured_at_ms = i64::MIN;
        let correction = Record::try_from(Versioned::V1(entry)).unwrap();
        let expected = BTreeSet::from([correction.entry().id]);
        check_orders(
            &mut [&restore, &forget, &correction, &first, &second],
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
        let expected = ConflictingRecords { ids: ids(&[1, 2]) };
        assert_eq!(supersession_tips(&records).unwrap_err(), expected);
        assert_eq!(
            supersession_tips(records.iter().rev()).unwrap_err(),
            expected
        );
        assert_eq!(resolve(&records).unwrap_err(), expected);
        let conflicting = [forget(5, 1), restore(5, &[4])];
        assert_eq!(resolve(&conflicting).unwrap_err().ids, ids(&[5]));
    }

    #[test]
    fn only_acknowledged_forgets_are_undone_in_any_delivery_order() {
        let a = remember(1, &[]);
        let correction = remember(2, &[1]);
        let first = forget(3, 1);
        let second = forget(4, 2);
        let partial = restore(5, &[3]);
        let both = restore(6, &[3, 4]);

        for (restore, visible, hidden) in [
            (&partial, ids(&[]), ids(&[1, 2])),
            (&both, ids(&[2]), ids(&[])),
        ] {
            let expected = Resolution {
                visible,
                hidden,
                superseded: ids(&[1]),
            };
            each_order(
                &mut [&a, &correction, &first, &second, restore],
                0,
                &|order| {
                    assert_eq!(resolve(order.iter().copied()).unwrap(), expected);
                },
            );
        }
    }

    #[test]
    fn separate_restores_accumulate_without_clearing_an_unseen_forget() {
        let mut history = vec![
            remember(1, &[]),
            remember(2, &[]),
            forget(3, 1),
            forget(4, 1),
            forget(5, 2),
        ];
        assert_eq!(resolve(&history).unwrap().hidden, ids(&[1, 2]));

        history.extend([restore(6, &[3]), restore(7, &[5])]);
        assert_eq!(resolve(&history).unwrap().visible, ids(&[2]));

        history.push(restore(8, &[4]));
        assert_eq!(resolve(history.iter().rev()).unwrap().visible, ids(&[1, 2]));
    }

    #[test]
    fn forgetting_a_consolidation_covers_more_than_forgetting_one_input() {
        let a = remember(1, &[]);
        let b = remember(2, &[]);
        let merged = remember(3, &[1, 2]);
        let forget_a = forget(4, 1);
        let forget_merged = forget(5, 3);
        let independent = remember(6, &[]);
        let history = [&a, &b, &merged, &independent];
        assert_eq!(
            resolve(history.into_iter().chain([&forget_a])).unwrap(),
            Resolution {
                visible: ids(&[6]),
                hidden: ids(&[1, 3]),
                superseded: ids(&[1, 2]),
            }
        );

        let from_a = remember(7, &[1]);
        let from_b = remember(8, &[2]);
        let from_merged = remember(9, &[3]);
        let history = history.into_iter().chain([&from_a, &from_b, &from_merged]);
        let expected = Resolution {
            visible: ids(&[6, 8]),
            hidden: ids(&[1, 3, 7, 9]),
            superseded: ids(&[1, 2, 3]),
        };
        assert_eq!(
            resolve(history.clone().chain([&forget_a])).unwrap(),
            expected
        );
        assert_eq!(
            resolve(history.clone().chain([&forget_merged])).unwrap(),
            Resolution {
                visible: ids(&[6]),
                hidden: ids(&[1, 2, 3, 7, 8, 9]),
                superseded: ids(&[1, 2, 3]),
            }
        );
        let undo_merged = restore(10, &[5]);
        assert_eq!(
            resolve(history.chain([&forget_a, &forget_merged, &undo_merged])).unwrap(),
            expected
        );
    }

    #[test]
    fn missing_ids_connect_known_branches_but_do_not_imply_unseen_links() {
        let original = remember(1, &[]);
        let missing = remember(2, &[1]);
        let left = remember(3, &[2]);
        let right = remember(4, &[2]);
        let later = remember(5, &[4]);
        for target in [2, 3] {
            let f = forget(6, target);
            let partial = [&original, &left, &right, &later, &f];
            assert_eq!(
                resolve(partial).unwrap(),
                Resolution {
                    visible: ids(&[1]),
                    hidden: ids(&[3, 4, 5]),
                    superseded: ids(&[4]),
                }
            );
            assert_eq!(
                resolve(partial.into_iter().chain([&missing])).unwrap(),
                Resolution {
                    visible: ids(&[]),
                    hidden: ids(&[1, 2, 3, 4, 5]),
                    superseded: ids(&[1, 2, 4]),
                }
            );
        }
    }

    #[test]
    fn deep_shared_history_and_cycles_terminate() {
        let mut records = vec![remember(1, &[2]), remember(2, &[1])];
        for n in 3..=10_000 {
            records.push(remember(n, &[n - 2, n - 1]));
        }
        records.push(forget(10_001, 5_000));
        let result = resolve(&records).unwrap();
        assert!(result.visible.is_empty());
        assert_eq!(result.hidden.len(), 10_000);
        assert_eq!(result.superseded.len(), 9_999);
    }
}
