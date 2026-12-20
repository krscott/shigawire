use super::{BTreeMap, BTreeSet, Record, RecordId, parents};

#[cfg(verus_keep_ghost)]
use super::*;

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires btree_set_inv(old(named)), btree_set_wf(ids)
    ensures btree_set_inv(final(named)), final(named)@ == old(named)@.union(ids@)
))]
fn add_parents(named: &mut BTreeSet<RecordId>, ids: &BTreeSet<RecordId>) {
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            btree_set_inv(named),
            named@ == old(named)@.union(it.history().unref().to_set()),
            it.seq().unref().to_set() == ids@,
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for id in ids.iter() {
        named.insert(*id);
        #[cfg(verus_keep_ghost)]
        proof! {
            it.history().unref().lemma_push_to_set_commute(*id);
            assert(it.history().push(id).unref() =~= it.history().unref().push(*id));
            assert(named@ =~= old(named)@.union(it.history().push(id).unref().to_set()));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires valid(records)
    ensures
        result.0@ == known(records@.kv_pairs()).difference(named_parents(records@.kv_pairs())),
        result.1@ == known(records@.kv_pairs()).intersect(named_parents(records@.kv_pairs()))
))]
pub(super) fn supersession(
    records: &BTreeMap<RecordId, &Record>,
) -> (BTreeSet<RecordId>, BTreeSet<RecordId>) {
    let mut named = BTreeSet::new();
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            valid(records),
            btree_set_inv(&named),
            named@ == named_parents(it.history().unref().to_set()),
            it.seq().unref().to_set() == records@.kv_pairs(),
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    #[expect(clippy::for_kv_map, reason = "The proof uses both keys and values")]
    for (_id, record) in records.iter() {
        #[cfg(verus_keep_ghost)]
        proof! {
            advance(it.history(), (_id, record));
            assert(records@.kv_pairs().contains((*_id, *record)));
        }
        if let Some(ids) = parents(record) {
            add_parents(&mut named, ids);
        }
    }

    let mut tips = BTreeSet::new();
    let mut superseded = BTreeSet::new();
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            btree_set_inv(&named),
            btree_set_inv(&tips),
            btree_set_inv(&superseded),
            tips@ == known(it.history().unref().to_set()).difference(named@),
            superseded@ == known(it.history().unref().to_set()).intersect(named@),
            it.seq().unref().to_set() == records@.kv_pairs(),
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for (id, record) in records.iter() {
        if parents(record).is_some() {
            if named.contains(id) {
                superseded.insert(*id);
            } else {
                tips.insert(*id);
            }
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            advance(it.history(), (id, record));
            let seen = known(it.history().push((id, record)).unref().to_set());
            assert(tips@ =~= seen.difference(named@));
            assert(superseded@ =~= seen.intersect(named@));
        }
    }
    (tips, superseded)
}
