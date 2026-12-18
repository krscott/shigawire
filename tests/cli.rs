use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_shigawire"))
        .args(args)
        .output()
        .expect("failed to run shigawire")
}

#[test]
fn no_arguments_show_help() {
    let help = run(&[]);
    assert!(help.status.success(), "{help:?}");
    assert!(help.stderr.is_empty());
    let text = std::str::from_utf8(&help.stdout).unwrap();
    assert!(text.contains("Usage: shigawire"));
    assert!(text.contains("--help"));
    assert!(text.contains("--version"));
    for flag in ["-h", "--help"] {
        assert_eq!(run(&[flag]), help);
    }
}

#[test]
fn version_matches_manifest() {
    for flag in ["-V", "--version"] {
        let output = run(&[flag]);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        assert_eq!(
            output.stdout,
            concat!("shigawire ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
        );
    }
}

#[test]
fn unexpected_arguments_explain_how_to_get_help() {
    for args in [&["unknown"][..], &["--bad"], &["--version", "extra"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        let error = std::str::from_utf8(&output.stderr).unwrap();
        assert!(error.contains(args.last().unwrap()));
        assert!(error.contains("shigawire --help"));
    }
}
