#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::prelude::*;
use serde_json::{Value, json};
use shigawire::{
    Record,
    storage::{Checkpoint, Database, Error},
};
use ureq::{Agent, http::StatusCode};
use uuid::Uuid;

#[path = "couchdb/audit.rs"]
mod audit;
#[path = "couchdb/keyword.rs"]
mod keyword;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path, admin: &str, agent: &Agent, auth: &str) -> (Server, String) {
    let couch = env::var("COUCHDB").expect("run in the couchdb development shell");
    let state = dir.display();
    let ini = dir.join("local.ini");
    fs::write(
        &ini,
        format!(
            "[couchdb]
single_node = true
database_dir = {state}
view_index_dir = {state}
uri_file = {state}/uri
[smoosh]
state_dir = {state}
[cluster]
n = 1
[chttpd]
bind_address = 127.0.0.1
port = 0
require_valid_user = true
[chttpd_auth]
secret = {}
[admins]
admin = {admin}
",
            Uuid::new_v4()
        ),
    )
    .unwrap();
    // Run without Erlang distribution or a shared port mapper.
    let args = dir.join("vm.args");
    fs::write(&args, "+Bd -noinput +S 2\n").unwrap();
    let mut server = Server(
        Command::new(format!("{couch}/bin/couchdb"))
            .env("COUCHDB_ARGS_FILE", args)
            .env(
                "COUCHDB_INI_FILES",
                format!("{couch}/etc/default.ini {}", ini.display()),
            )
            .env("HOME", dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "CouchDB exited during startup"
        );
        if let Ok(uri) = fs::read_to_string(dir.join("uri"))
            && let Some(port) = uri
                .trim()
                .trim_end_matches('/')
                .strip_prefix("http://127.0.0.1:")
            && let Ok(port) = port.parse::<u16>()
            && port != 0
        {
            let url = format!("http://127.0.0.1:{port}");
            // The listener starts before single-node setup creates _users.
            if agent
                .head(format!("{url}/_users"))
                .header("Authorization", auth)
                .call()
                .is_ok_and(|r| r.status() == StatusCode::OK)
            {
                return (server, url);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("CouchDB did not make _users available on loopback");
}

#[test]
#[ignore = "starts disposable CouchDB in the couchdb development shell"]
fn local_storage() {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let admin = Uuid::new_v4().to_string();
    let auth = format!("Basic {}", BASE64_STANDARD.encode(format!("admin:{admin}")));
    let agent: Agent = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let (_server, url) = start(dir.path(), &admin, &agent, &auth);
    let put = |path: &str, value: Value| {
        let mut response = agent
            .put(format!("{url}/{path}"))
            .header("Authorization", &auth)
            .content_type("application/json")
            .send(value.to_string())
            .unwrap();
        serde_json::from_slice::<Value>(&response.body_mut().read_to_vec().unwrap()).unwrap()
    };
    let password = Uuid::new_v4().to_string();
    let file = dir.path().join("password");
    fs::write(&file, &password).unwrap();
    put(
        "_users/org.couchdb.user:writer",
        json!({
            "type":"user", "name":"writer", "roles":[], "password":password
        }),
    );
    let database = |name: &str| {
        put(name, json!({}));
        put(
            &format!("{name}/_security"),
            json!({"members":{"names":["writer"]}}),
        );
        Database::new(&format!("{url}/{name}"), "writer", &file).unwrap()
    };
    database("keyword");
    keyword::exercise(&format!("{url}/keyword"), &file, put);
    remember(&database("cli"), &format!("{url}/cli"), &file);
    correct(&database("correct"), &format!("{url}/correct"), &file);
    forget(&database("forget"), &format!("{url}/forget"), &file);
    audit::inspect(&database("audit"), &format!("{url}/audit"), &file);
    recall(&database("recall"), &format!("{url}/recall"), &file, put);
    let db = database("notes");
    let records: Vec<Record> =
        serde_json::from_str(include_str!("../src/fixtures/v1.json")).unwrap();
    let [first, second, third, fourth, fifth] = records.as_slice() else {
        panic!()
    };
    let id = first.entry().id;
    assert_eq!(db.read(id).unwrap(), None);
    db.create(first).unwrap();
    db.create(first).unwrap();
    let mut changed = json!(first);
    changed["capture"]["captured_at_ms"] = json!(0);
    let changed = serde_json::from_value(changed).unwrap();
    assert!(matches!(db.create(&changed), Err(Error::Conflict)));
    assert_eq!(db.read(id).unwrap().as_ref(), Some(first));

    let path = |r: &Record| format!("notes/{}", r.entry().id.0);
    put(&path(second), json!({"record":first}));
    assert!(matches!(
        db.read(second.entry().id),
        Err(Error::InvalidDocument)
    ));
    let mut invalid = json!(third);
    invalid["operation"]["remember"]["markdown"] = json!(" ");
    let rev = put(&path(third), json!({"record":invalid}))["rev"].clone();
    assert!(matches!(db.create(third), Err(Error::InvalidDocument)));
    put(&path(third), json!({"_rev":rev, "record":third}));
    assert!(matches!(db.create(third), Err(Error::Conflict)));

    // Escaping can take a valid CouchDB document past ureq's 10 MiB default.
    let mut large = json!(third);
    large["id"] = json!(Uuid::new_v4());
    large["operation"]["remember"]["markdown"] = json!("\\".repeat(5_300_000));
    let large = serde_json::from_value(large).unwrap();
    db.create(&large).unwrap();
    db.create(&large).unwrap();

    let feed = database("feed");
    let limit = 2.try_into().unwrap();
    let mut delivered = Vec::new();
    let next = |checkpoint: &Checkpoint, out: &mut Vec<Record>| {
        feed.read_changes(checkpoint, limit, |record| {
            out.push(record);
            Ok::<_, Error>(())
        })
        .unwrap()
    };
    let (count, start) = next(&Checkpoint::default(), &mut delivered);
    assert_eq!(count, 0);
    for record in &records {
        feed.create(record).unwrap();
    }
    let mut calls = 0;
    let stopped = feed.read_changes(&start, limit, |_| {
        calls += 1;
        if calls == 2 {
            Err(Error::Unconfirmed)
        } else {
            Ok(())
        }
    });
    assert!(matches!(stopped, Err(Error::Unconfirmed)));
    let (count, checkpoint) = next(&start, &mut delivered);
    assert_eq!(count, 2);
    let mut resumed = serde_json::from_value(json!(checkpoint)).unwrap();
    for expected in [2, 1, 0] {
        let (count, checkpoint) = next(&resumed, &mut delivered);
        assert_eq!(count, expected);
        resumed = checkpoint;
    }
    assert_eq!(delivered.len(), records.len());
    assert!(records.iter().all(|r| delivered.contains(r)));

    feed.create(&large).unwrap();
    delivered.clear();
    let (count, resumed) = next(&resumed, &mut delivered);
    assert_eq!(count, 1);
    assert!(delivered == [large]);

    let poll_invalid = |db: &Database, checkpoint: &Checkpoint| {
        db.read_changes::<Error>(checkpoint, limit, |_| panic!("invalid delivery"))
    };
    let mut unknown = json!(first);
    let unknown_id = Uuid::new_v4();
    unknown["id"] = json!(unknown_id);
    unknown["version"] = json!("future");
    put(&format!("feed/{unknown_id}"), json!({"record":unknown}));
    assert!(matches!(
        poll_invalid(&feed, &resumed),
        Err(Error::InvalidDocument)
    ));

    let foreign = database("foreign");
    put("foreign/unrecognized", json!({"record":first}));
    assert!(matches!(
        poll_invalid(&foreign, &Checkpoint::default()),
        Err(Error::InvalidDocument)
    ));

    let deleted = database("deleted");
    let deleted_path = format!("deleted/{}", fourth.entry().id.0);
    let rev = put(&deleted_path, json!({"record":fourth}))["rev"].clone();
    put(&deleted_path, json!({"_rev":rev,"_deleted":true}));
    assert!(matches!(deleted.create(fourth), Err(Error::Conflict)));
    assert!(matches!(
        poll_invalid(&deleted, &Checkpoint::default()),
        Err(Error::Conflict)
    ));

    let conflicts = database("conflicts");
    for (rev, deleted) in [("1-aaaa", false), ("1-bbbb", true)] {
        put(
            &format!("conflicts/{}?new_edits=false", id.0),
            json!({"_rev":rev, "_deleted":deleted, "record":first}),
        );
    }
    assert!(matches!(
        poll_invalid(&conflicts, &Checkpoint::default()),
        Err(Error::Conflict)
    ));

    for rev in ["1-aaaa", "1-bbbb"] {
        put(
            &format!("{}?new_edits=false", path(fifth)),
            json!({"_rev":rev, "record":fifth}),
        );
    }
    assert!(matches!(db.read(fifth.entry().id), Err(Error::Conflict)));

    let missing = Database::new(&format!("{url}/absent"), "writer", &file).unwrap();
    assert!(matches!(
        poll_invalid(&missing, &resumed),
        Err(Error::Http(StatusCode::NOT_FOUND))
    ));
    assert!(matches!(
        missing.read(id),
        Err(Error::Http(StatusCode::NOT_FOUND))
    ));
    fs::write(&file, Uuid::new_v4().to_string()).unwrap();
    let wrong = Database::new(&format!("{url}/notes"), "writer", &file).unwrap();
    assert!(matches!(wrong.read(id), Err(Error::AccessDenied)));
    assert!(matches!(
        poll_invalid(&wrong, &resumed),
        Err(Error::AccessDenied)
    ));
}

fn cli(url: &str, file: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shigawire"));
    command
        .env_clear()
        .env("SHIGAWIRE_DATABASE_URL", url)
        .env("SHIGAWIRE_USERNAME", "writer")
        .env("SHIGAWIRE_PASSWORD_FILE", file);
    command
}

fn run_cli(url: &str, file: &Path, args: &[&str]) -> std::process::Output {
    let mut command = cli(url, file);
    command.args(args);
    if matches!(args[0], "remember" | "correct" | "forget" | "restore") {
        command.args(["--machine", "example-machine"]);
    }
    command.output().unwrap()
}

fn remember(db: &Database, url: &str, file: &Path) {
    use shigawire::{Author, Authorization, Operation, RecordId, Scope, Source};
    use std::io::Write;

    let command = || {
        let mut command = cli(url, file);
        command.args(["remember", "--machine", "example-machine"]);
        command
    };
    let read = |id: &str| {
        let id = RecordId(uuid::NonNilUuid::new(id.parse().unwrap()).unwrap());
        db.read(id).unwrap().unwrap()
    };
    let result = command().arg("Use metres.").output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let first = read(std::str::from_utf8(&result.stdout).unwrap().trim());
    let entry = first.entry();
    assert_eq!(entry.capture.authorization, Authorization::Requested);
    assert_eq!(
        entry.capture.sources,
        [Source {
            machine: Some("example-machine".into()),
            ..Source::default()
        }]
    );
    assert_eq!(
        entry.operation,
        Operation::Remember {
            markdown: "Use metres.".into(),
            author: Author::User,
            scope: Scope::Global,
            supersedes: Default::default(),
        }
    );

    let activity = entry.capture.activity_id.0.to_string();
    let text = "# Units\n\nUse **metres**.\n";
    let session = "12345678-1234-4123-8123-123456789abc";
    let mut child = command()
        .env("CODEX_THREAD_ID", session)
        .env("CODEX_SESSION_ID", "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")
        .env("T3CODE_THREAD_ID", "thread:example")
        .args([
            "--t3-environment",
            "test/team",
            "--model",
            "example-model",
            "--json",
            "--author",
            "agent",
            "--authorization",
            "approved",
            "--activity-id",
            &activity,
            "--project",
            "example.org/team/one",
            "--project",
            "example.org/team/two",
            "--source",
            "https://example.org/units",
            "--item-id",
            "item",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(output["activity_id"], activity);
    let second = read(output["id"].as_str().unwrap());
    let saved = second.entry();
    assert_ne!(entry.id, saved.id);
    assert_eq!(saved.capture.activity_id, entry.capture.activity_id);
    assert_eq!(saved.capture.authorization, Authorization::Approved);
    assert_eq!(
        saved.capture.sources,
        [
            Source {
                machine: Some("example-machine".into()),
                harness: Some("codex".into()),
                native_session: Some(session.into()),
                model: Some("example-model".into()),
                t3_environment: Some("test/team".into()),
                t3_thread: Some("thread:example".into()),
                item_id: Some("item".into()),
                reference: None,
            },
            Source {
                reference: Some("https://example.org/units".into()),
                ..Source::default()
            },
        ]
    );
    assert_eq!(
        saved.operation,
        Operation::Remember {
            markdown: text.into(),
            author: Author::Agent,
            scope: Scope::Projects(
                ["example.org/team/one".into(), "example.org/team/two".into()].into()
            ),
            supersedes: Default::default(),
        }
    );

    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let result = command().arg("private").stdout(writer).output().unwrap();
    assert_eq!(result.status.code(), Some(3));
    let error = String::from_utf8(result.stderr).unwrap();
    let id = error
        .strip_prefix("error: saved ")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    assert_ne!(read(id).entry().id, entry.id);
    assert!(!error.contains("private"));

    let result = command()
        .env("SHIGAWIRE_USERNAME", "denied")
        .arg("private")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(error.contains("access"), "{error}");
    assert!(!error.contains("private"));
}

fn isolated_command(directory: &Path, program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(directory)
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn recall(db: &Database, url: &str, file: &Path, put: impl Fn(&str, Value) -> Value) {
    use shigawire::Operation;

    let directory = tempfile::tempdir().unwrap();
    let command = |program: &str| isolated_command(directory.path(), program);
    assert!(
        command("git")
            .args(["init", "--quiet"])
            .status()
            .unwrap()
            .success()
    );
    let run = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_shigawire"))
            .env("SHIGAWIRE_DATABASE_URL", url)
            .env("SHIGAWIRE_USERNAME", "writer")
            .env("SHIGAWIRE_PASSWORD_FILE", file)
            .args(args)
            .output()
            .unwrap()
    };
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap()
    };
    let records: Vec<Record> =
        serde_json::from_str(include_str!("../src/fixtures/v1.json")).unwrap();
    let [_, forget, correction, global, original] = records.as_slice() else {
        panic!()
    };
    let id = |r: &Record| r.entry().id.0.to_string();
    let capture = &global.entry().capture;
    let mut later = capture.clone();
    later.captured_at_ms += 1;
    let extra = Record::new(later, global.entry().operation.clone()).unwrap();
    db.create(original).unwrap();
    db.create(global).unwrap();
    db.create(&extra).unwrap();
    let initial = success(&["list", "--json"]);
    let initial: Vec<Value> = serde_json::from_str(&initial).unwrap();
    assert_eq!(initial.len(), 3);
    assert_eq!(initial[0]["id"], id(&extra));
    assert_eq!(initial[1]["id"], id(original));
    assert_eq!(initial[2]["id"], id(global));
    // Push the project correction past the first 32-row page.
    for _ in 0..32 {
        db.create(
            &Record::new(
                capture.clone(),
                Operation::Forget {
                    memory: extra.entry().id,
                },
            )
            .unwrap(),
        )
        .unwrap();
    }
    db.create(correction).unwrap();
    assert_eq!(success(&["list", "--json"]), "[]\n");
    let missing = run(&["show", &Uuid::new_v4().to_string()]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no visible memory"));
    for record in [original, global, &extra, correction] {
        assert_eq!(run(&["show", &id(record), "--json"]), missing);
    }
    let stale = run(&["correct", "--id", &id(original), "update"]);
    assert_eq!(stale.status.code(), Some(1));
    assert_eq!(
        stale,
        run(&[
            "correct",
            "--id",
            &id(correction),
            "--to-project",
            "example.org/team/maps",
            "update"
        ])
    );
    let key = "example.org/team/maps";
    let listed = success(&["list", "--include-project", key, "--json"]);
    assert_eq!(listed, success(&["list", "--all-projects", "--json"]));
    assert!(!listed.contains(&id(original)));
    let shown = success(&["show", &id(correction), "--project", key, "--json"]);
    assert!(
        command("git")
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
    assert_eq!(listed, success(&["list", "--json"]));
    assert_eq!(shown, success(&["show", &id(correction), "--json"]));
    assert_eq!(success(&["list", "--project", "other", "--json"]), "[]\n");
    let shown: Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["id"], id(correction));
    assert_eq!(shown["capture"], json!(correction.entry().capture));
    assert_eq!(
        serde_json::from_str::<Value>(&listed).unwrap(),
        json!([shown])
    );
    let human = success(&["show", &id(correction), "--all-projects"]);
    assert!(human.contains("2023-11-14"));
    assert!(human.contains("example-session"));
    assert!(human.contains("T3: https://app.t3.codes/threads/example-environment/example-thread"));
    assert!(human.contains("Use **metric**"));
    db.create(forget).unwrap();
    assert_eq!(run(&["show", &id(correction), "--all-projects"]), missing);
    assert_eq!(success(&["list", "--all-projects"]), "");

    assert_eq!(
        stale,
        run(&[
            "correct",
            "--id",
            &id(correction),
            "--all-projects",
            "update"
        ])
    );

    let invalid = Uuid::new_v4();
    put(
        &format!("recall/{invalid}"),
        json!({"record":{"version":"future"}}),
    );
    for args in [
        &["list"][..],
        &["show", &id(original)],
        &["correct", "--id", &id(original), "update"],
        &["forgotten"],
        &["forget", &id(original)],
        &["restore", "--forget", &id(forget)],
    ] {
        let result = run(args);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("incompatible"));
        assert!(!error.contains("future"));
    }
}

fn correct(db: &Database, url: &str, file: &Path) {
    use shigawire::{Author, Authorization, Operation, RecordId, Scope};
    use std::io::Write;

    let [_, _, left, _, original]: [Record; 5] =
        serde_json::from_str(include_str!("../src/fixtures/v1.json")).unwrap();
    let right = Record::new(left.entry().capture.clone(), left.entry().operation.clone()).unwrap();
    for record in [&original, &left, &right] {
        db.create(record).unwrap();
    }
    let id = |r: &Record| r.entry().id.0.to_string();
    let read = |id: &str| {
        db.read(RecordId(
            uuid::NonNilUuid::new(id.parse().unwrap()).unwrap(),
        ))
        .unwrap()
        .unwrap()
    };
    let run = |args: &[&str]| run_cli(url, file, args);
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let key = "example.org/team/maps";
    let activity = id(&original);
    let mut child = cli(url, file)
        .env("T3CODE_THREAD_ID", "thread:other")
        .env("CODEX_THREAD_ID", "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")
        .args([
            "correct",
            "--machine",
            "example-machine",
            "--t3-thread",
            "explicit",
            "--id",
            &id(&left),
            "--project",
            key,
            "--activity-id",
            &activity,
            "--author",
            "agent",
            "--authorization",
            "approved",
            "--source",
            "guide",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"# Units\n").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(output["activity_id"], activity);
    let updated = read(output["id"].as_str().unwrap());
    let entry = updated.entry();
    assert_eq!(entry.capture.authorization, Authorization::Approved);
    assert_eq!(entry.capture.sources.len(), 2);
    let origin = &entry.capture.sources[0];
    assert_eq!(origin.t3_thread.as_deref(), Some("explicit"));
    assert!(origin.native_session.is_none());
    assert_eq!(entry.capture.sources[1].reference.as_deref(), Some("guide"));
    let scope = Scope::Projects([key.into(), "example.org/team/atlas".into()].into());
    assert_eq!(
        entry.operation,
        Operation::Remember {
            markdown: "# Units\n".into(),
            author: Author::Agent,
            scope: scope.clone(),
            supersedes: [left.entry().id].into()
        }
    );
    assert_eq!(read(&id(&left)), left);
    success(&["show", &id(&right), "--all-projects"]);
    let merged = success(&[
        "correct",
        "--all-projects",
        "--id",
        &id(&updated),
        "--id",
        &id(&right),
        "Merged",
    ]);
    assert_eq!(
        read(&merged).entry().operation,
        Operation::Remember {
            markdown: "Merged".into(),
            author: Author::User,
            scope,
            supersedes: [entry.id, right.entry().id].into()
        }
    );

    let independent = success(&["remember", "Independent"]);
    let combine = |other: &str| {
        run(&[
            "correct",
            "--include-project",
            key,
            "--id",
            &merged,
            "--id",
            other,
            "private",
        ])
    };
    let missing = combine(&Uuid::new_v4().to_string());
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("not visible"));
    assert_eq!(combine(&id(&left)), missing);
    assert_eq!(combine(&id(&right)), missing);
    let conflict = combine(&independent);
    assert_eq!(conflict.status.code(), Some(1));
    assert!(conflict.stdout.is_empty());
    let error = String::from_utf8(conflict.stderr).unwrap();
    assert!(error.contains("--global") && error.contains("--to-project"));
    assert!(!error.contains("private"));

    let global = success(&[
        "correct",
        "--include-project",
        key,
        "--id",
        &merged,
        "--id",
        &independent,
        "--global",
        "Combined",
    ]);
    assert_eq!(
        read(&global).entry().operation,
        Operation::Remember {
            markdown: "Combined".into(),
            author: Author::User,
            scope: Scope::Global,
            supersedes: [read(&merged).entry().id, read(&independent).entry().id].into()
        }
    );
    let moved = success(&[
        "correct",
        "--id",
        &global,
        "--to-project",
        "one",
        "--to-project",
        "two",
        "Moved",
    ]);
    assert_eq!(success(&["list", "--json"]), "[]");
    let list: Value =
        serde_json::from_str(&success(&["list", "--all-projects", "--json"])).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], moved);
    assert_eq!(list[0]["scope"], json!({"projects":["one","two"]}));
}

fn forget(db: &Database, url: &str, file: &Path) {
    use shigawire::{Authorization, Operation};

    let run = |args: &[&str]| run_cli(url, file, args);
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let json = |args: &[&str]| serde_json::from_str::<Value>(&success(args)).unwrap();
    let read = |id: &str| {
        db.read(serde_json::from_value(json!(id)).unwrap())
            .unwrap()
            .unwrap()
    };
    let id = |r: &Record| r.entry().id.0.to_string();
    let [_, _, correction, independent, original]: [Record; 5] =
        serde_json::from_str(include_str!("../src/fixtures/v1.json")).unwrap();
    db.create(&original).unwrap();
    db.create(&independent).unwrap();
    let target = id(&original);
    let activity = original.entry().capture.activity_id.0.to_string();
    let saved = json(&[
        "forget",
        &target,
        "--authorization",
        "approved",
        "--activity-id",
        &activity,
        "--source",
        "guide",
        "--json",
    ]);
    assert_eq!(saved["activity_id"], activity);
    let first = read(saved["id"].as_str().unwrap());
    assert_eq!(
        first.entry().operation,
        Operation::Forget {
            memory: original.entry().id
        }
    );
    assert_eq!(first.entry().capture.authorization, Authorization::Approved);
    assert_eq!(
        first.entry().capture.sources[0].machine.as_deref(),
        Some("example-machine")
    );
    assert_eq!(
        first.entry().capture.sources[1].reference.as_deref(),
        Some("guide")
    );
    assert_eq!(read(&target), original);

    // A concurrent consolidation changes scope. Only the original direct
    // target should carry the Forget ID, even though it is now superseded.
    db.create(&correction).unwrap();
    let key = "example.org/team/maps";
    let hidden = json(&["forgotten", "--project", key, "--json"]);
    assert_eq!(hidden.as_array().unwrap().len(), 2);
    assert_eq!(hidden[0]["id"], id(&correction));
    assert_eq!(hidden[0]["forget_ids"], json!([]));
    assert_eq!(hidden[1]["id"], target);
    assert_eq!(hidden[1]["forget_ids"], json!([id(&first)]));
    assert_eq!(
        json(&["forgotten", "--project", "other", "--json"]),
        json!([hidden[1]])
    );
    let human = success(&["forgotten"]);
    assert!(human.contains("Use metres"));
    assert!(human.contains(&format!("Forget: {}", id(&first))));
    assert_eq!(success(&["list", "--all-projects", "--json"]), "[]");
    let missing = Uuid::new_v4().to_string();
    assert_eq!(
        run(&["show", &id(&correction), "--all-projects"]),
        run(&["show", &missing])
    );
    let restored = success(&["restore", "--forget", &id(&first), "--item-id", "item"]);
    let restore = read(&restored);
    let origin = &restore.entry().capture.sources[0];
    assert_eq!(origin.machine.as_deref(), Some("example-machine"));
    assert_eq!(origin.item_id.as_deref(), Some("item"));
    assert_eq!(success(&["forgotten", "--all-projects"]), "");
    assert_eq!(success(&["list", "--project", "other"]), "");
    let unknown = run(&["forget", &missing]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(unknown.stdout.is_empty());
    assert_eq!(
        run(&["forget", &id(&correction), "--project", "other"]),
        unknown
    );
    assert_eq!(run(&["forget", &target]), unknown);

    // An unseen Forget arrives after restore, alongside another active Forget.
    let second = success(&["forget", &id(&correction), "--include-project", key]);
    let late = Record::new(
        first.entry().capture.clone(),
        first.entry().operation.clone(),
    )
    .unwrap();
    db.create(&late).unwrap();
    let scoped = success(&["forgotten", "--project", "other", "--json"]);
    assert!(!scoped.contains(&second));
    assert!(!scoped.contains(&id(&correction)));
    assert!(scoped.contains(&id(&late)));
    let invalid = run(&["restore", "--forget", &missing]);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stdout.is_empty());
    for bad in [&target, &id(&first), &restored, &second, &missing] {
        assert_eq!(
            run(&[
                "restore",
                "--forget",
                &id(&late),
                "--forget",
                bad,
                "--project",
                "other"
            ]),
            invalid
        );
    }
    assert_eq!(
        run(&["forget", &id(&correction), "--all-projects"]),
        unknown
    );
    assert!(
        !run(&["restore", "--forget", &id(&late), "--source", " "])
            .status
            .success()
    );
    let (count, _) = db
        .read_changes::<Error>(&Checkpoint::default(), 32.try_into().unwrap(), |_| Ok(()))
        .unwrap();
    assert_eq!(count, 7);
    let partial = json(&["restore", "--forget", &second, "--project", key, "--json"]);
    assert_eq!(
        read(partial["id"].as_str().unwrap()).entry().operation,
        Operation::Restore {
            forgets: [read(&second).entry().id].into()
        }
    );
    assert_eq!(success(&["list", "--all-projects"]), "");
    let another = Record::new(
        first.entry().capture.clone(),
        first.entry().operation.clone(),
    )
    .unwrap();
    db.create(&another).unwrap();
    let active = json(&["forgotten", "--json"]);
    let mut ids = [id(&late), id(&another)];
    ids.sort();
    assert_eq!(active[0]["forget_ids"], json!(ids));
    success(&["restore", "--forget", &ids[0], "--forget", &ids[1]]);
    assert_eq!(success(&["forgotten", "--all-projects"]), "");
    assert_eq!(
        json(&["list", "--all-projects", "--json"])[0]["id"],
        id(&correction)
    );
}
