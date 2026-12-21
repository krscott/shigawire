use super::{BTreeMap, BTreeSet, Operation, Record, RecordId, parents, supersession::insert_all};

#[cfg(verus_keep_ghost)]
use super::*;

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires btree_set_wf(ids)
    ensures final(pending)@.to_set() == old(pending)@.to_set().union(ids@)
))]
fn enqueue(pending: &mut Vec<RecordId>, ids: &BTreeSet<RecordId>) {
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            pending@.to_set() == old(pending)@.to_set().union(it.history().unref().to_set()),
            it.seq().unref().to_set() == ids@,
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for id in ids.iter() {
        #[cfg(verus_keep_ghost)]
        proof! {
            pending@.lemma_push_to_set_commute(*id);
            advance_ids(it.history(), id);
        }
        pending.push(*id);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(pending@.to_set() =~= old(pending)@.to_set().union(it.history().push(id).unref().to_set()));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(hidden =>
    requires valid(records)
    ensures btree_set_inv(&hidden), exact(targets@.to_set(), up(records@), hidden@)
))]
fn ancestors(records: &BTreeMap<RecordId, &Record>, targets: Vec<RecordId>) -> BTreeSet<RecordId> {
    let mut pending = targets;
    let mut hidden = BTreeSet::new();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            valid(records),
            btree_set_inv(&hidden),
            progress(targets@.to_set(), up(records@), hidden@.union(pending@.to_set()), hidden@)
        ensures pending@.len() == 0
        decreases usize::MAX - hidden.len(), pending.len()
    ))]
    #[expect(
        clippy::while_let_loop,
        reason = "Snapshot the worklist before popping"
    )]
    loop {
        #[cfg(verus_keep_ghost)]
        proof! { if pending@.len() > 0 { pop(pending@); } }
        #[cfg(verus_keep_ghost)]
        let before: Ghost<(Ids, Ids)> = verus_exec_expr!(Ghost((hidden@, pending@.to_set())));
        let Some(id) = pending.pop() else { break };
        #[expect(clippy::collapsible_if, reason = "Verus cannot check let chains")]
        if hidden.insert(id) {
            if let Some(record) = records.get(&id) {
                #[cfg(verus_keep_ghost)]
                proof! { assert(records@.kv_pairs().contains((id, *record))); }
                if let Some(ids) = parents(record) {
                    enqueue(&mut pending, ids);
                }
            }
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let (seen, queue) = before@;
            assert(hidden@.union(pending@.to_set()) =~= seen.union(queue).union(up(records@)(id)));
            step(targets@.to_set(), up(records@), seen.union(queue), seen, id,
                hidden@.union(pending@.to_set()), hidden@);
        }
    }
    hidden
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires btree_set_inv(old(hidden))
    ensures
        btree_set_inv(final(hidden)),
        final(hidden)@ == old(hidden)@.union(next@.to_set()),
        final(pending)@.to_set() == old(pending)@.to_set().union(next@.to_set().difference(old(hidden)@)),
        final(hidden)@ == old(hidden)@ && final(pending)@ == old(pending)@ || old(hidden)@.len() < final(hidden)@.len()
))]
fn enqueue_new(hidden: &mut BTreeSet<RecordId>, pending: &mut Vec<RecordId>, next: &[RecordId]) {
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            btree_set_inv(hidden),
            hidden@ == old(hidden)@.union(it.history().unref().to_set()),
            pending@.to_set() == old(pending)@.to_set().union(it.history().unref().to_set().difference(old(hidden)@)),
            hidden@ == old(hidden)@ && pending@ == old(pending)@ || old(hidden)@.len() < hidden@.len(),
            it.seq().unref() == next@,
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for child in next.iter() {
        #[cfg(verus_keep_ghost)]
        proof! {
            pending@.lemma_push_to_set_commute(*child);
            advance_ids(it.history(), child);
        }
        if hidden.insert(*child) {
            pending.push(*child);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let added = it.history().push(child).unref().to_set();
            assert(hidden@ =~= old(hidden)@.union(added));
            assert(pending@.to_set() =~= old(pending)@.to_set().union(added.difference(old(hidden)@)));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires btree_map_inv(children), btree_set_inv(&roots)
    ensures exact(roots@, down(children@), result@)
))]
fn descendants(
    children: &BTreeMap<RecordId, Vec<RecordId>>,
    roots: BTreeSet<RecordId>,
) -> BTreeSet<RecordId> {
    let mut hidden = roots;
    let mut pending = Vec::new();
    enqueue(&mut pending, &hidden);
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            btree_map_inv(children),
            btree_set_inv(&hidden),
            pending@.to_set().subset_of(hidden@),
            progress(roots@, down(children@), hidden@, hidden@.difference(pending@.to_set()))
        ensures pending@.len() == 0
        decreases usize::MAX - hidden.len(), pending.len()
    ))]
    #[expect(
        clippy::while_let_loop,
        reason = "Snapshot the worklist before popping"
    )]
    loop {
        #[cfg(verus_keep_ghost)]
        proof! { if pending@.len() > 0 { pop(pending@); } }
        #[cfg(verus_keep_ghost)]
        let before: Ghost<(Ids, Ids)> = verus_exec_expr!(Ghost((hidden@, pending@.to_set())));
        let Some(id) = pending.pop() else { break };
        if let Some(next) = children.get(&id) {
            enqueue_new(&mut hidden, &mut pending, next.as_slice());
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            let (seen, queue) = before@;
            assert(hidden@ =~= seen.union(down(children@)(id)));
            step(roots@, down(children@), seen, seen.difference(queue), id,
                hidden@, hidden@.difference(pending@.to_set()));
        }
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(hidden@.difference(pending@.to_set()) =~= hidden@); }
    hidden
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires btree_map_inv(old(children)), btree_set_wf(ids)
    ensures
        btree_map_inv(final(children)),
        down(final(children)@) == add_edges(down(old(children)@), ids@, id)
))]
fn index(children: &mut BTreeMap<RecordId, Vec<RecordId>>, ids: &BTreeSet<RecordId>, id: RecordId) {
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            btree_map_inv(children),
            down(children@) == add_edges(down(old(children)@), it.history().unref().to_set(), id),
            it.seq().unref().to_set() == ids@,
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for parent in ids.iter() {
        #[cfg(verus_keep_ghost)]
        let before: Ghost<Links> = verus_exec_expr!(Ghost(down(children@)));
        if let Some(next) = children.get_mut(parent) {
            #[cfg(verus_keep_ghost)]
            proof! { next@.lemma_push_to_set_commute(id); }
            next.push(id);
        } else {
            children.insert(*parent, vec![id]);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            advance_ids(it.history(), parent);
            assert(down(children@)(*parent) =~= before@(*parent).insert(id));
            assert forall|k| k != *parent implies #[trigger] down(children@)(k) == before@(k) by {}
            assert(down(children@) =~= add_edges(down(old(children)@), it.history().push(parent).unref().to_set(), id));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires valid(records)
    ensures suppressed(records@, result@)
))]
pub(super) fn suppression(records: &BTreeMap<RecordId, &Record>) -> BTreeSet<RecordId> {
    let mut children = BTreeMap::new();
    let mut cancelled = BTreeSet::new();
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            valid(records),
            btree_set_inv(&cancelled),
            btree_map_inv(&children),
            down(children@) == reverse(it.history().unref().to_set()),
            cancelled@ == restored(it.history().unref().to_set()),
            it.seq().unref().to_set() == records@.kv_pairs(),
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for (id, record) in records.iter() {
        #[cfg(verus_keep_ghost)]
        proof! {
            advance(it.history(), (id, record));
            assert(records@.kv_pairs().contains((*id, *record)));
        }
        match &record.entry().operation {
            Operation::Remember { supersedes, .. } => index(&mut children, supersedes, *id),
            Operation::Restore { forgets } => insert_all(&mut cancelled, forgets),
            Operation::Forget { .. } => {}
        }
    }

    let mut pending = Vec::new();
    #[cfg_attr(verus_keep_ghost, verus_spec(it =>
        invariant
            btree_set_inv(&cancelled),
            pending@.to_set() == targets(it.history().unref().to_set(), cancelled@),
            it.seq().unref().to_set() == records@.kv_pairs(),
            it.index() == it.seq().len() ==> it.history() == it.seq()
    ))]
    for (id, record) in records.iter() {
        #[cfg(verus_keep_ghost)]
        proof! { advance(it.history(), (id, record)); }
        match &record.entry().operation {
            Operation::Forget { memory } if !cancelled.contains(id) => {
                #[cfg(verus_keep_ghost)]
                proof! { pending@.lemma_push_to_set_commute(*memory); }
                pending.push(*memory);
            }
            _ => {}
        }
    }

    // Finish walking up before following any links down. A descendant may
    // consolidate independent histories that the Forget did not target.
    let roots = ancestors(records, pending);
    descendants(&children, roots)
}
