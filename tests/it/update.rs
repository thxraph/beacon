//! The check for a newer release (decision 0057) through `beacon doctor`: curl reads a
//! `file://` fixture named by `BEACON_UPDATE_URL`, so no test reaches the network. Each test
//! uses its own Beacon home and stops the daemon doctor starts.

use crate::common;

use common::{Guard, exe, folder};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The address of a fixture under `tests/fixtures/update/`, or of a file that does not exist.
fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/update")
        .join(name);
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    format!("file:///{}", text.trim_start_matches('/'))
}

/// `beacon doctor`'s output for `home` (created), with `BEACON_UPDATE_URL` set to `url`.
fn doctor(dir: &Path, home: &Path, url: &str) -> String {
    std::fs::create_dir_all(home).unwrap();
    let out = Command::new(exe())
        .args(["doctor", "--claude-dir"])
        .arg(dir.join("claude"))
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_UPDATE_URL", url)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stored(home: &Path) -> Value {
    let text = std::fs::read_to_string(home.join("update.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn doctor_checks_once_and_names_a_newer_release() {
    let (dir, home) = folder("update", "newer");
    let _guard = Guard(home.clone());
    let said = doctor(&dir, &home, &fixture("release.json"));
    let line = format!(
        "note: Beacon 99.0.0 is available (running {VERSION}): \
         https://github.com/thxraph/beacon/releases/tag/v99.0.0, see docs/upgrading.md"
    );
    assert!(said.contains(&line), "{said}");
    let s = stored(&home);
    assert_eq!(s["latest"], "99.0.0", "{s}");
    assert_eq!(s["published"], "2026-11-30T09:00:00Z", "{s}");
    assert!(
        s["error"].is_null() && s["checked"].as_i64().unwrap() > 0,
        "{s}"
    );
    // A result younger than 48 hours is read, not checked again.
    let said = doctor(&dir, &home, &fixture("older.json"));
    assert!(said.contains(&line), "{said}");
    assert_eq!(stored(&home), s);
}

#[test]
fn doctor_says_up_to_date_or_why_it_could_not_check_never_a_problem() {
    let (dir, home) = folder("update", "older");
    let _guard = Guard(home.clone());
    let said = doctor(&dir, &home, &fixture("older.json"));
    let up = format!("ok  Beacon {VERSION} is up to date (checked ");
    assert!(said.contains(&up), "{said}");

    // A stale result is checked again; the failure is recorded, the release known before kept.
    let mut s = stored(&home);
    s["checked"] = Value::from(1);
    std::fs::write(home.join("update.json"), s.to_string()).unwrap();
    let said = doctor(&dir, &home, &fixture("missing.json"));
    assert!(
        said.contains("note: could not check for a new version ("),
        "{said}"
    );
    assert!(!said.contains("PROBLEM  could not check"), "{said}");
    let s = stored(&home);
    assert!(
        s["error"].is_string() && s["checked"].as_i64().unwrap() > 1,
        "{s}"
    );
    assert_eq!(s["latest"], "0.0.1", "{s}");

    // Checks off and nothing stored: doctor says so and writes nothing.
    let (dir, home) = folder("update", "off");
    let _guard = Guard(home.clone());
    let said = doctor(&dir, &home, "off");
    assert!(
        said.contains("note: not checked for a new version yet (BEACON_UPDATE_URL is off)"),
        "{said}"
    );
    assert!(!home.join("update.json").exists());
}
