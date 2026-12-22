use std::{env, fs, os::unix::fs::DirBuilderExt, path::Path, process::Command, time::Instant};

use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

#[path = "../../tests/couchdb/server.rs"]
mod server;

fn distractor(n: usize, project: &str) -> Value {
    // Mix independent choices so short prefixes also cover the vocabulary.
    let mut seed = (n + 1) as u64;
    let mut pick = |words: &str| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let choices: Vec<_> = words.split_whitespace().collect();
        choices[(seed >> 32) as usize % choices.len()].to_owned()
    };
    let who = pick("Robin Noor Kim Max Terry Lee Jess Sam");
    let action = pick("inspect collect return photograph clean replace move repair");
    let item = pick("lights cables seats curtains costumes screens signs props speakers ladders");
    let place = pick("balcony lobby booth warehouse workshop studio office stage hall basement");
    let when = pick("lunch rehearsal opening intermission delivery setup closing registration");
    let text = match n % 3 {
        0 => format!("Ask {who} to {action} the {item} in the {place} before {when}."),
        1 => format!("After {when}, {who} will {action} the {place} {item}."),
        _ => format!("{who}, please {action} the {item} near the {place} during {when}."),
    };
    json!({
        "version":"v1", "id":Uuid::from_u128((2<<124) + n as u128),
        "capture":{"activity_id":Uuid::from_u128((3<<124) + n as u128),
            "captured_at_ms":1700010000000_u64 + n as u64, "authorization":"requested"},
        "operation":{"remember":{"markdown":format!("Job{n}: {text}"),"author":"user",
            "scope":{"projects":[project]}}}
    })
}

fn insert(local: &server::Local, records: impl Iterator<Item = Value>) {
    let mut docs = records.map(|record| json!({"_id":record["id"], "record":record}));
    loop {
        let batch: Vec<_> = docs.by_ref().take(500).collect();
        if batch.is_empty() {
            break;
        }
        let mut response = local
            .agent
            .post(format!("{}/bench/_bulk_docs", local.url))
            .header("Authorization", &local.auth)
            .content_type("application/json")
            .send(json!({"docs":batch}).to_string())
            .unwrap();
        let rows: Vec<Value> =
            serde_json::from_slice(&response.body_mut().read_to_vec().unwrap()).unwrap();
        assert_eq!(rows.len(), batch.len());
        for (row, doc) in rows.iter().zip(batch) {
            assert!(row["ok"] == true && row["id"] == doc["_id"], "{row}");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Keyword,
    Semantic,
}

fn recall(
    local: &server::Local,
    cache: &Path,
    mode: Mode,
    project: &str,
    phase: &str,
    query: &str,
) -> Vec<String> {
    let usage = cache.join("usage");
    let mut cmd = Command::new(env::var_os("GNU_TIME").expect("run in nix develop .#couchdb"));
    cmd.args(["-f", "rss_kib=%M user_s=%U sys_s=%S", "-o"])
        .arg(&usage)
        .arg(env::var_os("SHIGAWIRE_CLI").expect("set SHIGAWIRE_CLI to the packaged binary"))
        .args([
            "recall",
            "--json",
            "--limit",
            "10",
            "--project",
            project,
            query,
        ])
        .env_clear()
        .env("HOME", cache)
        .env("XDG_CACHE_HOME", cache)
        .env("SHIGAWIRE_DATABASE_URL", format!("{}/bench", local.url))
        .env("SHIGAWIRE_USERNAME", "writer")
        .env("SHIGAWIRE_PASSWORD_FILE", &local.file);
    if mode == Mode::Keyword {
        cmd.arg("--keyword");
    }
    let start = Instant::now();
    let out = cmd.output().unwrap();
    let elapsed = start.elapsed();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    print!(
        "{phase} {mode:?} ms={:.2} {}",
        elapsed.as_secs_f64() * 1000.,
        fs::read_to_string(usage).unwrap()
    );
    let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    match mode {
        Mode::Keyword => assert!(rows.len() <= 10),
        Mode::Semantic => assert_eq!(rows.len(), 10),
    }
    rows.into_iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

fn check_cache(cache: &Path, mode: Mode, eligible: usize) {
    let index = cache.join("shigawire/index.sqlite3");
    let vectors = cache.join("shigawire/vectors/cache.sqlite3");
    println!("index_bytes={}", index.metadata().unwrap().len());
    if mode == Mode::Semantic {
        let db = rusqlite::Connection::open_with_flags(
            &vectors,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, eligible as i64);
        println!(
            "vectors={count} vector_bytes={}",
            vectors.metadata().unwrap().len()
        );
    } else {
        assert!(!vectors.exists());
    }
}

#[test]
#[ignore = "opt-in packaged CLI benchmark with disposable CouchDB"]
fn benchmark() {
    let size: usize = env::var("BENCH_SIZE")
        .expect("set BENCH_SIZE")
        .parse()
        .expect("BENCH_SIZE must be a positive integer");
    let (suite, docs) = fixtures();
    let baseline = docs.iter().filter(|d| d.exclude.is_none()).count();
    assert!(
        (baseline + 1..=100_000).contains(&size),
        "BENCH_SIZE must be between {} and 100000",
        baseline + 1
    );
    let local = server::Local::new();
    local.database("bench");
    insert(&local, docs.iter().map(|d| json!(d.record)));
    let keys: BTreeMap<_, _> = docs
        .iter()
        .map(|d| (d.record.entry().id.0.to_string(), d.key.clone()))
        .collect();
    let mut distractors = BTreeSet::new();
    let add_jobs = |range: std::ops::Range<usize>, ids: &mut BTreeSet<String>| {
        insert(
            &local,
            range.map(|n| {
                let doc = distractor(n, &suite.project);
                assert!(ids.insert(doc["id"].as_str().unwrap().to_owned()));
                doc
            }),
        );
    };
    let root = server::private_dir();
    for eligible in [baseline, size] {
        println!("eligible={eligible}");
        add_jobs(baseline..eligible, &mut distractors);
        for mode in [Mode::Keyword, Mode::Semantic] {
            let cache = root.path().join(format!("{eligible}-{mode:?}"));
            fs::DirBuilder::new().mode(0o700).create(&cache).unwrap();
            let run = |phase: &str, query: &str| {
                recall(&local, &cache, mode, &suite.project, phase, query)
            };
            let cold = run("cold", &suite.queries[0].text);
            let mut rankings = vec![];
            for q in &suite.queries {
                let ids = run(&format!("warm {}", q.key), &q.text);
                if rankings.is_empty() {
                    assert_eq!(cold, ids);
                }
                let ranked: Vec<_> = ids
                    .into_iter()
                    .map(|id| keys.get(&id).cloned().unwrap_or(id))
                    .collect();
                println!("{ranked:?}");
                rankings.push(Ranking {
                    query: q.key.clone(),
                    ranked,
                });
            }
            let result = score_with(rankings, &distractors).unwrap();
            println!("{result:?}");
            assert!(result.violations.is_empty());
            check_cache(&cache, mode, eligible);
        }
    }
    let mut eligible = size;
    for added in [1, 1000] {
        add_jobs(eligible..eligible + added, &mut distractors);
        eligible += added;
        let last = eligible - 1;
        for mode in [Mode::Keyword, Mode::Semantic] {
            let cache = root.path().join(format!("{size}-{mode:?}"));
            let ids = recall(
                &local,
                &cache,
                mode,
                &suite.project,
                &format!("added={added}"),
                &format!("Job{last}"),
            );
            let target = distractor(last, &suite.project);
            let position = ids.iter().position(|id| *id == target["id"]);
            if mode == Mode::Keyword {
                assert_eq!(position, Some(0), "expected unique Job{last} in {ids:?}");
            }
            match position {
                Some(i) => println!("Job{last} rank={}", i + 1),
                None => println!("Job{last} absent from top 10"),
            }
            for id in ids {
                let labelled = docs
                    .iter()
                    .any(|d| d.exclude.is_none() && d.record.entry().id.0.to_string() == id);
                assert!(labelled || distractors.contains(&id), "ineligible {id}");
            }
            check_cache(&cache, mode, eligible);
        }
    }
}
