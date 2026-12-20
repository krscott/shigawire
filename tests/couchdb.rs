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
    let mut checkpoint = Checkpoint::default();
    let mut delivered = Vec::new();
    let next = |checkpoint: &mut Checkpoint, out: &mut Vec<Record>| {
        feed.read_changes(checkpoint, limit, |record| {
            out.push(record);
            Ok::<_, Error>(())
        })
        .unwrap()
    };
    assert_eq!(next(&mut checkpoint, &mut delivered), 0);
    for record in &records {
        feed.create(record).unwrap();
    }
    let start = checkpoint.clone();
    let mut calls = 0;
    let stopped = feed.read_changes(&mut checkpoint, limit, |_| {
        calls += 1;
        if calls == 2 {
            Err(Error::Unconfirmed)
        } else {
            Ok(())
        }
    });
    assert!(matches!(stopped, Err(Error::Unconfirmed)));
    assert!(checkpoint == start);

    assert_eq!(next(&mut checkpoint, &mut delivered), 2);
    let mut resumed = serde_json::from_value(json!(checkpoint)).unwrap();
    assert_eq!(next(&mut resumed, &mut delivered), 2);
    assert_eq!(next(&mut resumed, &mut delivered), 1);
    assert_eq!(next(&mut resumed, &mut delivered), 0);
    assert_eq!(delivered.len(), records.len());
    assert!(records.iter().all(|r| delivered.contains(r)));

    feed.create(&large).unwrap();
    delivered.clear();
    assert_eq!(next(&mut resumed, &mut delivered), 1);
    assert!(delivered == [large]);

    let rejected = |db: &Database, checkpoint: &mut Checkpoint| {
        let before = checkpoint.clone();
        let result = db.read_changes::<Error>(checkpoint, limit, |_| panic!("invalid delivery"));
        assert!(*checkpoint == before);
        result.unwrap_err()
    };
    let mut unknown = json!(first);
    let unknown_id = Uuid::new_v4();
    unknown["id"] = json!(unknown_id);
    unknown["version"] = json!("future");
    put(&format!("feed/{unknown_id}"), json!({"record":unknown}));
    assert!(matches!(
        rejected(&feed, &mut resumed),
        Error::InvalidDocument
    ));

    let foreign = database("foreign");
    put("foreign/unrecognized", json!({"record":first}));
    assert!(matches!(
        rejected(&foreign, &mut Checkpoint::default()),
        Error::InvalidDocument
    ));

    let deleted = database("deleted");
    let deleted_path = format!("deleted/{}", fourth.entry().id.0);
    let rev = put(&deleted_path, json!({"record":fourth}))["rev"].clone();
    put(&deleted_path, json!({"_rev":rev,"_deleted":true}));
    assert!(matches!(deleted.create(fourth), Err(Error::Conflict)));
    assert!(matches!(
        rejected(&deleted, &mut Checkpoint::default()),
        Error::Conflict
    ));

    let conflicts = database("conflicts");
    for (rev, deleted) in [("1-aaaa", false), ("1-bbbb", true)] {
        put(
            &format!("conflicts/{}?new_edits=false", id.0),
            json!({"_rev":rev, "_deleted":deleted, "record":first}),
        );
    }
    assert!(matches!(
        rejected(&conflicts, &mut Checkpoint::default()),
        Error::Conflict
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
        rejected(&missing, &mut resumed),
        Error::Http(StatusCode::NOT_FOUND)
    ));
    assert!(matches!(
        missing.read(id),
        Err(Error::Http(StatusCode::NOT_FOUND))
    ));
    fs::write(&file, Uuid::new_v4().to_string()).unwrap();
    let wrong = Database::new(&format!("{url}/notes"), "writer", &file).unwrap();
    assert!(matches!(wrong.read(id), Err(Error::AccessDenied)));
    assert!(matches!(
        rejected(&wrong, &mut resumed),
        Error::AccessDenied
    ));
}
