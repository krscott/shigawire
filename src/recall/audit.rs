use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use serde::Serialize;
use shigawire::project::Recall;
use shigawire::{ActivityId, Operation, Record, RecordId, Scope};

use super::{Projects, date, history, json, json_list, resolution, safe};

#[derive(clap::Args)]
pub struct Options {
    #[command(flatten)]
    projects: Projects,
    /// Also print text of memories currently hidden by forgetting.
    #[arg(long)]
    include_forgotten: bool,
    /// Print an array of operations as JSON.
    #[arg(long)]
    json: bool,
}

pub enum Query {
    History(RecordId),
    Activity(Option<ActivityId>),
}

impl Options {
    pub fn run(self, query: Query) -> Result<(), String> {
        let selection = self.projects.selection()?;
        let records = history(&crate::database()?)?;
        let events = events(&records, &selection, query, self.include_forgotten)?;
        let mut out = io::stdout().lock();
        if self.json {
            json_list(&mut out, &events)
        } else {
            events.iter().try_for_each(|event| event.show(&mut out))
        }
        .map_err(|e| format!("cannot write output: {e}"))
    }
}

// Only project the fields needed for inspection. In particular, free-form
// sources on a Restore may describe targets in several different projects.
#[derive(Serialize)]
struct Event<'a> {
    id: RecordId,
    activity_id: ActivityId,
    captured_at_ms: i64,
    #[serde(flatten)]
    change: Change<'a>,
}

#[derive(Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Change<'a> {
    Remember(Version<'a>),
    Correct(Version<'a>),
    Forget { memory: RecordId },
    Restore { forgets: Vec<RecordId> },
}

#[derive(Serialize)]
struct Version<'a> {
    scope: Scope,
    supersedes: Vec<RecordId>,
    superseded: bool,
    forgotten: bool,
    markdown: Option<&'a str>,
}

// Traverse both ways, including through unselected versions. Shared missing
// parent IDs still connect known siblings. Filter the result before display.
fn connected(records: &[Record], root: RecordId) -> BTreeSet<RecordId> {
    let mut links = BTreeMap::<_, Vec<_>>::new();
    for entry in records.iter().map(Record::entry) {
        if let Operation::Remember { supersedes, .. } = &entry.operation {
            for parent in supersedes {
                links.entry(entry.id).or_default().push(*parent);
                links.entry(*parent).or_default().push(entry.id);
            }
        }
    }
    let mut pending = vec![root];
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if seen.insert(id)
            && let Some(neighbors) = links.remove(&id)
        {
            pending.extend(neighbors);
        }
    }
    seen
}

fn events<'a>(
    records: &'a [Record],
    selection: &Recall,
    query: Query,
    include_forgotten: bool,
) -> Result<Vec<Event<'a>>, String> {
    let state = resolution(records)?;
    let entries: BTreeMap<_, _> = records.iter().map(|r| (r.entry().id, r.entry())).collect();
    let mut memories = BTreeSet::new();
    for (&id, entry) in &entries {
        if let Operation::Remember { scope, .. } = &entry.operation
            && selection.matches(scope)
        {
            memories.insert(id);
        }
    }
    if let Query::History(root) = query {
        if !memories.contains(&root) {
            return Err("no memory with that ID in the selected projects".into());
        }
        let related = connected(records, root);
        memories.retain(|id| related.contains(id));
    }

    // Determine target eligibility before applying the activity filter.
    let mut selected_forgets = BTreeSet::new();
    for (&id, entry) in &entries {
        if let Operation::Forget { memory } = entry.operation
            && memories.contains(&memory)
        {
            selected_forgets.insert(id);
        }
    }
    let mut events = Vec::new();
    for (id, entry) in entries {
        let activity_id = entry.capture.activity_id;
        if let Query::Activity(Some(filter)) = query
            && activity_id != filter
        {
            continue;
        }
        let change = match &entry.operation {
            Operation::Remember {
                scope,
                markdown,
                supersedes,
                ..
            } if memories.contains(&id) => {
                let forgotten = state.hidden.contains(&id);
                let scope = match (scope, selection) {
                    (Scope::Projects(keys), Recall::Projects(selected)) => {
                        Scope::Projects(keys & selected)
                    }
                    _ => scope.clone(),
                };
                let version = Version {
                    scope,
                    supersedes: supersedes.intersection(&memories).copied().collect(),
                    superseded: state.superseded.contains(&id),
                    forgotten,
                    markdown: (!forgotten || include_forgotten).then_some(markdown),
                };
                if supersedes.is_empty() {
                    Change::Remember(version)
                } else {
                    Change::Correct(version)
                }
            }
            Operation::Forget { memory } if selected_forgets.contains(&id) => {
                Change::Forget { memory: *memory }
            }
            Operation::Restore { forgets } => {
                let forgets: Vec<_> = forgets.intersection(&selected_forgets).copied().collect();
                if forgets.is_empty() {
                    continue;
                }
                Change::Restore { forgets }
            }
            _ => continue,
        };
        events.push(Event {
            id,
            activity_id,
            captured_at_ms: entry.capture.captured_at_ms,
            change,
        });
    }
    events.sort_unstable_by_key(|e| (e.captured_at_ms, e.id));
    if let Query::Activity(None) = query {
        let mut first = BTreeMap::new();
        for (index, event) in events.iter().enumerate() {
            first.entry(event.activity_id.0).or_insert(index);
        }
        events.sort_by_key(|e| first[&e.activity_id.0]);
    }
    Ok(events)
}

impl Event<'_> {
    fn show(&self, out: &mut impl Write) -> io::Result<()> {
        write!(
            out,
            "{}  {}  Activity: {}  ",
            date(self.captured_at_ms),
            self.id.0,
            self.activity_id.0
        )?;
        match &self.change {
            Change::Remember(version) => version.show(out, "Remember"),
            Change::Correct(version) => version.show(out, "Correct"),
            Change::Forget { memory } => writeln!(out, "Forget {}", memory.0),
            Change::Restore { forgets } => {
                writeln!(out, "Restore")?;
                for id in forgets {
                    writeln!(out, "  Forget: {}", id.0)?;
                }
                Ok(())
            }
        }
    }
}

impl Version<'_> {
    fn show(&self, out: &mut impl Write, operation: &str) -> io::Result<()> {
        write!(out, "{operation} {}", json(&self.scope))?;
        if self.superseded {
            write!(out, " [superseded]")?;
        }
        if self.forgotten {
            write!(out, " [forgotten]")?;
        }
        writeln!(out)?;
        for id in &self.supersedes {
            writeln!(out, "  Supersedes: {}", id.0)?;
        }
        if let Some(text) = self.markdown {
            for line in text.lines() {
                writeln!(out, "  | {}", safe(line))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_or_unselected_targets_do_not_disclose_ids() {
        let [restore, forget, correction, _, original]: [Record; 5] =
            serde_json::from_str(include_str!("../fixtures/v1.json")).unwrap();
        let maps = Recall::Projects(["example.org/team/maps".to_owned()].into());
        let query = || Query::History(correction.entry().id);
        let mut private = json!(original);
        private["operation"]["remember"]["scope"] = json!({"projects":["private"]});
        for records in [
            vec![correction.clone(), forget.clone()],
            vec![
                correction.clone(),
                forget.clone(),
                serde_json::from_value(private).unwrap(),
            ],
        ] {
            let result = events(&records, &maps, query(), false).unwrap();
            assert_eq!(result.len(), 1);
            let row = json!(result[0]);
            assert_eq!(row["id"], json!(correction.entry().id));
            assert_eq!(row["forgotten"], true);
            assert_eq!(row["markdown"], serde_json::Value::Null);
            assert_eq!(row["supersedes"], json!([]));
        }
        let records = [restore, forget, correction];
        let result = events(&records, &maps, Query::Activity(None), false).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(json!(result[0])["forgotten"], false);
    }

    #[test]
    fn group_after_filtering_and_order_ties_by_id() {
        let mut records: Vec<Record> =
            serde_json::from_str(include_str!("../fixtures/v1.json")).unwrap();
        let mut restore = json!(records[0]);
        restore["capture"]["activity_id"] = json!(records[4].entry().capture.activity_id);
        records[0] = serde_json::from_value(restore).unwrap();
        records.push(records[3].clone());
        let result = events(&records, &Recall::All, Query::Activity(None), false).unwrap();
        assert_eq!(
            result.iter().map(|event| event.id).collect::<Vec<_>>(),
            [4, 3, 0, 2, 1].map(|i| records[i].entry().id)
        );
        let group = records[0].entry().capture.activity_id;
        let filtered = events(&records, &Recall::All, Query::Activity(Some(group)), false).unwrap();
        assert_eq!(json!(filtered), json!(result[..3]));
        assert_eq!(
            json!(filtered[2])["forgets"],
            json!([records[1].entry().id])
        );
    }
}
