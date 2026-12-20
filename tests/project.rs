use std::path::Path;
use std::process::Command;

use shigawire::Scope;
use shigawire::project::{Recall, git_project};
use tempfile::tempdir;

fn git(directory: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(directory)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

fn projects<const N: usize>(names: [&str; N]) -> Scope {
    Scope::Projects(names.map(String::from).into())
}

#[test]
fn clones_and_linked_worktrees_recall_the_fork_alongside_global_memories() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "seed"]);
    git(
        &root.join("seed"),
        &[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=test@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "seed",
        ],
    );
    git(root, &["clone", "seed", "one"]);
    git(root, &["clone", "seed", "two"]);
    let one = root.join("one");
    let two = root.join("two");
    assert_eq!(git_project(&one), None);
    git(
        &one,
        &[
            "remote",
            "set-url",
            "origin",
            "git@example.org:fork/app.git",
        ],
    );
    git(
        &one,
        &["remote", "add", "upstream", "https://example.org/team/app"],
    );
    git(&one, &["worktree", "add", "--detach", "../linked"]);
    git(
        &two,
        &[
            "remote",
            "set-url",
            "origin",
            "https://token@example.org/fork/app",
        ],
    );
    let nested = root.join("linked/subdir");
    std::fs::create_dir(&nested).unwrap();

    let fork = "example.org/fork/app";
    let upstream = "example.org/team/app";
    for directory in [&one, &two, &nested] {
        assert_eq!(git_project(directory).as_deref(), Some(fork));
        let mut recall = Recall::current(directory, None).unwrap();
        assert!(recall.matches(&Scope::Global));
        assert!(recall.matches(&projects([fork])));
        assert!(recall.matches(&projects(["other", fork])));
        assert!(!recall.matches(&projects([upstream])));
        recall.include(upstream).unwrap();
        assert!(recall.matches(&projects([fork])));
        assert!(recall.matches(&projects([upstream])));
        assert!(!recall.matches(&projects(["other"])));
    }

    let component = Recall::current(&nested, Some("component")).unwrap();
    assert!(component.matches(&projects(["component"])));
    assert!(!component.matches(&projects([fork])));

    git(&one, &["remote", "remove", "origin"]);
    git(&one, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &nested,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://example.org/fork/app",
        ],
    );
    assert_eq!(git_project(&nested).as_deref(), Some(fork));
    assert_eq!(git_project(&one).as_deref(), Some(upstream));
}

#[test]
fn a_valueless_url_still_makes_origin_ambiguous() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init"]);
    std::fs::write(
        dir.join(".git/config"),
        "[remote \"origin\"]\nurl = https://example.org/fork/app\nurl\n",
    )
    .unwrap();
    assert_eq!(git_project(dir), None);
}

#[test]
fn missing_or_ambiguous_remotes_do_not_guess_a_project() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    assert!(Recall::All.matches(&Scope::Global));
    assert!(Recall::All.matches(&projects(["other"])));
    assert_eq!(Scope::default(), Scope::Global);
    let explicit = Recall::current(dir, Some("notes")).unwrap();
    assert!(explicit.matches(&projects(["notes"])));
    assert!(!explicit.matches(&projects(["Notes"])));
    for id in ["", " padded", "padded ", "a\nb"] {
        assert!(Recall::current(dir, Some(id)).is_err());
    }

    git(dir, &["init"]);
    assert_eq!(git_project(dir), None);
    let recall = Recall::current(dir, None).unwrap();
    assert_eq!(recall, Recall::Projects(Default::default()));
    assert!(recall.matches(&Scope::Global));
    assert!(!recall.matches(&projects(["other"])));
    git(
        dir,
        &["remote", "add", "team", "https://example.org/team/app"],
    );
    assert_eq!(git_project(dir).as_deref(), Some("example.org/team/app"));
    git(
        dir,
        &["remote", "add", "other", "https://example.org/other/app"],
    );
    assert_eq!(git_project(dir), None);
    git(dir, &["remote", "add", "origin", "/tmp/local"]);
    assert_eq!(git_project(dir), None);
    git(
        dir,
        &[
            "remote",
            "set-url",
            "--add",
            "origin",
            "https://example.org/fork/app",
        ],
    );
    assert_eq!(git_project(dir), None);
}
