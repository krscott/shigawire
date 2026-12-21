//! Blocking access to one pre-provisioned, local CouchDB database.
//! Each document is a JSON object with a single application field, `record`.
//! The document ID is the canonical UUID of that record. All writers must
//! treat documents as immutable, including never deleting them.

use std::{fs, io, num::NonZeroU8, path::Path, time::Duration};

use base64::prelude::*;
use serde::{Deserialize, Serialize};
use ureq::{Agent, http::StatusCode};

use crate::{Record, RecordId};

// A byte of CouchDB's default 8 MB document allowance can take six bytes
// in JSON (e.g. a control character). Leave extra room for response metadata.
const MAX_CREATE_BYTES: usize = 6 * 8_000_000;
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

pub struct Database {
    agent: Agent,
    url: String,
    authorization: String,
}

/// Opaque position in one CouchDB 3.x database's changes feed.
///
/// Start with `Checkpoint::default()`. Only restore checkpoints saved for
/// the same database and consumer state. Rebuild from scratch after replacing,
/// restoring or purging the database. Tokens are limited to 16 KiB.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Checkpoint(String);

impl TryFrom<String> for Checkpoint {
    type Error = Error;

    fn try_from(token: String) -> Result<Self, Error> {
        // "now" is an instruction to skip existing rows, never a saved position.
        // Allow for 3x percent encoding plus the path and other parameters
        // below the HTTP client's 65,534-byte path and query limit.
        if token.is_empty() || token == "now" || token.len() > 16 * 1024 {
            return Err(Error::InvalidChanges);
        }
        Ok(Self(token))
    }
}

impl Default for Checkpoint {
    fn default() -> Self {
        Self("0".into())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected http://127.0.0.1:<port>/<database> with a valid local database name")]
    InvalidUrl,
    #[error("could not read the CouchDB password file ({0})")]
    PasswordFile(io::ErrorKind),
    #[error("expected a nonempty CouchDB username without ':' and a single-line password")]
    Credentials,
    #[error("CouchDB request failed, check the local service and retry the same operation")]
    Transport,
    #[error("document exceeds the CouchDB or client size limit")]
    TooLarge,
    #[error("CouchDB rejected access, check the account, password and database permissions")]
    AccessDenied,
    #[error("CouchDB returned HTTP {0}")]
    Http(StatusCode),
    #[error("invalid or incompatible CouchDB document or mismatched record ID")]
    InvalidDocument,
    #[error("invalid CouchDB changes response or checkpoint")]
    InvalidChanges,
    #[error("record ID already used by different, edited, deleted or conflicting data")]
    Conflict,
    #[error("unconfirmed CouchDB write, retry with the same record")]
    Unconfirmed,
}

// Transport errors may contain server text or JSON values.
impl From<ureq::Error> for Error {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::BodyExceedsLimit(_) => Self::TooLarge,
            _ => Self::Transport,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    _id: String,
    _rev: String,
    #[serde(default)]
    _conflicts: Vec<String>,
    #[serde(default)]
    _deleted_conflicts: Vec<String>,
    record: Record,
}

#[derive(Deserialize)]
struct Page {
    results: Vec<Change>,
    last_seq: Checkpoint,
    pending: u64,
}

#[derive(Deserialize)]
struct Change {
    id: String,
    #[serde(default)]
    deleted: bool,
    changes: Vec<Leaf>,
}

#[derive(Deserialize)]
struct Leaf {
    rev: String,
}

#[derive(Deserialize)]
struct NotFound {
    error: String,
    reason: String,
}

#[derive(Serialize)]
struct Create<'a> {
    record: &'a Record,
}

#[derive(Deserialize)]
struct Acknowledgement {
    ok: bool,
    id: String,
    rev: String,
}

impl Database {
    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// Load credentials once. Use an account scoped to this database.
    /// Names start with a lowercase ASCII letter and contain up to 128
    /// lowercase ASCII letters, digits, underscores or hyphens.
    pub fn new(url: &str, username: &str, password_file: &Path) -> Result<Self, Error> {
        let (port, name) = url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.split_once('/'))
            .ok_or(Error::InvalidUrl)?;
        if !port.bytes().all(|b| b.is_ascii_digit())
            || !matches!(port.parse::<u16>(), Ok(1..))
            || name.len() > 128
            || !name.starts_with(|c: char| c.is_ascii_lowercase())
            || !name
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        {
            return Err(Error::InvalidUrl);
        }
        let password =
            fs::read_to_string(password_file).map_err(|e| Error::PasswordFile(e.kind()))?;
        let password = password.strip_suffix('\n').unwrap_or(&password);
        if username.is_empty()
            || username.contains([':', '\r', '\n'])
            || password.is_empty()
            || password.contains(['\r', '\n'])
        {
            return Err(Error::Credentials);
        }
        let encoded = BASE64_STANDARD.encode(format!("{username}:{password}"));
        Ok(Self {
            agent: Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
                .into(),
            url: url.to_owned(),
            authorization: format!("Basic {encoded}"),
        })
    }

    /// Only a missing document yields `None`. A missing database is an error.
    pub fn read(&self, id: RecordId) -> Result<Option<Record>, Error> {
        Ok(self.document(id)?.map(|doc| doc.record))
    }

    fn document(&self, id: RecordId) -> Result<Option<Document>, Error> {
        let mut response = self
            .agent
            .get(format!(
                "{}/{}?conflicts=true&deleted_conflicts=true",
                self.url, id.0
            ))
            .header("Authorization", &self.authorization)
            .call()?;
        match response.status() {
            StatusCode::OK => {
                let body = response
                    .body_mut()
                    .with_config()
                    .limit(MAX_RESPONSE_BYTES)
                    .read_to_vec()?;
                let doc: Document =
                    serde_json::from_slice(&body).map_err(|_| Error::InvalidDocument)?;
                if !doc._rev.starts_with("1-")
                    || !doc._conflicts.is_empty()
                    || !doc._deleted_conflicts.is_empty()
                {
                    return Err(Error::Conflict);
                }
                if doc._id != id.0.to_string() || doc.record.entry().id != id {
                    return Err(Error::InvalidDocument);
                }
                Ok(Some(doc))
            }
            StatusCode::NOT_FOUND => {
                if let Ok(body) =
                    serde_json::from_slice::<NotFound>(&response.body_mut().read_to_vec()?)
                    && body.error == "not_found"
                {
                    match body.reason.as_str() {
                        "missing" => return Ok(None),
                        "deleted" => return Err(Error::Conflict),
                        _ => {}
                    }
                }
                Err(Error::Http(StatusCode::NOT_FOUND))
            }
            status => Err(http_error(status)),
        }
    }

    /// Process one normal (non-waiting) page and return the row count and
    /// next checkpoint.
    /// Call again until zero rows are returned, or stop at your own budget.
    /// Zero means this poll found nothing. The feed is neither a snapshot
    /// nor a history of every revision, and concurrent writes can keep it busy.
    ///
    /// Each row gets a separate validated read to bound memory independently
    /// of document sizes across the page. Physical deletions and conflicts
    /// fail the page. Logical Forget operations are delivered like any record.
    ///
    /// Returns CouchDB's last_seq only after every callback succeeds, including
    /// on empty pages. Save it atomically with or after committing the effects.
    /// On any failure retry from the previous checkpoint. Earlier callbacks
    /// may run again, so make effects idempotent by record ID or roll them back.
    ///
    /// ```
    /// # use shigawire::storage::{Checkpoint, Database, Error};
    /// # fn poll(db: &Database, mut checkpoint: Checkpoint) -> Result<(), Error> {
    /// # fn apply(record: shigawire::Record) -> Result<(), Error> { Ok(()) }
    /// # fn commit(position: &Checkpoint) -> Result<(), Error> { Ok(()) }
    /// let limit = 32.try_into().unwrap();
    /// loop {
    ///     let (count, next) = db.read_changes(&checkpoint, limit, apply)?;
    ///     commit(&next)?;
    ///     checkpoint = next;
    ///     if count == 0 { break; }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn read_changes<E: From<Error>>(
        &self,
        checkpoint: &Checkpoint,
        limit: NonZeroU8,
        mut process: impl FnMut(Record) -> Result<(), E>,
    ) -> Result<(usize, Checkpoint), E> {
        let page = self.changes_page(checkpoint, limit)?;
        let count = page.results.len();
        for change in page.results {
            let [leaf] = change.changes.as_slice() else {
                return Err(Error::Conflict.into());
            };
            if change.deleted {
                return Err(Error::Conflict.into());
            }
            let id = change
                .id
                .parse()
                .ok()
                .and_then(uuid::NonNilUuid::new)
                .ok_or(Error::InvalidDocument)?;
            if id.to_string() != change.id {
                return Err(Error::InvalidDocument.into());
            }
            let doc = self.document(RecordId(id))?.ok_or(Error::Conflict)?;
            if doc._rev != leaf.rev {
                return Err(Error::Conflict.into());
            }
            process(doc.record)?;
        }
        Ok((count, page.last_seq))
    }

    fn changes_page(&self, since: &Checkpoint, limit: NonZeroU8) -> Result<Page, Error> {
        let mut response = self
            .agent
            .get(format!("{}/_changes", self.url))
            .query("style", "all_docs")
            .query("since", &since.0)
            .query("limit", limit.to_string())
            .header("Authorization", &self.authorization)
            .call()?;
        if response.status() != StatusCode::OK {
            return Err(http_error(response.status()));
        }
        let page: Page = serde_json::from_slice(&response.body_mut().read_to_vec()?)
            .map_err(|_| Error::InvalidChanges)?;
        if page.results.len() > usize::from(limit.get())
            || (page.results.is_empty() && page.pending != 0)
            || (!page.results.is_empty() && page.last_seq == *since)
        {
            return Err(Error::InvalidChanges);
        }
        Ok(page)
    }

    /// Return success on local creation or an identical record already present.
    /// After an ambiguous failure, retry with the original record, including its ID.
    /// New documents must fit in 48 MB of JSON and within the server's own limit.
    pub fn create(&self, record: &Record) -> Result<(), Error> {
        let id = record.entry().id;
        // CouchDB accepts a revisionless PUT over a tombstone. Check first,
        // and still omit _rev so racing creates cannot overwrite each other.
        if let Some(existing) = self.read(id)? {
            return compare(&existing, record);
        }
        let body = serde_json::to_vec(&Create { record }).expect("records serialize as JSON");
        if body.len() > MAX_CREATE_BYTES {
            return Err(Error::TooLarge);
        }
        let mut response = self
            .agent
            .put(format!("{}/{}", self.url, id.0))
            .header("Authorization", &self.authorization)
            .content_type("application/json")
            .send(body)?;
        match response.status() {
            StatusCode::CREATED => {
                let ack: Acknowledgement =
                    serde_json::from_slice(&response.body_mut().read_to_vec()?)
                        .map_err(|_| Error::Unconfirmed)?;
                if ack.ok && ack.id == id.0.to_string() && ack.rev.starts_with("1-") {
                    Ok(())
                } else {
                    Err(Error::Unconfirmed)
                }
            }
            StatusCode::CONFLICT => compare(&self.read(id)?.ok_or(Error::Conflict)?, record),
            StatusCode::ACCEPTED => Err(Error::Unconfirmed),
            status => Err(http_error(status)),
        }
    }
}

fn compare(existing: &Record, record: &Record) -> Result<(), Error> {
    if existing == record {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

fn http_error(status: StatusCode) -> Error {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Error::AccessDenied,
        StatusCode::PAYLOAD_TOO_LARGE => Error::TooLarge,
        _ => Error::Http(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_preserve_opaque_positions_and_reject_skip_instructions() {
        let token = r#""opaque+/=&?""#;
        let checkpoint: Checkpoint = serde_json::from_str(token).unwrap();
        assert_eq!(serde_json::to_string(&checkpoint).unwrap(), token);
        for invalid in [r#""""#, r#""now""#, "null", "42"] {
            assert!(serde_json::from_str::<Checkpoint>(invalid).is_err());
        }
        let mut token = "+".repeat(16 * 1024);
        assert!(Checkpoint::try_from(token.clone()).is_ok());
        token.push('+');
        let page = serde_json::json!({"last_seq": token, "results": [], "pending": 0});
        assert!(serde_json::from_value::<Page>(page).is_err());
    }

    #[test]
    fn rejects_nonlocal_and_ambiguous_endpoints_before_reading_credentials() {
        for url in [
            "http://example.org:5984/notes",
            "http://localhost:5984/notes",
            "http://127.0.0.1:5984@example.org/notes",
            "http://127.0.0.1:0/notes",
            "http://127.0.0.1:5984/",
            "http://127.0.0.1:5984/_users",
            "http://127.0.0.1:5984/a/../notes",
            "http://127.0.0.1:5984/notes%2Fother",
            "http://127.0.0.1:5984/notes?batch=ok",
            "http://127.0.0.1:5984/notes#fragment",
        ] {
            assert!(matches!(
                Database::new(url, "writer", Path::new("")),
                Err(Error::InvalidUrl)
            ));
        }
    }
}
