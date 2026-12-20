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
