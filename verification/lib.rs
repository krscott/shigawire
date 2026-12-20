#![feature(proc_macro_hygiene)]

use std::collections::{BTreeMap, BTreeSet};
use vstd::prelude::*;
use vstd::std_specs::btree::*;

#[path = "../src/resolve/supersession.rs"]
mod supersession;

type RecordId = u128;
type Record = Option<BTreeSet<RecordId>>;
type Pair<'a> = (RecordId, &'a Record);
type Memory = (RecordId, Set<RecordId>);

verus! {

fn parents(record: &Record) -> (r: Option<&BTreeSet<RecordId>>)
    ensures r.is_some() == record.is_some(), r.is_some() ==> *r.unwrap() == record.unwrap()
{
    record.as_ref()
}

spec fn valid(records: &BTreeMap<RecordId, &Record>) -> bool {
    &&& btree_map_wf(records)
    &&& forall|p: Pair| #[trigger] records@.kv_pairs().contains(p) && p.1.is_some()
        ==> btree_set_wf(&p.1.unwrap())
}

spec fn memories(pairs: Set<Pair>) -> Set<Memory> {
    pairs.filter_map(|p: Pair| if p.1.is_some() { Some((p.0, p.1.unwrap()@)) } else { None })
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

proof fn advance(history: Seq<(&RecordId, &&Record)>, next: (&RecordId, &&Record))
    ensures
        known(history.push(next).unref().to_set()) ==
            if next.1.is_some() { known(history.unref().to_set()).insert(*next.0) }
            else { known(history.unref().to_set()) },
        named_parents(history.push(next).unref().to_set()) ==
            if next.1.is_some() { named_parents(history.unref().to_set()).union(next.1.unwrap()@) }
            else { named_parents(history.unref().to_set()) },
{
    broadcast use {
        Set::lemma_filter_map_insert,
        Set::lemma_set_map_insert_commute,
        Set::flatten_insert_union_commute,
    };
    let p = (*next.0, *next.1);
    assert(history.push(next).unref() =~= history.unref().push(p));
    history.unref().lemma_push_to_set_commute(p);
}

}
