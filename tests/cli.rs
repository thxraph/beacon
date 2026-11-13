use std::process::{Command, Output};

fn beacon(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(args)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn help_lists_every_command() {
    let out = beacon(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    for name in [
        "init", "index", "status", "locate", "pack", "read", "schema", "impact", "run", "note",
        "ledger", "bench", "baseline", "doctor", "serve",
    ] {
        assert!(stdout.contains(name), "help is missing {name}");
    }
}

#[test]
fn status_is_a_stub() {
    let out = beacon(&["status"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not implemented yet"));
}

#[test]
fn locate_with_options_parses() {
    let out = beacon(&["locate", "foo", "--kind", "docs", "--budget", "400"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not implemented yet"));
}

// clap also exits with 2 on usage errors, so tell the two apart by stderr.
#[test]
fn run_without_command_is_a_usage_error() {
    let out = beacon(&["run"]);
    assert_ne!(out.status.code(), Some(0));
    let err = stderr(&out);
    assert!(err.contains("Usage"));
    assert!(!err.contains("not implemented yet"));
}
