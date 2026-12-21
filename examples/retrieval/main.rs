use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::ExitCode;

use serde::Deserialize;
use shigawire::Record;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    key: String,
    exclude: Option<String>,
    record: Record,
}

#[derive(Deserialize)]
struct Suite {
    project: String,
    queries: Vec<Query>,
}

#[derive(Deserialize)]
struct Query {
    key: String,
    text: String,
    expected: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ranking {
    query: String,
    ranked: Vec<String>,
}

#[derive(Default, Debug)]
struct Score {
    queries: usize,
    missing: usize,
    hit1: f64,
    hit3: f64,
    mrr: f64,
    violations: Vec<String>,
}

fn fixtures() -> (Suite, Vec<Document>) {
    let suite: Suite = serde_json::from_str(include_str!("queries.json")).unwrap();
    let docs: Vec<Document> = serde_json::from_str(include_str!("records.json")).unwrap();

    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for doc in &docs {
        assert!(ids.insert(doc.record.entry().id));
        assert!(keys.insert(&doc.key));
    }

    assert!(!suite.project.is_empty() && !suite.queries.is_empty());
    let mut queries = BTreeSet::new();
    for query in &suite.queries {
        assert!(queries.insert(&query.key));
        assert!(!query.text.trim().is_empty());
        assert!(
            docs.iter()
                .any(|d| d.key == query.expected && d.exclude.is_none())
        );
    }
    (suite, docs)
}

fn score(rankings: Vec<Ranking>) -> Result<Score, String> {
    score_with(rankings, &BTreeSet::new())
}

fn score_with(rankings: Vec<Ranking>, distractors: &BTreeSet<String>) -> Result<Score, String> {
    let (suite, docs) = fixtures();
    let mut submitted = BTreeMap::new();
    for Ranking { query, ranked } in rankings {
        if submitted.insert(query.clone(), ranked).is_some() {
            return Err(format!("duplicate query {query:?}"));
        }
    }

    let mut result = Score {
        queries: suite.queries.len(),
        ..Score::default()
    };
    for query in suite.queries {
        let Some(ranked) = submitted.remove(&query.key) else {
            result.missing += 1;
            continue;
        };
        let mut seen = BTreeSet::new();
        for (index, key) in ranked.iter().enumerate() {
            if !seen.insert(key) {
                return Err(format!("{}: duplicate document {key:?}", query.key));
            }
            if distractors.contains(key) {
                continue;
            }
            let doc = docs
                .iter()
                .find(|d| d.key == *key)
                .ok_or_else(|| format!("{}: unknown document {key:?}", query.key))?;
            let rank = index + 1;
            if let Some(reason) = &doc.exclude {
                result
                    .violations
                    .push(format!("{} rank {rank}: {key} ({reason})", query.key));
            }
            if *key == query.expected {
                result.hit1 += f64::from(rank == 1);
                result.hit3 += f64::from(rank <= 3);
                result.mrr += 1.0 / rank as f64;
            }
        }
    }
    if let Some(key) = submitted.keys().next() {
        return Err(format!("unknown query {key:?}"));
    }
    result.hit1 /= result.queries as f64;
    result.hit3 /= result.queries as f64;
    result.mrr /= result.queries as f64;
    Ok(result)
}

fn main() -> ExitCode {
    let result = serde_json::from_reader(io::stdin().lock())
        .map_err(|e| format!("invalid rankings: {e}"))
        .and_then(score);
    match result {
        Ok(s) => {
            println!(
                "queries={} missing={} hit@1={:.4} hit@3={:.4} MRR={:.4}",
                s.queries, s.missing, s.hit1, s.hit3, s.mrr
            );
            println!("eligibility violations={}", s.violations.len());
            for violation in s.violations {
                println!("{violation}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod scale;
