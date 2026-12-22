use super::*;

pub(super) fn exercise(url: &str, file: &Path, put: impl Fn(&str, Value) -> Value) {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let run = |args: &[&str]| {
        cli(url, file)
            .current_dir(dir.path())
            .env("PATH", env::var_os("PATH").unwrap())
            .env("XDG_CACHE_HOME", dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        String::from_utf8(result.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    };
    let key = "example.org/team/maps";
    let original = success(&["remember", "--machine", "test", "reference"]);
    let cache = dir.path().join("shigawire/index.sqlite3");
    assert!(!cache.exists());
    let vectors = dir.path().join("shigawire/vectors");
    assert!(success(&["recall", "--keyword", "reference"]).contains(&original));
    assert!(!vectors.exists());
    assert!(success(&["recall", "reference"]).contains(&original));
    assert!(vectors.join("cache.sqlite3").exists());
    assert!(cache.exists());
    let text = "reference \u{1b}[2J\u{202e}LUX-471";
    let new = success(&[
        "correct",
        "--machine",
        "test",
        "--id",
        &original,
        "--to-project",
        key,
        "--source",
        "https://example.org/info",
        text,
    ]);
    assert_eq!(success(&["recall", "reference", "--json"]), "[]");
    let query = ["recall", "reference", "--include-project", key, "--json"];
    let output = success(&query);
    assert!(!output.contains(&original));
    assert!(!output.contains(['\u{1b}', '\u{202e}']));
    let json: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(json[0]["id"], new);
    assert_eq!(json[0]["markdown"], text);
    assert_eq!(json[0]["capture"]["sources"][0]["machine"], "test");
    assert_eq!(
        output,
        success(&[
            "recall",
            "--keyword",
            "--project",
            key,
            "--json",
            "--",
            "-LUX-471"
        ])
    );
    assert!(
        isolated_command(dir.path(), "git")
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        isolated_command(dir.path(), "git")
            .args([
                "remote",
                "add",
                "origin",
                "https://example.org/team/maps.git"
            ])
            .status()
            .unwrap()
            .success()
    );
    let human = success(&["recall", "reference"]);
    assert_eq!(human, success(&["show", &new]));
    assert!(!human.contains(['\u{1b}', '\u{202e}']));
    assert!(human.contains("https://example.org/info"));
    let forget = success(&["forget", "--machine", "test", &new]);
    assert_eq!(
        success(&["recall", "reference", "--all-projects", "--json"]),
        "[]"
    );
    success(&["restore", "--machine", "test", "--forget", &forget]);
    assert_eq!(success(&query), output);
    let previous = fs::File::open(&cache).unwrap();
    fs::rename(&vectors, dir.path().join("old-vectors")).unwrap();
    success(&["reindex"]);
    assert!(!vectors.exists());
    use std::os::unix::fs::MetadataExt;
    assert_ne!(
        previous.metadata().unwrap().ino(),
        cache.metadata().unwrap().ino()
    );
    assert_eq!(success(&query), output);
    assert!(vectors.join("cache.sqlite3").exists());

    let accessible = success(&[
        "remember",
        "--machine",
        "test",
        "Give visitors who cannot climb stairs the brass key for the freight lift.",
    ]);
    let question = "wheelchair upstairs";
    assert_eq!(success(&["recall", question, "--keyword", "--json"]), "[]");
    let first = |query| -> Value {
        let result = success(&["recall", query, "--limit", "1", "--json"]);
        let hits: Vec<Value> = serde_json::from_str(&result).unwrap();
        assert_eq!(hits.len(), 1);
        hits[0]["id"].clone()
    };
    assert_eq!(first(question), accessible);
    // Only the distractor matches a keyword, but the paraphrase ranks first by meaning.
    let distractor = success(&[
        "remember",
        "--machine",
        "test",
        "File the tax receipts upstairs with the invoices and payroll reports.",
    ]);
    let literal = success(&["recall", "--keyword", question, "--json"]);
    let hits: Vec<Value> = serde_json::from_str(&literal).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], distractor);
    assert_eq!(first(question), accessible);

    // FTS5 indexes this private-use character, but MiniLM strips it.
    let marker = "\u{e000}";
    let skipped = success(&["remember", "--machine", "test", marker]);
    let no_tokens = run(&["recall", marker, "--json"]);
    assert!(no_tokens.status.success());
    let hits: Vec<Value> = serde_json::from_slice(&no_tokens.stdout).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], skipped);
    assert!(String::from_utf8_lossy(&no_tokens.stderr).contains("query has no MiniLM tokens"));

    let mixed = format!("{question} {marker}");
    assert!(success(&["recall", "--keyword", &mixed, "--json"]).contains(&skipped));
    let partial = run(&["recall", &mixed, "--json"]);
    assert!(partial.status.success());
    let hits: Vec<Value> = serde_json::from_slice(&partial.stdout).unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0]["id"], accessible);
    assert!(hits.iter().all(|hit| hit["id"] != skipped));
    let warning = String::from_utf8(partial.stderr).unwrap();
    assert!(warning.contains("skipped 1"));
    assert!(!warning.contains(question));

    fs::rename(&vectors, dir.path().join("new-vectors")).unwrap();
    fs::write(&vectors, "blocked").unwrap();
    let fresh = success(&["remember", "--machine", "test", "private-note ABC-702"]);
    let fallback = run(&["recall", "ABC-702", "--json"]);
    assert!(fallback.status.success());
    let exact = success(&["recall", "ABC-702", "--keyword", "--json"]);
    assert!(exact.contains(&fresh));
    assert_eq!(
        String::from_utf8(fallback.stdout).unwrap().trim_end(),
        exact
    );
    let warning = String::from_utf8(fallback.stderr).unwrap();
    assert!(warning.contains("keyword results only"));
    assert!(!warning.contains("ABC-702") && !warning.contains("private-note"));
    // A warning write failure must not prevent JSON output.
    let silent = cli(url, file)
        .env("XDG_CACHE_HOME", dir.path())
        .stderr(fs::File::open(&vectors).unwrap())
        .args(["recall", "ABC-702", "--all-projects", "--json"])
        .output()
        .unwrap();
    assert!(silent.status.success());
    assert_eq!(String::from_utf8(silent.stdout).unwrap().trim_end(), exact);
    for limit in ["0", "101"] {
        let failed = run(&["recall", "private-query", "--limit", limit]);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&failed.stderr).contains("private-query"));
    }
    put(
        &format!("keyword/{}", Uuid::new_v4()),
        json!({"record":{"version":"future"}}),
    );
    for args in [
        &query[..],
        &["recall", "--keyword", "reference"],
        &["reindex"],
    ] {
        let failed = run(args);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("incompatible"));
    }
}
