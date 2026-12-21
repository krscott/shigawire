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
            .env("SHIGAWIRE_MINILM", dir.path().join("absent"))
            .args(args)
            .output()
            .unwrap()
    };
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    };
    let key = "example.org/team/maps";
    let original = success(&["remember", "--machine", "test", "reference"]);
    let cache = dir.path().join("shigawire/index.sqlite3");
    assert!(!cache.exists());
    assert!(success(&["recall", "reference"]).contains(&original));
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
            "--keyword-only",
            "--project",
            key,
            "--json",
            "--",
            "-LUX-471"
        ])
    );
    assert!(
        Command::new("git")
            .current_dir(dir.path())
            .env_clear()
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .current_dir(dir.path())
            .env_clear()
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
    success(&["reindex"]);
    use std::os::unix::fs::MetadataExt;
    assert_ne!(
        previous.metadata().unwrap().ino(),
        cache.metadata().unwrap().ino()
    );
    assert_eq!(success(&query), output);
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
    for args in [&query[..], &["reindex"]] {
        let failed = run(args);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("incompatible"));
    }
}
