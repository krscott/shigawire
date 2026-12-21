use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use shigawire::project::Recall;
use shigawire::resolve::{Resolution, resolve};
use shigawire::storage::{Checkpoint, Database, Error};
use shigawire::{Author, Capture, Operation, Record, RecordId, Scope};

#[cfg(unix)]
mod keyword;
#[cfg(unix)]
pub use keyword::Keyword;
pub mod audit;

#[derive(clap::Args)]
pub struct Projects {
    /// Replace the current Git project with this exact key. Always include global memories.
    #[arg(long)]
    project: Option<String>,
    /// Also include this project (repeatable).
    #[arg(long)]
    include_project: Vec<String>,
    /// Include every project.
    #[arg(long, conflicts_with_all = ["project", "include_project"])]
    all_projects: bool,
}

#[derive(clap::Args)]
pub struct Options {
    #[command(flatten)]
    projects: Projects,
    /// Print full memories as JSON (one object for show, an array otherwise).
    #[arg(long)]
    json: bool,
}

impl Projects {
    fn selection(&self) -> Result<Recall, &'static str> {
        if self.all_projects {
            return Ok(Recall::All);
        }
        let mut recall = Recall::current(Path::new("."), self.project.as_deref())?;
        for project in &self.include_project {
            recall.include(project)?;
        }
        Ok(recall)
    }

    pub fn check_visible(&self, db: &Database, id: RecordId) -> Result<(), String> {
        let selection = self.selection()?;
        let records = history(db)?;
        find(&visible(&records, &selection)?, id)?;
        Ok(())
    }

    pub fn check_forgets(&self, db: &Database, ids: &BTreeSet<RecordId>) -> Result<(), String> {
        let selection = self.selection()?;
        let records = history(db)?;
        let active = forgotten(&records, &selection)?
            .into_iter()
            .flat_map(|m| m.forget_ids)
            .collect();
        if !ids.is_subset(&active) {
            return Err(
                "expected active Forget IDs in the selected projects. See 'shigawire forgotten'"
                    .into(),
            );
        }
        Ok(())
    }

    pub fn correction_scope(
        &self,
        db: &Database,
        parents: &BTreeSet<RecordId>,
        requested: Option<Scope>,
    ) -> Result<Scope, String> {
        let selection = self.selection()?;
        let records = history(db)?;
        let mut selected = visible(&records, &selection)?;
        selected.retain(|m| parents.contains(&m.id));
        if selected.len() != parents.len() {
            return Err("one or more IDs are not visible in the selected projects".into());
        }
        if let Some(scope) = requested {
            return Ok(scope);
        }
        let first = selected.first().ok_or("provide at least one --id")?.scope;
        if selected.iter().any(|m| m.scope != first) {
            return Err("different scopes require --global or --to-project".into());
        }
        Ok(first.clone())
    }
}

impl Options {
    pub fn forgotten(self) -> Result<(), String> {
        let selection = self.projects.selection()?;
        let records = history(&super::database()?)?;
        let memories = forgotten(&records, &selection)?;
        let mut out = io::stdout().lock();
        let result = if self.json {
            json_list(&mut out, &memories)
        } else {
            memories.iter().try_for_each(|m| {
                m.memory.summary(&mut out)?;
                for id in &m.forget_ids {
                    writeln!(out, "  Forget: {}", id.0)?;
                }
                Ok(())
            })
        };
        result.map_err(|e| format!("cannot write output: {e}"))
    }

    pub fn run(self, id: Option<RecordId>) -> Result<(), String> {
        let selection = self.projects.selection()?;
        let records = history(&super::database()?)?;
        let memories = visible(&records, &selection)?;
        let mut out = io::stdout().lock();
        let result = match id {
            Some(id) => {
                let memory = find(&memories, id)?;
                if self.json {
                    writeln!(out, "{}", json(memory))
                } else {
                    memory.show(&mut out)
                }
            }
            None if self.json => json_list(&mut out, &memories),
            None => memories.iter().try_for_each(|m| m.summary(&mut out)),
        };
        result.map_err(|e| format!("cannot write output: {e}"))
    }
}

fn history(db: &Database) -> Result<Vec<Record>, String> {
    let mut records = Vec::new();
    let mut checkpoint = Checkpoint::default();
    loop {
        let (count, next) = db
            .read_changes::<Error>(&checkpoint, 32.try_into().unwrap(), |r| {
                records.push(r);
                Ok(())
            })
            .map_err(|e| format!("cannot read local history: {e}"))?;
        if count == 0 {
            return Ok(records);
        }
        checkpoint = next;
    }
}

// Expose only this memory, including when its parents are outside the selection.
#[derive(Serialize)]
struct Memory<'a> {
    id: RecordId,
    capture: &'a Capture,
    author: Author,
    scope: &'a Scope,
    markdown: &'a str,
}

fn find<'a, 'r>(memories: &'a [Memory<'r>], id: RecordId) -> Result<&'a Memory<'r>, &'static str> {
    memories
        .iter()
        .find(|m| m.id == id)
        .ok_or("no visible memory with that ID in the selected projects")
}

fn resolution(records: &[Record]) -> Result<Resolution, String> {
    resolve(records).map_err(|_| format!("cannot resolve local history: {}", Error::Conflict))
}

fn visible<'a>(records: &'a [Record], selection: &Recall) -> Result<Vec<Memory<'a>>, String> {
    Ok(selected(records, selection, resolution(records)?.visible))
}

#[derive(Serialize)]
struct Forgotten<'a> {
    #[serde(flatten)]
    memory: Memory<'a>,
    forget_ids: BTreeSet<RecordId>,
}

fn forgotten<'a>(records: &'a [Record], selection: &Recall) -> Result<Vec<Forgotten<'a>>, String> {
    let hidden = selected(records, selection, resolution(records)?.hidden);
    // A Forget ID is actionable only through its own target, even if its
    // effects extend to memories in other projects.
    let mut restored = BTreeSet::new();
    for record in records {
        if let Operation::Restore { forgets } = &record.entry().operation {
            restored.extend(forgets.iter().copied());
        }
    }
    let mut active = BTreeMap::<_, BTreeSet<_>>::new();
    for record in records {
        let entry = record.entry();
        if let Operation::Forget { memory } = entry.operation
            && !restored.contains(&entry.id)
        {
            active.entry(memory).or_default().insert(entry.id);
        }
    }
    Ok(hidden
        .into_iter()
        .map(|memory| Forgotten {
            forget_ids: active.remove(&memory.id).unwrap_or_default(),
            memory,
        })
        .collect())
}

fn selected<'a>(
    records: &'a [Record],
    selection: &Recall,
    mut ids: BTreeSet<RecordId>,
) -> Vec<Memory<'a>> {
    let mut memories: Vec<_> = records
        .iter()
        .filter_map(Memory::from_record)
        .filter(|m| ids.remove(&m.id) && selection.matches(m.scope))
        .collect();
    memories.sort_unstable_by_key(|m| (Reverse(m.capture.captured_at_ms), m.id));
    memories
}

impl<'a> Memory<'a> {
    fn from_record(record: &'a Record) -> Option<Self> {
        let entry = record.entry();
        let Operation::Remember {
            author,
            scope,
            markdown,
            ..
        } = &entry.operation
        else {
            return None;
        };
        Some(Self {
            id: entry.id,
            capture: &entry.capture,
            author: *author,
            scope,
            markdown,
        })
    }

    fn heading(&self) -> String {
        format!(
            "{}  {}  {}",
            date(self.capture.captured_at_ms),
            self.id.0,
            json(self.scope)
        )
    }

    fn summary(&self, out: &mut impl Write) -> io::Result<()> {
        let mut chars = self.markdown.trim_start().chars();
        let preview: String = chars
            .by_ref()
            .take(80)
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .collect();
        let more = if chars.next().is_some() { "…" } else { "" };
        writeln!(out, "{}  {}{more}", self.heading(), safe(&preview))
    }

    fn show(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(out, "{}", self.heading())?;
        writeln!(
            out,
            "Author: {}  Authorization: {}  Activity: {}",
            json(&self.author),
            json(&self.capture.authorization),
            self.capture.activity_id.0
        )?;
        for source in &self.capture.sources {
            writeln!(out, "Source: {}", json(source))?;
            if let Some(link) = crate::origin::t3_link(source) {
                writeln!(out, "T3: {link}")?;
            }
        }
        writeln!(out)?;
        for line in self.markdown.lines() {
            writeln!(out, "  {}", safe(line))?;
        }
        Ok(())
    }
}

// Bound the extra space for serialization to one memory.
fn json_list(out: &mut impl Write, memories: &[impl Serialize]) -> io::Result<()> {
    write!(out, "[")?;
    for (index, memory) in memories.iter().enumerate() {
        if index != 0 {
            write!(out, ",")?;
        }
        write!(out, "{}", json(memory))?;
    }
    writeln!(out, "]")
}

fn json(value: &impl Serialize) -> String {
    safe(&serde_json::to_string(value).expect("memory fields serialize as JSON"))
}

// JSON already escapes C0 controls. Also neutralize C1, line separators and
// directional formatting in both formats using JSON-compatible escapes.
fn safe(text: &str) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            write!(result, "\\u{:04x}", c as u32).unwrap();
        } else {
            result.push(c);
        }
    }
    result
}

// UTC civil date. The Gregorian leap-year pattern repeats every 400 years.
fn date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let mut year = 1970 + days.div_euclid(146_097) * 400;
    let mut day = days.rem_euclid(146_097);
    loop {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let february = if leap { 29 } else { 28 };
        let length = if leap { 366 } else { 365 };
        if day < length {
            let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            for (index, days) in months.into_iter().enumerate() {
                if day < days {
                    return format!("{year:04}-{:02}-{:02}", index + 1, day + 1);
                }
                day -= days;
            }
        }
        day -= length;
        year += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_dates() {
        assert_eq!(date(-1), "1969-12-31");
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400_000), "2000-02-29");
        assert_eq!(date(4_107_542_400_000), "2100-03-01");
    }

    #[test]
    fn resolve_before_filtering_and_preserve_concurrent_tips_once() {
        let records: Vec<Record> = serde_json::from_str(include_str!("fixtures/v1.json")).unwrap();
        let global = Recall::Projects(Default::default());
        assert!(visible(&records, &global).unwrap().is_empty());
        assert!(visible(&records[1..], &Recall::All).unwrap().is_empty());

        let tip = &records[2];
        let other =
            Record::new(tip.entry().capture.clone(), tip.entry().operation.clone()).unwrap();
        let mut expected = [tip.entry().id, other.entry().id];
        expected.sort();
        let mut history = records;
        history.extend([other.clone(), other]);
        for _ in 0..2 {
            let selected = visible(&history, &Recall::All).unwrap();
            assert_eq!(selected.iter().map(|m| m.id).collect::<Vec<_>>(), expected);
            history.reverse();
        }
    }

    #[test]
    fn untrusted_text_is_inert_and_round_trips_through_json() {
        let text = "a\u{1b}[2J\r\nb\u{9b}1m\u{202e}c";
        let records: Vec<Record> = serde_json::from_str(include_str!("fixtures/v1.json")).unwrap();
        let mut capture = records[2].entry().capture.clone();
        capture.sources[0].machine = Some(text.into());
        let memory = Memory {
            id: records[2].entry().id,
            capture: &capture,
            author: Author::User,
            scope: &Scope::Projects(["a\u{202e}b".into()].into()),
            markdown: text,
        };
        let mut human = Vec::new();
        memory.summary(&mut human).unwrap();
        memory.show(&mut human).unwrap();
        let output = json(&memory);
        for rendered in [std::str::from_utf8(&human).unwrap(), &output] {
            assert!(!rendered.contains(['\u{1b}', '\u{9b}', '\r', '\u{202e}']));
        }
        let value: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["markdown"], text);
        assert_eq!(value["capture"]["sources"][0]["machine"], text);
    }
}
