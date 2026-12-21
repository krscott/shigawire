use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

use rusqlite::Connection;

use super::{Error, MAX_LIMIT, Mode, Snapshot, update, vectors};
use crate::{Operation, Record, RecordId, embedding::MiniLm, project::Recall, storage::Database};

// Both rankers see the same candidate budget, even for --limit 1.
const DEPTH: u32 = MAX_LIMIT;

/// Refresh and return the top visible memories in the selection, best first.
/// BM25 uses corpus statistics across all visible projects. Ties break by ID.
pub fn keyword(
    db: &Database,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<Vec<Record>, Error> {
    let candidates = candidates(db, selection, query, limit)?;
    Ok(candidates.finish(None, limit))
}

pub struct Hybrid {
    pub records: Vec<Record>,
    /// Number of tokenless memories, or the reason for keyword-only fallback.
    pub skipped: Result<usize, vectors::Error>,
}

/// Fuse the top 100 keyword and vector hits from one refreshed snapshot.
/// Only semantic failures can fall back to keyword results.
pub fn hybrid(db: &Database, selection: &Recall, query: &str, limit: u32) -> Result<Hybrid, Error> {
    let candidates = candidates(db, selection, query, limit)?;
    // Publication has finished. Inference needs only owned snapshot data.
    let ranking = candidates.semantic(query);
    Ok(Hybrid {
        records: candidates.finish(ranking.as_ref().ok(), limit),
        skipped: ranking.map(|r| r.skipped),
    })
}

struct Candidates {
    eligible: BTreeMap<RecordId, Record>,
    keywords: Vec<RecordId>,
}

fn candidates(
    db: &Database,
    selection: &Recall,
    query: &str,
    limit: u32,
) -> Result<Candidates, Error> {
    let expression = expression(query)?;
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Error::InvalidLimit);
    }
    update(db, Mode::Refresh, |snapshot| {
        search(snapshot, selection, &expression)
    })
}

fn search(
    snapshot: Snapshot<'_>,
    selection: &Recall,
    expression: &str,
) -> Result<Candidates, Error> {
    let eligible: BTreeMap<_, _> = snapshot
        .records
        .into_iter()
        .filter_map(|record| {
            let id = record.entry().id;
            let Operation::Remember { scope, .. } = &record.entry().operation else {
                return None;
            };
            (snapshot.visible.contains(&id) && selection.matches(scope)).then_some((id, record))
        })
        .collect();

    let mut keywords = Vec::new();
    if eligible.is_empty() {
        return Ok(Candidates { eligible, keywords });
    }
    // Filter before counting ranks so other projects never use a slot.
    let mut statement = snapshot.conn.prepare(
        "SELECT id FROM keywords JOIN records ON records.rowid = keywords.rowid
         WHERE keywords MATCH ?1 ORDER BY bm25(keywords), id",
    )?;
    let mut rows = statement.query([expression])?;
    while let Some(row) = rows.next()? {
        let id = row
            .get::<_, String>(0)?
            .parse()
            .ok()
            .and_then(uuid::NonNilUuid::new)
            .map(RecordId)
            .ok_or(Error::IndexChanged)?;
        if eligible.contains_key(&id) {
            keywords.push(id);
            if keywords.len() == DEPTH as usize {
                break;
            }
        }
    }
    Ok(Candidates { eligible, keywords })
}

impl Candidates {
    fn semantic(&self, query: &str) -> Result<vectors::Ranking, vectors::Error> {
        if self.eligible.is_empty() {
            return Ok(vectors::Ranking::default());
        }
        let texts = self
            .eligible
            .iter()
            .map(|(&id, record)| {
                let Operation::Remember { markdown, .. } = &record.entry().operation else {
                    unreachable!()
                };
                (id, markdown.as_str())
            })
            .collect();
        vectors::search(&mut MiniLm::load()?, query, &texts, DEPTH)
    }

    fn finish(mut self, ranking: Option<&vectors::Ranking>, limit: u32) -> Vec<Record> {
        let ids = match ranking {
            Some(ranking) => fuse(&self.keywords, &ranking.hits),
            None => self.keywords,
        };
        ids.into_iter()
            .take(limit as usize)
            .map(|id| self.eligible.remove(&id).unwrap())
            .collect()
    }
}

fn fuse(keywords: &[RecordId], semantic: &[(RecordId, f64)]) -> Vec<RecordId> {
    // Keep exact fractions so equal sums always tie. With two rankings of
    // depth 100, cross products are at most 320 * 160².
    let mut scores = BTreeMap::new();
    let mut add = |id, index: usize| {
        let rank = 60 + index + 1;
        let (num, den) = scores.entry(id).or_insert((0, 1));
        *num = *num * rank + *den;
        *den *= rank;
    };
    for (i, &id) in keywords.iter().enumerate() {
        add(id, i);
    }
    for (i, &(id, _)) in semantic.iter().enumerate() {
        add(id, i);
    }
    let mut ranked: Vec<_> = scores.into_iter().collect();
    // Stable sort preserves ascending ID for equal scores.
    ranked.sort_by(|(_, (a, b)), (_, (c, d))| (c * b).cmp(&(a * d)));
    ranked.into_iter().map(|(id, _)| id).collect()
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
