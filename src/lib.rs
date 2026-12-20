//! Immutable memory operations. Serialize and deserialize [`Record`] as JSON.
//! V1 rejects unknown fields and variants. Changes to visibility semantics
//! require a new version so older readers fail closed.

pub mod resolve;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::NonNilUuid;

pub mod storage;

/// One submission. Independent captures of identical text have distinct IDs.
/// Retry by retaining the record, including its ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Versioned")]
pub struct Record(Versioned);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "version", rename_all = "snake_case")]
enum Versioned {
    V1(Entry),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RecordId(pub NonNilUuid);

/// Generate once per invocation and share across its independent submissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityId(pub NonNilUuid);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: RecordId,
    pub capture: Capture,
    pub operation: Operation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub activity_id: ActivityId,
    /// UTC milliseconds since the Unix epoch. Does not establish causal order.
    pub captured_at_ms: i64,
    pub authorization: Authorization,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Authorization {
    Requested,
    Approved,
    Autonomous,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t3_environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t3_thread: Option<String>,
    /// Identifies a specific message or session item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// Standalone citation for a web page, pull request, issue or document.
    /// Stored as nonblank text without parsing or fetching it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    /// Standalone Markdown, optionally correcting or consolidating earlier memories.
    Remember {
        markdown: String,
        author: Author,
        scope: Scope,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        supersedes: BTreeSet<RecordId>,
    },
    /// Target the history containing this memory.
    Forget { memory: RecordId },
    /// Only these observed forget operations are undone. Unseen forgets still apply.
    Restore { forgets: BTreeSet<RecordId> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    User,
    Agent,
    AgentInference,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    /// Caller-supplied canonical project identities, compared exactly.
    Projects(BTreeSet<String>),
}

impl Record {
    pub fn new(capture: Capture, operation: Operation) -> Result<Self, &'static str> {
        Self::try_from(Versioned::V1(Entry {
            id: RecordId(NonNilUuid::new_v4()),
            capture,
            operation,
        }))
    }

    pub fn entry(&self) -> &Entry {
        let Versioned::V1(entry) = &self.0;
        entry
    }
}

impl TryFrom<Versioned> for Record {
    type Error = &'static str;

    fn try_from(versioned: Versioned) -> Result<Self, Self::Error> {
        let Versioned::V1(entry) = &versioned;
        for source in &entry.capture.sources {
            source.validate()?;
        }

        // References may arrive later. Only check facts known from this record.
        let references_self = match &entry.operation {
            Operation::Remember {
                markdown,
                scope,
                supersedes,
                ..
            } => {
                if markdown.trim().is_empty() {
                    return Err("memory Markdown cannot be blank");
                }
                if let Scope::Projects(projects) = scope {
                    if projects.is_empty() {
                        return Err("project scope requires at least one project");
                    }
                    if projects
                        .iter()
                        .any(|p| p.is_empty() || p.trim() != p || p.contains(char::is_control))
                    {
                        return Err(
                            "project identities cannot be empty, padded or contain control characters",
                        );
                    }
                }
                supersedes.contains(&entry.id)
            }
            Operation::Forget { memory } => *memory == entry.id,
            Operation::Restore { forgets } => {
                if forgets.is_empty() {
                    return Err("restore requires at least one forget ID");
                }
                forgets.contains(&entry.id)
            }
        };
        if references_self {
            return Err("a record cannot reference itself");
        }
        Ok(Self(versioned))
    }
}

impl Source {
    fn validate(&self) -> Result<(), &'static str> {
        let fields = [
            &self.machine,
            &self.harness,
            &self.model,
            &self.native_session,
            &self.t3_environment,
            &self.t3_thread,
            &self.item_id,
            &self.reference,
        ];
        if fields.iter().all(|field| field.is_none()) {
            return Err("source requires at least one field");
        }
        if fields.into_iter().flatten().any(|s| s.trim().is_empty()) {
            return Err("source fields cannot be blank");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
