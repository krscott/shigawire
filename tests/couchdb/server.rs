use base64::prelude::*;
use serde_json::{Value, json};
use shigawire::storage::Database;
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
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
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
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

pub struct Local {
    _server: Server,
    _dir: tempfile::TempDir,
    pub url: String,
    pub file: PathBuf,
    pub agent: Agent,
    pub auth: String,
}

pub fn private_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

impl Local {
    pub fn new() -> Self {
        let dir = private_dir();
        let admin = Uuid::new_v4().to_string();
        let auth = format!("Basic {}", BASE64_STANDARD.encode(format!("admin:{admin}")));
        let agent: Agent = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        let (server, url) = start(dir.path(), &admin, &agent, &auth);
        let file = dir.path().join("password");
        let db = Local {
            _server: server,
            _dir: dir,
            url,
            file,
            agent,
            auth,
        };
        let password = Uuid::new_v4().to_string();
        fs::write(&db.file, &password).unwrap();
        db.put(
            "_users/org.couchdb.user:writer",
            json!({
                "type":"user", "name":"writer", "roles":[], "password":password
            }),
        );
        db
    }

    pub fn put(&self, path: &str, value: Value) -> Value {
        let mut response = self
            .agent
            .put(format!("{}/{path}", self.url))
            .header("Authorization", &self.auth)
            .content_type("application/json")
            .send(value.to_string())
            .unwrap();
        serde_json::from_slice::<Value>(&response.body_mut().read_to_vec().unwrap()).unwrap()
    }

    pub fn database(&self, name: &str) -> Database {
        self.put(name, json!({}));
        self.put(
            &format!("{name}/_security"),
            json!({"members":{"names":["writer"]}}),
        );
        Database::new(&format!("{}/{name}", self.url), "writer", &self.file).unwrap()
    }
}
