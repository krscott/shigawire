use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

use rusqlite::Connection;

use super::{Error, MAX_LIMIT, Mode, Snapshot, update, vectors};
use crate::{Operation, Record, RecordId, embedding::MiniLm, project::Recall, storage::Database};

fn validate(query: &str, limit: u32) -> Result<(), Error> {
    // Bound FTS phrase expansion even when a semantic query falls back to keywords.
    if query.trim().is_empty() || query.chars().count() > 128 || query.contains('\0') {
        return Err(Error::InvalidQuery);
    }
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Error::InvalidLimit);
    }
    Ok(())
}

/// Refresh and return the top visible memories in the selection, best first.
/// BM25 uses corpus statistics across all visible projects. Ties break by ID.
pub fn keyword(
    db: &Database,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<Vec<Record>, Error> {
    validate(query, limit)?;
    update(db, Mode::Refresh, |snapshot| {
        search(snapshot, selection, query, limit)
    })
}

pub struct RecallResult {
    pub records: Vec<Record>,
    /// Number of tokenless memories, or the reason for keyword fallback.
    pub skipped: Result<usize, vectors::Error>,
}

/// Rank by cosine similarity. Only semantic failures trigger a fresh keyword search.
pub fn recall(
    db: &Database,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<RecallResult, Error> {
    validate(query, limit)?;
    let mut records = update(db, Mode::Refresh, |snapshot| {
        Ok(eligible(snapshot, selection))
    })?;
    // Publication has finished. Inference needs only owned snapshot data.
    match semantic(&records, query, limit) {
        Ok(ranking) => Ok(RecallResult {
            records: ranking
                .hits
                .into_iter()
                .map(|(id, _)| records.remove(&id).unwrap())
                .collect(),
            skipped: Ok(ranking.skipped),
        }),
        Err(error) => {
            // Release the snapshot before keyword search refreshes the full history.
            drop(records);
            Ok(RecallResult {
                records: keyword(db, selection, query, limit)?,
                skipped: Err(error),
            })
        }
    }
}

fn eligible(snapshot: Snapshot<'_>, selection: &Recall) -> BTreeMap<RecordId, Record> {
    snapshot
        .records
        .into_iter()
        .filter_map(|record| {
            let id = record.entry().id;
            let Operation::Remember { scope, .. } = &record.entry().operation else {
                return None;
            };
            (snapshot.visible.contains(&id) && selection.matches(scope)).then_some((id, record))
        })
        .collect()
}

fn semantic(
    records: &BTreeMap<RecordId, Record>,
    query: &str,
    limit: u32,
) -> Result<vectors::Ranking, vectors::Error> {
    if records.is_empty() {
        return Ok(vectors::Ranking::default());
    }
    let texts = records
        .iter()
        .map(|(&id, record)| {
            let Operation::Remember { markdown, .. } = &record.entry().operation else {
                unreachable!()
            };
            (id, markdown.as_str())
        })
        .collect();
    vectors::search(&mut MiniLm::load()?, query, &texts, limit)
}

fn search(
    snapshot: Snapshot<'_>,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<Vec<Record>, Error> {
    let conn = snapshot.conn;
    let mut eligible = eligible(snapshot, selection);
    let mut hits = Vec::new();
    if eligible.is_empty() {
        return Ok(hits);
    }
    // Filter before counting ranks so other projects never use a slot.
    let mut statement = conn.prepare(
        "SELECT id FROM keywords JOIN records ON records.rowid = keywords.rowid
         WHERE keywords MATCH ?1 ORDER BY bm25(keywords), id",
    )?;
    let mut rows = statement.query([expression(query)])?;
    while let Some(row) = rows.next()? {
        let id = row
            .get::<_, String>(0)?
            .parse()
            .ok()
            .and_then(uuid::NonNilUuid::new)
            .map(RecordId)
            .ok_or(Error::IndexChanged)?;
        if let Some(record) = eligible.remove(&id) {
            hits.push(record);
            if hits.len() == limit as usize {
                break;
            }
        }
    }
    Ok(hits)
}

// Treat each whitespace-delimited term as a literal FTS phrase. Punctuation
// within identifiers separates adjacent tokens, never operators or columns.
fn expression(query: &str) -> String {
    // BM25 tracks every occurrence for each phrase, including duplicates.
    let mut seen = BTreeSet::new();
    query
        .split_whitespace()
        .filter(|term| seen.insert(*term))
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

// SQLite integrity_check can miss damaged FTS lookup keys. Cover the FTS5
// declaration and all four contentless shadow tables in primary key order.
pub(super) fn hash_index(conn: &Connection, checksum: &mut impl Hasher) -> rusqlite::Result<()> {
    for sql in [
        "SELECT 0, CAST(sql AS BLOB), 0 FROM sqlite_schema WHERE name = 'keywords'",
        "SELECT id, block, 0 FROM keywords_data ORDER BY id",
        "SELECT segid, term, pgno FROM keywords_idx ORDER BY segid, term",
        "SELECT id, sz, 0 FROM keywords_docsize ORDER BY id",
        "SELECT 0, CAST(k AS BLOB), v FROM keywords_config ORDER BY k",
    ] {
        sql.hash(checksum);
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let data: (i64, Vec<u8>, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
            data.hash(checksum);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
