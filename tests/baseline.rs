use std::process::Command;

#[test]
fn baseline_reports_fixture_figures() {
    let out = std::env::temp_dir().join(format!("beacon-baseline-{}.md", std::process::id()));
    let logs = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logs");
    let run = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["baseline", "--logs", logs, "--days", "36500", "--out"])
        .arg(&out)
        // A build under target/ needs a home that is not the user's (decision 0053); with
        // --out, baseline never creates it.
        .env(
            "BEACON_HOME",
            std::env::temp_dir().join("beacon-baseline-home"),
        )
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report = std::fs::read_to_string(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    // The figures as JSON, written beside the report.
    std::fs::remove_file(out.with_extension("json")).unwrap();
    for expected in [
        "- Files parsed: 2",
        "- Runs counted: 2 (main 1, subagent 1)",
        "- Lines skipped: 1",
        "| Turns | 4 |",
        "| Input tokens, total | 19,918 |",
        "| Output tokens | 180 |",
        "| Typed prompts | 1 |",
        "| Compactions | 1 |",
        "| Read | 2 | 20 | 5 | 36.4% | 0 |",
        "| Test | 1 | 15 | 3 | 27.3% | 4,096 |",
        "| Same range | 1 | 10 | 50.0% |",
        "| `/work/demo/src/app.ts` | 2 | 20 |",
        "| Docs | 1 | 50.0% |",
        "| builder | 1 | 1 | 702 |",
    ] {
        assert!(
            report.contains(expected),
            "missing {expected:?} in\n{report}"
        );
    }
}

#[test]
fn an_out_path_ending_in_json_keeps_the_report() {
    let dir = std::env::temp_dir().join(format!("beacon-baseline-json-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = dir.join("report.json");
    let logs = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logs");
    let run = Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(["baseline", "--logs", logs, "--days", "36500", "--out"])
        .arg(&out)
        // A build under target/ needs a home that is not the user's (decision 0053); with
        // --out, baseline never creates it.
        .env(
            "BEACON_HOME",
            std::env::temp_dir().join("beacon-baseline-home"),
        )
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));
    let report = std::fs::read_to_string(&out).unwrap();
    let data = std::fs::read_to_string(dir.join("report.data.json")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(report.starts_with("# Beacon baseline\n"), "{report}");
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["totals"]["turns"], 4);
}
