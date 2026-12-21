use std::collections::BTreeSet;
use std::env;
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::SystemTime;

use clap::{CommandFactory, Parser, Subcommand};
use shigawire::storage::{Database, Error};
use shigawire::{
    ActivityId, Author, Authorization, Capture, Operation, Record, RecordId, Scope, Source,
};
use uuid::NonNilUuid;

mod recall;

/// Shigawire is an offline-first personal knowledge base.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Save one Markdown memory in local CouchDB.
    Remember {
        /// Canonical project key (repeatable). Defaults to global even inside Git.
        #[arg(long)]
        project: Vec<String>,
        #[command(flatten)]
        input: Box<Input>,
    },
    /// Replace visible memories with one new memory. Inherit their scope if it matches.
    Correct {
        /// Visible memory UUID to supersede (repeat for each memory).
        #[arg(long, required = true)]
        id: Vec<String>,
        /// Make the replacement global.
        #[arg(long, conflicts_with = "to_project")]
        global: bool,
        /// Set the replacement's exact project keys (repeatable).
        #[arg(long, value_name = "KEY")]
        to_project: Vec<String>,
        #[command(flatten)]
        input: Box<Input>,
        #[command(flatten, next_help_heading = "Find memories to replace")]
        projects: recall::Projects,
    },
    /// Hide a visible memory and related corrections without deleting records.
    Forget {
        /// Memory UUID returned by remember or correct.
        id: String,
        #[command(flatten)]
        capture: Box<CaptureArgs>,
        #[command(flatten, next_help_heading = "Find the memory")]
        projects: recall::Projects,
    },
    /// List hidden memories and active Forget IDs on their direct targets.
    Forgotten(recall::Options),
    /// Inspect a memory's local correction history, including concurrent branches.
    History {
        /// Memory UUID, including a superseded version.
        id: String,
        #[command(flatten)]
        options: recall::audit::Options,
    },
    /// Inspect locally saved operations grouped by activity, oldest first.
    Activity {
        /// Limit results to this activity UUID.
        #[arg(long)]
        activity_id: Option<String>,
        #[command(flatten)]
        options: recall::audit::Options,
    },
    /// Undo only the named Forget operations. Other Forgets still apply.
    Restore {
        /// Active Forget UUID from forget or forgotten (repeatable).
        #[arg(long, required = true, value_name = "ID")]
        forget: Vec<String>,
        #[command(flatten)]
        capture: Box<CaptureArgs>,
        #[command(flatten, next_help_heading = "Find Forget targets")]
        projects: recall::Projects,
    },
    /// Show one visible memory with its sources.
    Show {
        /// Memory UUID returned by remember or correct.
        id: String,
        #[command(flatten)]
        options: recall::Options,
    },
    /// List visible memories, newest first.
    List(recall::Options),
}

#[derive(clap::Args)]
struct Input {
    /// UTF-8 text up to 1 MiB. Omit to read private or multiline text from stdin.
    markdown: Option<String>,
    /// Who wrote the memory: user, agent or agent-inference.
    #[arg(long, default_value = "user")]
    author: String,
    #[command(flatten)]
    capture: CaptureArgs,
}

#[derive(clap::Args)]
#[command(
    after_help = "Set SHIGAWIRE_DATABASE_URL, SHIGAWIRE_USERNAME and SHIGAWIRE_PASSWORD_FILE for local CouchDB."
)]
struct CaptureArgs {
    /// Print a JSON object with id and activity_id.
    #[arg(long)]
    json: bool,
    /// How capture was authorized: requested, approved or autonomous.
    #[arg(long, default_value = "requested")]
    authorization: String,
    /// Group related submissions under one non-nil UUID.
    #[arg(long)]
    activity_id: Option<String>,
    /// Cite a document or URL without fetching it (repeatable).
    #[arg(long)]
    source: Vec<String>,
    #[command(flatten)]
    origin: Origin,
}

/// Optional provenance for a single session item.
#[derive(clap::Args)]
#[command(next_help_heading = "Session source")]
struct Origin {
    /// Machine where the memory originated.
    #[arg(long)]
    machine: Option<String>,
    /// Agent application or runtime.
    #[arg(long)]
    harness: Option<String>,
    /// Model that produced the memory.
    #[arg(long)]
    model: Option<String>,
    /// Session ID assigned by the harness.
    #[arg(long)]
    native_session: Option<String>,
    /// T3 environment ID for the thread.
    #[arg(long)]
    t3_environment: Option<String>,
    /// T3 thread ID.
    #[arg(long)]
    t3_thread: Option<String>,
    /// Specific message or session item ID.
    #[arg(long)]
    item_id: Option<String>,
}

fn markdown(input: Option<String>) -> Result<String, &'static str> {
    const LIMIT: usize = 1024 * 1024;
    let bytes = match input {
        Some(text) => text.into_bytes(),
        None if io::stdin().is_terminal() => return Err("provide Markdown or pipe it to stdin"),
        None => {
            let mut bytes = Vec::new();
            io::stdin()
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "could not read Markdown from stdin")?;
            bytes
        }
    };
    if bytes.len() > LIMIT {
        return Err("Markdown exceeds 1 MiB");
    }
    String::from_utf8(bytes).map_err(|_| "Markdown must be UTF-8")
}

fn memory_id(id: &str) -> Result<RecordId, &'static str> {
    record_id(id).ok_or("expected a non-nil memory UUID")
}

fn record_id(id: &str) -> Option<RecordId> {
    NonNilUuid::new(id.parse().ok()?).map(RecordId)
}

fn activity_id(id: &str) -> Result<ActivityId, &'static str> {
    id.parse()
        .ok()
        .and_then(NonNilUuid::new)
        .map(ActivityId)
        .ok_or("--activity-id must be a non-nil UUID")
}

struct Draft {
    capture: Capture,
    author: Author,
    markdown: String,
}

impl Input {
    fn read(self) -> Result<Draft, &'static str> {
        let author = match self.author.as_str() {
            "user" => Author::User,
            "agent" => Author::Agent,
            "agent-inference" => Author::AgentInference,
            _ => return Err("--author must be user, agent or agent-inference"),
        };
        let metadata = self.capture.parse()?;
        let markdown = markdown(self.markdown)?;
        if markdown.trim().is_empty() {
            return Err("memory Markdown cannot be blank");
        }
        Ok(Draft {
            author,
            markdown,
            capture: metadata.capture()?,
        })
    }
}

struct Metadata {
    activity_id: ActivityId,
    authorization: Authorization,
    sources: Vec<Source>,
}

impl CaptureArgs {
    fn parse(self) -> Result<Metadata, &'static str> {
        let authorization = match self.authorization.as_str() {
            "requested" => Authorization::Requested,
            "approved" => Authorization::Approved,
            "autonomous" => Authorization::Autonomous,
            _ => return Err("--authorization must be requested, approved or autonomous"),
        };
        let activity_id = match self.activity_id {
            Some(id) => activity_id(&id)?,
            None => ActivityId(NonNilUuid::new_v4()),
        };
        let origin = Source {
            machine: self.origin.machine,
            harness: self.origin.harness,
            model: self.origin.model,
            native_session: self.origin.native_session,
            t3_environment: self.origin.t3_environment,
            t3_thread: self.origin.t3_thread,
            item_id: self.origin.item_id,
            reference: None,
        };
        let mut sources = Vec::new();
        if origin != Source::default() {
            sources.push(origin);
        }
        sources.extend(self.source.into_iter().map(|reference| Source {
            reference: Some(reference),
            ..Source::default()
        }));
        Ok(Metadata {
            activity_id,
            authorization,
            sources,
        })
    }
}

impl Metadata {
    fn capture(self) -> Result<Capture, &'static str> {
        let captured_at_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| "system clock precedes the Unix epoch")?
            .as_millis()
            .try_into()
            .map_err(|_| "system clock out of range")?;
        Ok(Capture {
            activity_id: self.activity_id,
            captured_at_ms,
            authorization: self.authorization,
            sources: self.sources,
        })
    }
}

impl Draft {
    fn record(self, scope: Scope, supersedes: BTreeSet<RecordId>) -> Result<Record, &'static str> {
        Record::new(
            self.capture,
            Operation::Remember {
                markdown: self.markdown,
                author: self.author,
                scope,
                supersedes,
            },
        )
    }
}

fn database() -> Result<Database, String> {
    let url = env::var("SHIGAWIRE_DATABASE_URL").map_err(|_| "set SHIGAWIRE_DATABASE_URL")?;
    let username = env::var("SHIGAWIRE_USERNAME").map_err(|_| "set SHIGAWIRE_USERNAME")?;
    let file = env::var_os("SHIGAWIRE_PASSWORD_FILE").ok_or("set SHIGAWIRE_PASSWORD_FILE")?;
    Database::new(&url, &username, Path::new(&file)).map_err(|error| error.to_string())
}

#[derive(Debug)]
enum Failure {
    Rejected(String),
    CheckDocument(String),
}

impl From<&'static str> for Failure {
    fn from(message: &'static str) -> Self {
        Self::Rejected(message.into())
    }
}

fn persist(
    record: &Record,
    mut create: impl FnMut(&Record) -> Result<(), Error>,
) -> Result<(), Failure> {
    // Size errors can also come from reading the response after a PUT.
    match create(record) {
        Ok(()) => return Ok(()),
        Err(Error::Transport | Error::Unconfirmed | Error::TooLarge) => (),
        Err(Error::Http(status)) if !status.is_client_error() => (),
        Err(error) => return Err(Failure::Rejected(error.to_string())),
    }
    create(record).map_err(|error| {
        let reason = match error {
            Error::Transport => "check the local CouchDB service".to_owned(),
            Error::Unconfirmed => "no valid acknowledgement".to_owned(),
            other => other.to_string(),
        };
        Failure::CheckDocument(format!(
            "write unconfirmed after retry ({reason}). Check local CouchDB for document {} before resubmitting. A new invocation can create a duplicate.",
            record.entry().id.0
        ))
    })
}

fn save(db: Database, record: Record, json: bool) -> Result<(), Failure> {
    persist(&record, |record| db.create(record))?;
    let id = record.entry().id;
    let output = if json {
        serde_json::json!({"id": id, "activity_id": record.entry().capture.activity_id}).to_string()
    } else {
        id.0.to_string()
    };
    writeln!(io::stdout(), "{output}").map_err(|error| {
        Failure::CheckDocument(format!(
            "saved {} but cannot write output: {error}. Do not resubmit.",
            id.0
        ))
    })
}

fn run() -> Result<(), Failure> {
    let output = match Cli::try_parse().map(|cli| cli.command) {
        Ok(Some(Command::Remember { project, input })) => {
            let scope = if project.is_empty() {
                Scope::Global
            } else {
                Scope::Projects(project.into_iter().collect())
            };
            let json = input.capture.json;
            let record = input.read()?.record(scope, BTreeSet::new())?;
            return save(database().map_err(Failure::Rejected)?, record, json);
        }
        Ok(Some(Command::Correct {
            id,
            global,
            to_project,
            projects,
            input,
        })) => {
            let parents = id
                .iter()
                .map(|id| memory_id(id))
                .collect::<Result<BTreeSet<_>, _>>()?;
            let scope = if global {
                Some(Scope::Global)
            } else if !to_project.is_empty() {
                Some(Scope::Projects(to_project.into_iter().collect()))
            } else {
                None
            };
            let json = input.capture.json;
            // Finish reading stdin before checking whether the parents are still visible.
            let draft = input.read()?;
            let db = database().map_err(Failure::Rejected)?;
            let scope = projects
                .correction_scope(&db, &parents, scope)
                .map_err(Failure::Rejected)?;
            return save(db, draft.record(scope, parents)?, json);
        }
        Ok(Some(Command::Forget {
            id,
            capture,
            projects,
        })) => {
            let memory = memory_id(&id)?;
            let json = capture.json;
            let record = Record::new(capture.parse()?.capture()?, Operation::Forget { memory })?;
            let db = database().map_err(Failure::Rejected)?;
            projects
                .check_visible(&db, memory)
                .map_err(Failure::Rejected)?;
            return save(db, record, json);
        }
        Ok(Some(Command::Restore {
            forget,
            capture,
            projects,
        })) => {
            let forgets = forget
                .iter()
                .map(|id| record_id(id).ok_or("expected a non-nil Forget UUID"))
                .collect::<Result<BTreeSet<_>, _>>()?;
            let json = capture.json;
            let record = Record::new(
                capture.parse()?.capture()?,
                Operation::Restore {
                    forgets: forgets.clone(),
                },
            )?;
            let db = database().map_err(Failure::Rejected)?;
            projects
                .check_forgets(&db, &forgets)
                .map_err(Failure::Rejected)?;
            return save(db, record, json);
        }
        Ok(Some(Command::Forgotten(options))) => {
            return options.forgotten().map_err(Failure::Rejected);
        }
        Ok(Some(Command::History { id, options })) => {
            return options
                .run(recall::audit::Query::History(memory_id(&id)?))
                .map_err(Failure::Rejected);
        }
        Ok(Some(Command::Activity {
            activity_id: filter,
            options,
        })) => {
            let id = filter.as_deref().map(activity_id).transpose()?;
            return options
                .run(recall::audit::Query::Activity(id))
                .map_err(Failure::Rejected);
        }
        Ok(Some(Command::Show { id, options })) => {
            return options
                .run(Some(memory_id(&id)?))
                .map_err(Failure::Rejected);
        }
        Ok(Some(Command::List(options))) => return options.run(None).map_err(Failure::Rejected),
        Ok(None) => Cli::command().print_help(),
        Err(error) if error.use_stderr() => {
            use clap::error::ErrorKind;
            let hint = match error.kind() {
                ErrorKind::InvalidSubcommand => "See 'shigawire --help' for commands.",
                ErrorKind::UnknownArgument => {
                    "Check options with --help. For remember or correct, quote Markdown as one argument and put -- before text starting with a hyphen, or pipe it to stdin."
                }
                _ => "Check arguments with 'shigawire <command> --help'.",
            };
            let _ = writeln!(io::stderr(), "{error}{hint}");
            std::process::exit(error.exit_code());
        }
        Err(info) => info.print(),
    };
    output.map_err(|error| Failure::Rejected(format!("cannot write output: {error}")))
}

fn main() -> ExitCode {
    let (code, error) = match run() {
        Ok(()) => return ExitCode::SUCCESS,
        Err(Failure::Rejected(error)) => (ExitCode::FAILURE, error),
        Err(Failure::CheckDocument(error)) => (ExitCode::from(3), error),
    };
    let _ = writeln!(io::stderr(), "error: {error}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_preserves_the_whole_record_even_when_confirmation_fails() {
        let records: Vec<Record> = serde_json::from_str(include_str!("fixtures/v1.json")).unwrap();
        let record = &records[2];
        let mut attempts = Vec::new();
        let Failure::CheckDocument(error) = persist(record, |attempt| {
            attempts.push(attempt.clone());
            Err(if attempts.len() == 1 {
                Error::Unconfirmed
            } else {
                Error::Transport
            })
        })
        .unwrap_err() else {
            panic!("lost acknowledgement must warn about duplicates")
        };
        assert_eq!(attempts, [record.clone(), record.clone()]);
        assert!(error.contains(&record.entry().id.0.to_string()));
        assert!(error.contains("duplicate"));
        assert!(!error.contains("retry the same operation"));
        assert!(!error.contains("metric"));
    }
}
