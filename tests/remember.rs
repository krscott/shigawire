use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn reject_bad_input_before_connecting_without_echoing_it() {
    let oversized = vec![b'x'; 1024 * 1024 + 1];
    for (args, input, expected) in [
        (vec![], &b" \n"[..], "blank"),
        (vec![], &b"private\xff"[..], "UTF-8"),
        (vec![], &oversized[..], "1 MiB"),
        (vec!["private", "--project", " padded"], &[][..], "project"),
        (vec!["private", "--source", " "], &[][..], "source"),
        (vec!["private", "--activity-id", "invalid"], &[][..], "UUID"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_shigawire"))
            .env_clear()
            .arg("remember")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("private"));
    }
}

#[test]
fn correct_requires_ids_and_unambiguous_scope_before_connecting() {
    let id = "00000000-0000-4000-8000-000000000001";
    for args in [
        vec![],
        vec!["--id", "invalid"],
        vec!["--id", "00000000-0000-0000-0000-000000000000"],
        vec!["--id", id, "--global", "--to-project", "maps"],
        vec!["--id", id, "--all-projects", "--project", "maps"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_shigawire"))
            .env_clear()
            .arg("correct")
            .args(args)
            .arg("private")
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(!error.contains("SHIGAWIRE_DATABASE_URL"), "{error}");
        assert!(!error.contains("private"));
    }
}

#[test]
fn reject_invalid_metadata_before_reading_stdin_or_history() {
    for args in [
        &["remember"][..],
        &["correct", "--id", "00000000-0000-4000-8000-000000000001"],
    ] {
        for flag in ["--author", "--authorization", "--activity-id"] {
            let (reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(&[0xff]).unwrap();
            drop(writer);
            let result = Command::new(env!("CARGO_BIN_EXE_shigawire"))
                .env_clear()
                .args(args)
                .args([flag, "invalid"])
                .stdin(reader)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(1));
            assert!(String::from_utf8(result.stderr).unwrap().contains(flag));
        }
    }
}

#[test]
fn forget_and_restore_require_explicit_valid_targets() {
    let id = "00000000-0000-4000-8000-000000000001";
    let nil = "00000000-0000-0000-0000-000000000000";
    for args in [
        &["forget"][..],
        &["forget", nil],
        &["forget", "private"],
        &["forget", id, "--author", "user"],
        &["restore"],
        &["restore", "--forget", nil],
        &["restore", "--forget", id, "--forget", "private"],
        &[
            "restore",
            "--forget",
            id,
            "--project",
            "maps",
            "--all-projects",
        ],
        &["restore", "--forget", id, "--activity-id", nil],
        &["restore", "--forget", id, "--source", " "],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_shigawire"))
            .env_clear()
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(!error.contains("SHIGAWIRE_DATABASE_URL"), "{error}");
        assert!(!error.contains("private"));
    }
}
