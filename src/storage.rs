//! Blocking access to one pre-provisioned, local CouchDB database.
//! Each document is a JSON object with a single application field, `record`.
//! The document ID is the canonical UUID of that record. All writers must
//! treat documents as immutable, including never deleting them.

use std::{fs, io, path::Path, time::Duration};

use base64::prelude::*;
use serde::{Deserialize, Serialize};
use ureq::{Agent, http::StatusCode};

use crate::{Record, RecordId};

pub struct Database {
    agent: Agent,
    url: String,
    authorization: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected http://127.0.0.1:<port>/<database> with a valid local database name")]
    InvalidUrl,
    #[error("could not read the CouchDB password file ({0})")]
    PasswordFile(io::ErrorKind),
    #[error("expected a nonempty CouchDB username without ':' and a single-line password")]
    Credentials,
    #[error("CouchDB request failed, check the local service and retry with the same record ID")]
    Transport,
    #[error("CouchDB rejected access, check the account, password and database permissions")]
    AccessDenied,
    #[error("CouchDB returned HTTP {0}")]
    Http(StatusCode),
    #[error("invalid or incompatible CouchDB document or mismatched record ID")]
    InvalidDocument,
    #[error("record ID already used by different, deleted or conflicting data")]
    Conflict,
    #[error("unconfirmed CouchDB write, retry with the same record")]
    Unconfirmed,
}

// Transport errors may contain server text or JSON values.
impl From<ureq::Error> for Error {
    fn from(_: ureq::Error) -> Self {
        Self::Transport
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
                let doc: Document = serde_json::from_slice(&response.body_mut().read_to_vec()?)
                    .map_err(|_| Error::InvalidDocument)?;
                if !doc._conflicts.is_empty() || !doc._deleted_conflicts.is_empty() {
                    return Err(Error::Conflict);
                }
                if doc._id != id.0.to_string() || doc.record.entry().id != id || doc._rev.is_empty()
                {
                    return Err(Error::InvalidDocument);
                }
                Ok(Some(doc.record))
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

    /// Return success on local creation or an identical record already present.
    /// After an ambiguous failure, retry with the original record, including its ID.
    pub fn create(&self, record: &Record) -> Result<(), Error> {
        let id = record.entry().id;
        // CouchDB accepts a revisionless PUT over a tombstone. Check first,
        // and still omit _rev so racing creates cannot overwrite each other.
        if let Some(existing) = self.read(id)? {
            return compare(&existing, record);
        }
        let mut response = self
            .agent
            .put(format!("{}/{}", self.url, id.0))
            .header("Authorization", &self.authorization)
            .content_type("application/json")
            .send(serde_json::to_vec(&Create { record }).expect("records serialize as JSON"))?;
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
        _ => Error::Http(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
