use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

use rusqlite::{Connection, params};

use super::{Error, Mode, update};
use crate::{Record, project::Recall, storage::Database};

/// Refresh and return the top visible memories in the selection, best first.
/// BM25 uses corpus statistics across all visible projects. Ties break by ID.
pub fn keyword(
    db: &Database,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<Vec<Record>, Error> {
    let expression = expression(query)?;
    if !(1..=100).contains(&limit) {
        return Err(Error::InvalidLimit);
    }
    update(db, Mode::Refresh, |conn| {
        search(conn, selection, &expression, limit)
    })
}

// Treat each whitespace-delimited term as a literal FTS phrase. Punctuation
// within identifiers separates adjacent tokens, never operators or columns.
fn expression(query: &str) -> Result<String, Error> {
    // A single punctuation-heavy phrase can expand into many FTS tokens.
    // With unicode61 each pair of tokens needs at least one separator.
    if query.trim().is_empty() || query.chars().count() > 128 || query.contains('\0') {
        return Err(Error::InvalidQuery);
    }
    // BM25 tracks every occurrence for each phrase, including duplicates.
    let mut seen = BTreeSet::new();
    Ok(query
        .split_whitespace()
        .filter(|term| seen.insert(*term))
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR "))
}

fn search(
    conn: &Connection,
    selection: &Recall,
    expression: &str,
    limit: u32,
) -> Result<Vec<Record>, Error> {
    let projects = match selection {
        Recall::All => None,
        Recall::Projects(keys) => {
            Some(serde_json::to_string(keys).expect("project keys serialize"))
        }
    };
    let mut statement = conn.prepare(
        "SELECT record FROM keywords JOIN records ON records.rowid = keywords.rowid
         WHERE keywords MATCH ?1 AND visible
           AND (?2 IS NULL OR json_extract(record, '$.operation.remember.scope') = 'global'
             OR EXISTS (
               SELECT 1 FROM json_each(record, '$.operation.remember.scope.projects') AS scope
               JOIN json_each(?2) AS selected ON selected.value = scope.value
             ))
         ORDER BY bm25(keywords), id LIMIT ?3",
    )?;
    let mut rows = statement.query(params![expression, projects, limit])?;
    let mut results = Vec::new();
    while let Some(row) = rows.next()? {
        results.push(
            serde_json::from_str(&row.get::<_, String>(0)?).map_err(|_| Error::IndexChanged)?,
        );
    }
    Ok(results)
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
