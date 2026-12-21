use std::path::Path;

use serde_json::{Value, json};
use shigawire::{Record, storage::Database};
use uuid::Uuid;

use super::cli;

pub(super) fn inspect(db: &Database, url: &str, file: &Path) {
    let group = Uuid::new_v4().to_string();
    let run = |args: &[&str]| cli(url, file).args(args).output().unwrap();
    let success = |args: &[&str]| {
        let result = run(args);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap()
    };
    let write = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["--machine", "example", "--activity-id", &group, "--json"]);
        let receipt: Value = serde_json::from_str(&success(&args)).unwrap();
        assert_eq!(receipt["activity_id"], group);
        receipt["id"].as_str().unwrap().to_owned()
    };
    let rows = |args: &[&str]| {
        let mut args = args.to_vec();
        args.push("--json");
        serde_json::from_str::<Vec<Value>>(&success(&args)).unwrap()
    };
    let activity = ["activity", "--activity-id", &group, "--project", "maps"];
    let root = write(&["remember", "--project", "maps", "original"]);
    let other = write(&["remember", "--project", "atlas", "unrelated"]);
    let failed = run(&[
        "correct",
        "--project",
        "maps",
        "--id",
        &root,
        "--id",
        &other,
        "--machine",
        "example",
        "--activity-id",
        &group,
        "--json",
        "rejected",
    ]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert!(!String::from_utf8(failed.stderr).unwrap().contains(&other));
    let saved = rows(&activity);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["id"], root);
    assert_eq!(saved[0]["superseded"], false);
    assert_eq!(rows(&["activity", "--all-projects"]).len(), 2);

    let left = success(&[
        "correct",
        "--id",
        &root,
        "--project",
        "maps",
        "--to-project",
        "atlas",
        "--machine",
        "example",
        "private branch",
    ])
    .trim()
    .to_owned();
    let branch = db
        .read(serde_json::from_value(json!(left)).unwrap())
        .unwrap()
        .unwrap();
    let private_activity = branch.entry().capture.activity_id.0.to_string();
    // Replicate a concurrent correction with the same timestamp.
    let mut sibling = json!(branch);
    let right = Uuid::new_v4().to_string();
    sibling["id"] = json!(right);
    sibling["capture"]["activity_id"] = json!(group);
    sibling["operation"]["remember"]["scope"] = json!({"projects":["maps"]});
    sibling["operation"]["remember"]["markdown"] =
        json!(format!("Supersedes: {right}\nright\u{1b}\u{202e}"));
    db.create(&serde_json::from_value::<Record>(sibling).unwrap())
        .unwrap();
    let tip = write(&[
        "correct",
        "--id",
        &left,
        "--project",
        "atlas",
        "--to-project",
        "maps",
        "--to-project",
        "extra",
        "returned",
    ]);
    let history = ["history", &root, "--project", "maps"];
    let human = success(&history);
    assert!(human.contains(&format!("  Supersedes: {root}\n")));
    assert!(human.contains(&format!("  | Supersedes: {right}\n")));
    let versions = rows(&history);
    assert_eq!(versions.len(), 3);
    let version = |id: &str| versions.iter().find(|v| v["id"] == id).unwrap();
    assert_eq!(version(&root)["superseded"], true);
    assert_eq!(version(&right)["supersedes"], json!([root]));
    assert_eq!(version(&tip)["supersedes"], json!([]));
    assert_eq!(version(&tip)["scope"], json!({"projects":["maps"]}));
    assert_eq!(version(&tip)["operation"], "correct");
    for id in [&tip, &right] {
        assert_eq!(version(id)["superseded"], false);
        assert_eq!(rows(&["history", id, "--project", "maps"]), versions);
    }
    assert_eq!(rows(&["history", &right, "--all-projects"]).len(), 4);
    assert!(
        rows(&[
            "activity",
            "--activity-id",
            &private_activity,
            "--project",
            "maps"
        ])
        .is_empty()
    );
    let missing = run(&["history", &Uuid::new_v4().to_string(), "--project", "maps"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(run(&["history", &left, "--project", "maps"]), missing);

    let merged = write(&[
        "correct",
        "--project",
        "maps",
        "--id",
        &right,
        "--id",
        &tip,
        "--to-project",
        "maps",
        "combined",
    ]);
    let hide = write(&[
        "forget",
        &merged,
        "--project",
        "maps",
        "--source",
        "sensitive",
    ]);
    let outside = write(&["forget", &other, "--project", "atlas"]);
    for args in [&history[..], &activity] {
        let hidden = rows(args);
        assert_eq!(hidden.len(), 5);
        let combined = hidden.iter().find(|v| v["id"] == merged).unwrap();
        let mut parents = [&right, &tip];
        parents.sort();
        assert_eq!(combined["supersedes"], json!(parents));
        for event in hidden {
            if event["id"] == hide {
                assert_eq!(event["memory"], merged);
            } else {
                assert_eq!(event["forgotten"], true);
                assert_eq!(event["markdown"], Value::Null);
            }
        }
        let human = success(args);
        assert!(human.contains("[forgotten]"));
        assert!(!human.contains("combined"));
        let mut opted_in = args.to_vec();
        opted_in.push("--include-forgotten");
        assert!(success(&opted_in).contains("combined"));
        assert!(rows(&opted_in).iter().any(|v| v["markdown"] == "combined"));
    }

    let restore = write(&[
        "restore",
        "--all-projects",
        "--forget",
        &hide,
        "--forget",
        &outside,
        "--source",
        "sensitive",
    ]);
    for args in [&history[..], &activity] {
        let restored = rows(args);
        assert_eq!(restored.len(), 6);
        let undo = restored.iter().find(|v| v["id"] == restore).unwrap();
        assert_eq!(undo["forgets"], json!([hide]));
        let mut json_args = args.to_vec();
        json_args.push("--json");
        for output in [success(args), success(&json_args)] {
            assert!(output.contains("combined"));
            assert!(output.contains(&restore));
            assert!(output.contains("\\u202e"));
            assert!(!output.contains(['\u{1b}', '\u{202e}']));
            for secret in [
                &left[..],
                &private_activity,
                &other,
                &outside,
                "private branch",
                "atlas",
                "extra",
                "sensitive",
            ] {
                assert!(!output.contains(secret));
            }
        }
    }
    let all = rows(&["activity", "--all-projects"]);
    assert_eq!(all.len(), 9);
    assert!(
        all.windows(2)
            .filter(|pair| pair[0]["activity_id"] != pair[1]["activity_id"])
            .count()
            == 1
    );
}
