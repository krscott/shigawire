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
    if query.len() > 4096 || query.contains('\0') {
        return Err(Error::InvalidQuery);
    }
    let terms: Vec<_> = query.split_whitespace().collect();
    if !(1..=64).contains(&terms.len()) {
        return Err(Error::InvalidQuery);
    }
    Ok(terms
        .into_iter()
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

#[cfg(test)]
mod tests;
