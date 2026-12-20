#![feature(proc_macro_hygiene)]

use std::collections::{BTreeMap, BTreeSet};
use vstd::prelude::*;
use vstd::std_specs::btree::*;

#[path = "../src/resolve/supersession.rs"]
mod supersession;

#[path = "../src/resolve/forget.rs"]
mod forget;

type RecordId = u128;
type Ids = Set<RecordId>;
type Pair<'a> = (RecordId, &'a Record);
type Memory = (RecordId, Ids);

verus! {

type Links = spec_fn(RecordId) -> Ids;

enum Operation {
    Remember { supersedes: BTreeSet<RecordId> },
    Forget { memory: RecordId },
    Restore { forgets: BTreeSet<RecordId> },
}

struct Record { operation: Operation }

impl Record {
    fn entry(&self) -> (r: &Record) ensures r == self { self }
}

fn parents(record: &Record) -> (r: Option<&BTreeSet<RecordId>>)
    ensures
        r.is_some() == (record.operation is Remember),
        r.is_some() ==> *r.unwrap() == record.operation->Remember_supersedes
{
    match &record.operation { Operation::Remember { supersedes } => Some(supersedes), _ => None }
}

spec fn valid(records: &BTreeMap<RecordId, &Record>) -> bool {
    &&& btree_map_inv(records)
    &&& forall|p: Pair| #[trigger] records@.kv_pairs().contains(p) && (p.1.operation is Remember)
        ==> btree_set_wf(&p.1.operation->Remember_supersedes)
    &&& forall|p: Pair| #[trigger] records@.kv_pairs().contains(p) && (p.1.operation is Restore)
        ==> btree_set_wf(&p.1.operation->Restore_forgets)
}

// Compare the referenced IDs independently of each BTreeSet's representation.
enum Delivery {
    Remember(RecordId, Ids),
    Forget(RecordId, RecordId),
    Restore(RecordId, Ids),
}

spec fn deliveries(pairs: Set<Pair>) -> Set<Delivery> {
    pairs.map(|p: Pair| match p.1.operation {
        Operation::Remember { supersedes } => Delivery::Remember(p.0, supersedes@),
        Operation::Forget { memory } => Delivery::Forget(p.0, memory),
        Operation::Restore { forgets } => Delivery::Restore(p.0, forgets@),
    })
}

spec fn memories(pairs: Set<Pair>) -> Set<Memory> {
    deliveries(pairs).filter_map(|d: Delivery| match d {
        Delivery::Remember(id, ids) => Some((id, ids)),
        _ => None,
    })
}

spec fn known(pairs: Set<Pair>) -> Set<RecordId> {
    memories(pairs).map(|m: Memory| m.0)
}

spec fn named_parents(pairs: Set<Pair>) -> Set<RecordId> {
    memories(pairs).map(|m: Memory| m.1).flatten()
}

// The two input maps contain exactly the Remember deliveries after deduplication.
fn same_deliveries(
    a: &BTreeMap<RecordId, &Record>,
    b: &BTreeMap<RecordId, &Record>,
    Ghost(left): Ghost<Seq<Memory>>,
    Ghost(right): Ghost<Seq<Memory>>,
)
    requires
        valid(a), valid(b),
        memories(a@.kv_pairs()) == left.to_set(),
        memories(b@.kv_pairs()) == right.to_set(),
        left.to_set() == right.to_set(),
{
    let (tips_a, replaced_a) = supersession::supersession(a);
    let (tips_b, replaced_b) = supersession::supersession(b);
    assert(tips_a@ == tips_b@);
    assert(replaced_a@ == replaced_b@);
}

spec fn restored(pairs: Set<Pair>) -> Ids {
    deliveries(pairs).filter_map(|d: Delivery| match d {
        Delivery::Restore(_, ids) => Some(ids),
        _ => None,
    }).flatten()
}

spec fn targets(pairs: Set<Pair>, cancelled: Ids) -> Ids {
    deliveries(pairs).filter_map(|d: Delivery| match d {
        Delivery::Forget(id, memory) if !cancelled.contains(id) => Some(memory),
        _ => None,
    })
}

proof fn advance_ids(history: Seq<&RecordId>, id: &RecordId)
    ensures history.push(id).unref().to_set() == history.unref().to_set().insert(*id)
{
    history.unref().lemma_push_to_set_commute(*id);
    assert(history.push(id).unref() =~= history.unref().push(*id));
}

proof fn advance(history: Seq<(&RecordId, &&Record)>, next: (&RecordId, &&Record))
    ensures
        reverse(history.push(next).unref().to_set()) ==
            if next.1.operation is Remember {
                add_edges(reverse(history.unref().to_set()), next.1.operation->Remember_supersedes@, *next.0)
            } else { reverse(history.unref().to_set()) },
        restored(history.push(next).unref().to_set()) ==
            if next.1.operation is Restore {
                restored(history.unref().to_set()).union(next.1.operation->Restore_forgets@)
            } else { restored(history.unref().to_set()) },
        forall|cancelled: Ids| #[trigger] targets(history.push(next).unref().to_set(), cancelled) ==
            if next.1.operation is Forget && !cancelled.contains(*next.0) {
                targets(history.unref().to_set(), cancelled).insert(next.1.operation->Forget_memory)
            } else { targets(history.unref().to_set(), cancelled) },
        known(history.push(next).unref().to_set()) ==
            if next.1.operation is Remember { known(history.unref().to_set()).insert(*next.0) }
            else { known(history.unref().to_set()) },
        named_parents(history.push(next).unref().to_set()) ==
            if next.1.operation is Remember {
                named_parents(history.unref().to_set()).union(next.1.operation->Remember_supersedes@)
            } else { named_parents(history.unref().to_set()) },
{
    broadcast use {
        Set::lemma_filter_map_insert,
        Set::lemma_set_map_insert_commute,
        Set::flatten_insert_union_commute,
    };
    let p = (*next.0, *next.1);
    assert(history.push(next).unref() =~= history.unref().push(p));
    history.unref().lemma_push_to_set_commute(p);
    assert(reverse(history.push(next).unref().to_set()) =~=
        if next.1.operation is Remember {
            add_edges(reverse(history.unref().to_set()), next.1.operation->Remember_supersedes@, *next.0)
        } else { reverse(history.unref().to_set()) });
}

spec fn up(records: Map<RecordId, &Record>) -> Links {
    |id| if records.contains_key(id) && (records[id].operation is Remember) {
        records[id].operation->Remember_supersedes@
    } else { Set::empty() }
}

spec fn down(children: Map<RecordId, Vec<RecordId>>) -> Links {
    |id| if children.contains_key(id) { children[id]@.to_set() } else { Set::empty() }
}

spec fn closed(done: Ids, links: Links, found: Ids) -> bool {
    forall|id| #[trigger] done.contains(id) ==> links(id).subset_of(found)
}

// Every processed ID has all its neighbors in found. Minimality excludes
// unrelated IDs even in a disconnected cycle.
spec fn progress(start: Ids, links: Links, found: Ids, done: Ids) -> bool {
    &&& start.subset_of(found)
    &&& closed(done, links, found)
    &&& forall|s: Ids| start.subset_of(s) && #[trigger] closed(s, links, s) ==> found.subset_of(s)
}

spec fn exact(start: Ids, links: Links, found: Ids) -> bool {
    progress(start, links, found, found)
}

proof fn pop(pending: Seq<RecordId>)
    requires pending.len() > 0
    ensures pending.to_set() == pending.subrange(0, pending.len() - 1).to_set().insert(pending[pending.len()-1]),
{
    assert(pending =~= pending.drop_last().push(pending.last()));
    pending.drop_last().lemma_push_to_set_commute(pending.last());
}

proof fn step(start: Ids, links: Links, found: Ids, done: Ids, id: RecordId, next: Ids, processed: Ids)
    requires
        progress(start, links, found, done),
        found.contains(id),
        next == found.union(links(id)),
        processed.subset_of(done.insert(id)),
    ensures progress(start, links, next, processed)
{
    assert forall|s: Ids| start.subset_of(s) && #[trigger] closed(s, links, s) implies next.subset_of(s) by {
        assert(s.contains(id));
    }
}

spec fn reverse(pairs: Set<Pair>) -> Links {
    |id| memories(pairs).filter_map(|m: Memory| if m.1.contains(id) { Some(m.0) } else { None })
}

spec fn add_edges(links: Links, parents: Ids, child: RecordId) -> Links {
    |id| if parents.contains(id) { links(id).insert(child) } else { links(id) }
}

spec fn suppressed(records: Map<RecordId, &Record>, hidden: Ids) -> bool {
    let pairs = records.kv_pairs();
    exists|roots: Ids| #[trigger] exact(targets(pairs, restored(pairs)), up(records), roots)
        && exact(roots, reverse(pairs), hidden)
}

proof fn unique(start: Ids, links: Links, a: Ids, b: Ids)
    requires exact(start, links, a), exact(start, links, b)
    ensures a == b
{
    assert(a =~= b);
}

fn same_resolution(
    a: &BTreeMap<RecordId, &Record>,
    b: &BTreeMap<RecordId, &Record>,
    Ghost(left): Ghost<Seq<Delivery>>,
    Ghost(right): Ghost<Seq<Delivery>>,
)
    requires
        valid(a), valid(b),
        deliveries(a@.kv_pairs()) == left.to_set(),
        deliveries(b@.kv_pairs()) == right.to_set(),
        left.to_set() == right.to_set(),
{
    let (tips_a, replaced_a) = supersession::supersession(a);
    let (tips_b, replaced_b) = supersession::supersession(b);
    let hidden_a = forget::suppression(a);
    let hidden_b = forget::suppression(b);
    proof {
        broadcast use Set::lemma_map_contains;
        assert forall|id| #[trigger] up(a@)(id) == up(b@)(id) by {
            if a@.contains_key(id) && a@[id].operation is Remember {
                assert(a@.kv_pairs().contains((id, a@[id])));
                assert(deliveries(a@.kv_pairs()).contains(Delivery::Remember(id, up(a@)(id))));
            }
            if b@.contains_key(id) && b@[id].operation is Remember {
                assert(b@.kv_pairs().contains((id, b@[id])));
                assert(deliveries(b@.kv_pairs()).contains(Delivery::Remember(id, up(b@)(id))));
            }
        }
        assert(up(a@) =~= up(b@));
        let pairs = a@.kv_pairs();
        let start = targets(pairs, restored(pairs));
        let x = choose|x: Ids| exact(start, up(a@), x) && exact(x, reverse(pairs), hidden_a@);
        let y = choose|y: Ids| exact(start, up(a@), y) && exact(y, reverse(pairs), hidden_b@);
        unique(start, up(a@), x, y);
        unique(x, reverse(pairs), hidden_a@, hidden_b@);
        let reported_a = hidden_a@.intersect(tips_a@.union(replaced_a@));
        let reported_b = hidden_b@.intersect(tips_b@.union(replaced_b@));
        assert(reported_a =~= hidden_a@.intersect(known(pairs)));
        assert(reported_a == reported_b);
        assert(tips_a@.difference(reported_a) =~= tips_a@.difference(hidden_a@));
        assert(tips_a@.difference(reported_a) == tips_b@.difference(reported_b));
        assert(replaced_a@ == replaced_b@);
    }
}
}
