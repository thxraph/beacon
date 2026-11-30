//! The check for a newer release of Beacon (decision 0057). About once a day the daemon asks
//! GitHub for the project's latest release, through the `curl` program, and keeps the answer in
//! `<home>/update.json`; `beacon doctor` and the page's top bar read that file, never the
//! network. A failed check is recorded there and shows nothing else.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Where the latest release is asked for.
const API: &str = "https://api.github.com/repos/thxraph/beacon/releases/latest";

/// The start of the project's own pages on GitHub. A release's address comes from the network,
/// so it is kept only when it is one of them (`is_project_page`).
pub const PAGES: &str = "https://github.com/thxraph/beacon/";

/// The longest one check may take, and the longest it may wait for a connection, in seconds.
const MAX_TIME: &str = "10";
const CONNECT_TIME: &str = "5";

/// The daemon's first check comes this long after it starts, off every request's path.
const FIRST: Duration = Duration::from_secs(60);

/// The time between two checks, counted from the last one any process stored.
const DAY: i64 = 24 * 3600;

/// Past this age, or with no stored result, `beacon doctor` checks once itself.
pub const STALE: i64 = 48 * 3600;

/// The stored result of the last check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    /// The latest release's version, from its tag without a leading `v`.
    #[serde(default)]
    pub latest: Option<String>,
    /// Its page, when it is one of the project's (`PAGES`).
    #[serde(default)]
    pub url: Option<String>,
    /// When it was published, as GitHub gives it.
    #[serde(default)]
    pub published: Option<String>,
    /// When the last check ran, in unix seconds.
    #[serde(default)]
    pub checked: i64,
    /// Why the last check failed; none when it succeeded. The release found before is kept.
    #[serde(default)]
    pub error: Option<String>,
}

/// One release as GitHub's answer gives it.
#[derive(Debug, PartialEq)]
pub struct Release {
    pub latest: String,
    pub url: Option<String>,
    pub published: Option<String>,
}

/// `<home>/update.json`.
pub fn file(home: &Path) -> PathBuf {
    home.join("update.json")
}

/// The address to check: `BEACON_UPDATE_URL` when it is set (`off`: none; tests point it at a
/// `file://` fixture), else GitHub's, except for a development build (under `target/`), which
/// checks only when the variable names an address.
pub fn url() -> Option<String> {
    match std::env::var("BEACON_UPDATE_URL") {
        Ok(v) if v == "off" => None,
        Ok(v) if !v.is_empty() => Some(v),
        _ => {
            let dev = std::env::current_exe().is_ok_and(|e| crate::home::is_dev_build(&e));
            (!dev).then(|| API.to_string())
        }
    }
}

/// Why `url` gives none, for doctor's line.
fn why_off() -> &'static str {
    match std::env::var("BEACON_UPDATE_URL") {
        Ok(v) if v == "off" => "BEACON_UPDATE_URL is off",
        _ => "a development build checks only when BEACON_UPDATE_URL is set",
    }
}

/// A version `X.Y.Z`, with or without a leading `v`. Anything else, a pre-release suffix
/// (`0.3.0-rc.1`) included, is none, so it is never taken as newer.
pub fn version(s: &str) -> Option<[u64; 3]> {
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let parts = s
        .split('.')
        .map(|p| match p.bytes().all(|b| b.is_ascii_digit()) {
            true => p.parse().ok(),
            false => None,
        })
        .collect::<Option<Vec<u64>>>()?;
    parts.try_into().ok()
}

/// Whether the release `tag` is strictly newer than the version `running`, both readable.
pub fn is_newer(tag: &str, running: &str) -> bool {
    matches!((version(tag), version(running)), (Some(a), Some(b)) if a > b)
}

/// Whether `url` is one of the project's pages on GitHub: under `PAGES`, its path of letters,
/// digits and `. _ - /` only, with no `.` or `..` segment.
pub fn is_project_page(url: &str) -> bool {
    url.strip_prefix(PAGES).is_some_and(|rest| {
        url.len() <= 200
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
            && rest.split('/').all(|seg| seg != "." && seg != "..")
    })
}

/// The release in GitHub's answer for `releases/latest`: its `tag_name` (printable, at most
/// 64 characters, a leading `v` dropped), its `html_url` when it is one of the project's pages,
/// and its `published_at`.
pub fn parse(body: &str) -> Result<Release> {
    let v: Value = serde_json::from_str(body).context("the answer is not JSON")?;
    let tag = v["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow!("the answer has no tag_name"))?;
    if tag.is_empty() || tag.len() > 64 || !tag.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("the answer's tag_name is not a version");
    }
    let latest = tag.strip_prefix(['v', 'V']).unwrap_or(tag).to_string();
    let url = v["html_url"]
        .as_str()
        .filter(|u| is_project_page(u))
        .map(str::to_string);
    let published = v["published_at"]
        .as_str()
        .filter(|p| p.len() <= 64 && p.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_string);
    Ok(Release {
        latest,
        url,
        published,
    })
}

/// The stored result, if there is one that reads; an address that is not one of the project's
/// pages (a hand-edited file) is dropped.
pub fn load(home: &Path) -> Option<Stored> {
    let text = std::fs::read_to_string(file(home)).ok()?;
    let mut s: Stored = serde_json::from_str(&text).ok()?;
    s.url = s.url.filter(|u| is_project_page(u));
    Some(s)
}

/// The current time in unix seconds.
pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The answer of `url` through `curl`: no configuration file of the user's read (`--disable`),
/// HTTPS or a file only, no redirect followed, the timeouts above, and only the `Accept` header
/// and the user agent `beacon/<version>` added.
fn fetch(url: &str) -> Result<String> {
    let out = crate::run::windowless("curl")
        .args([
            "--disable",
            "--silent",
            "--show-error",
            "--proto",
            "=https,file",
            "--connect-timeout",
            CONNECT_TIME,
            "--max-time",
            MAX_TIME,
            "--max-filesize",
            "1000000",
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            &format!("beacon/{}", env!("CARGO_PKG_VERSION")),
            "--write-out",
            "\\n%{response_code}",
            "--url",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow!("curl was not found"),
            _ => anyhow!("cannot start curl: {e}"),
        })?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        bail!(
            "{}",
            printable(said.lines().next().unwrap_or("curl failed"))
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    match code.trim() {
        "200" => Ok(body.to_string()),
        // A file answers no status.
        _ if url.starts_with("file:") => Ok(body.to_string()),
        "404" => bail!("no release found (HTTP 404)"),
        c @ ("403" | "429") => bail!("refused or rate-limited (HTTP {c})"),
        c => bail!("HTTP {}", printable(c)),
    }
}

/// `text` without control characters, at most 200 characters.
fn printable(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect()
}

/// Checks `url` once and stores the result over the previous one: a failure keeps the release
/// known before and records why. The file is written atomically; a failure to write it is
/// returned beside the result.
pub fn check(home: &Path, url: &str) -> (Stored, Result<()>) {
    let mut s = load(home).unwrap_or_default();
    s.checked = now();
    match fetch(url).and_then(|body| parse(&body)) {
        Ok(r) => {
            s.latest = Some(r.latest);
            s.url = r.url;
            s.published = r.published;
            s.error = None;
        }
        Err(e) => s.error = Some(format!("{e:#}")),
    }
    let written = serde_json::to_string_pretty(&s)
        .map_err(anyhow::Error::from)
        .and_then(|text| crate::registry::write_atomic(&file(home), &text));
    (s, written)
}

/// The daemon's thread: nothing when checking is off (`url`); else the first check `FIRST`
/// after the start, then one each `DAY` after the last one stored, so restarts do not check
/// more often; its own last check counts too, so a file it cannot write does not make it check
/// again at once. It sleeps at most an hour at a time and reads the wall clock again, since a
/// sleep does not count the time the machine is suspended. Runs until the process ends; it
/// holds no lock and answers no request.
pub fn watch(home: PathBuf) {
    let Some(url) = url() else { return };
    std::thread::sleep(FIRST);
    let mut own = 0;
    loop {
        let now = now();
        let stored = load(&home).map_or(0, |s| s.checked);
        // A time ahead of the clock (it was set back) counts as no check.
        let last = [stored, own]
            .into_iter()
            .filter(|&t| t <= now)
            .max()
            .unwrap_or(0);
        if now - last < DAY {
            std::thread::sleep(Duration::from_secs((last + DAY - now).min(3600) as u64));
            continue;
        }
        own = now;
        if let (_, Err(e)) = check(&home, &url) {
            crate::daemon::write_log(
                &home.join("daemon.log"),
                &format!("error: cannot store the update check: {e:#}"),
            );
        }
    }
}

/// The newer release the stored result names, for the page's top bar: `{version, url,
/// published}` when its version is strictly newer than `running` (`url` only when it is one of
/// the project's pages), else null.
pub fn notice(stored: Option<&Stored>, running: &str) -> Value {
    let Some(s) = stored else { return Value::Null };
    let newer = s.latest.as_deref().filter(|tag| is_newer(tag, running));
    match newer.and_then(version) {
        Some(v) => json!({
            "version": format!("{}.{}.{}", v[0], v[1], v[2]),
            "url": s.url,
            "published": s.published,
        }),
        None => Value::Null,
    }
}

/// `beacon doctor`'s line on a newer release: whether it is an `ok` line (else a note), and its
/// text. `checking` is whether checks are on (`url`).
pub fn doctor_line(stored: Option<&Stored>, running: &str, checking: bool) -> (bool, String) {
    let newer = notice(stored, running);
    if let Some(v) = newer["version"].as_str() {
        let at = newer["url"]
            .as_str()
            .map_or(";".to_string(), |u| format!(": {u},"));
        return (
            false,
            format!("Beacon {v} is available (running {running}){at} see docs/upgrading.md"),
        );
    }
    match stored {
        Some(Stored { error: Some(e), .. }) => {
            let e = printable(e);
            (false, format!("could not check for a new version ({e})"))
        }
        Some(s) => (
            true,
            format!(
                "Beacon {running} is up to date (checked {} UTC)",
                crate::report::unix_ymd_hms(s.checked, ' ')
            ),
        ),
        None if checking => (false, "not checked for a new version yet".to_string()),
        None => (
            false,
            format!("not checked for a new version yet ({})", why_off()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_with_or_without_a_v() {
        assert!(is_newer("v0.2.10", "0.2.9"));
        assert!(is_newer("0.3.0", "0.2.99"));
        assert!(is_newer("V1.0.0", "0.9.9"));
        assert!(!is_newer("v0.2.9", "0.2.9"));
        assert!(!is_newer("0.2.8", "0.2.9"));
        assert!(!is_newer("v0.1.12", "0.2.0"));
    }

    #[test]
    fn a_pre_release_or_unreadable_version_is_never_newer() {
        assert!(!is_newer("v0.3.0-rc.1", "0.2.9"));
        assert!(!is_newer("0.3.0+build", "0.2.9"));
        assert!(!is_newer("0.3", "0.2.9"));
        assert!(!is_newer("0.3.0.1", "0.2.9"));
        assert!(!is_newer("", "0.2.9"));
        assert!(!is_newer("vv0.3.0", "0.2.9"));
        assert!(!is_newer("0.3.0", "0.2.9-dev"));
        assert_eq!(version("v0.2.10"), Some([0, 2, 10]));
    }

    #[test]
    fn only_the_projects_own_pages_are_kept() {
        assert!(is_project_page(
            "https://github.com/thxraph/beacon/releases/tag/v0.2.7"
        ));
        for bad in [
            "http://github.com/thxraph/beacon/releases/tag/v0.2.7",
            "https://github.com/thxraph/beacon2/releases",
            "https://github.com/other/beacon/releases/tag/v0.2.7",
            "https://github.com.evil.test/thxraph/beacon/x",
            "https://github.com/thxraph/beacon/../../evil",
            "https://github.com/thxraph/beacon/x?y=1",
            "https://github.com/thxraph/beacon/x\" onclick=\"y",
            "javascript:alert(1)",
        ] {
            assert!(!is_project_page(bad), "{bad}");
        }
    }

    #[test]
    fn parses_a_release_answer() {
        let body = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/update/release.json"
        ))
        .unwrap();
        assert_eq!(
            parse(&body).unwrap(),
            Release {
                latest: "99.0.0".into(),
                url: Some("https://github.com/thxraph/beacon/releases/tag/v99.0.0".into()),
                published: Some("2026-11-30T09:00:00Z".into()),
            }
        );
        let foreign = r#"{"tag_name": "v1.2.3", "html_url": "https://example.com/x"}"#;
        assert_eq!(parse(foreign).unwrap().url, None);
        assert!(parse(r#"{"message": "Not Found"}"#).is_err());
        assert!(parse("<html>").is_err());
        assert!(parse(r#"{"tag_name": "v1\u001b[2J"}"#).is_err());
    }

    #[test]
    fn the_notice_and_doctors_line_follow_the_stored_result() {
        let found = Stored {
            latest: Some("0.3.0".into()),
            url: Some("https://github.com/thxraph/beacon/releases/tag/v0.3.0".into()),
            published: None,
            checked: 1_764_489_600,
            error: None,
        };
        assert_eq!(notice(Some(&found), "0.2.9")["version"], json!("0.3.0"));
        assert_eq!(notice(Some(&found), "0.3.0"), Value::Null);
        assert_eq!(notice(None, "0.3.0"), Value::Null);
        assert_eq!(
            doctor_line(Some(&found), "0.2.9", true),
            (
                false,
                "Beacon 0.3.0 is available (running 0.2.9): \
                 https://github.com/thxraph/beacon/releases/tag/v0.3.0, see docs/upgrading.md"
                    .into()
            )
        );
        assert_eq!(
            doctor_line(Some(&found), "0.3.0", true),
            (
                true,
                "Beacon 0.3.0 is up to date (checked 2025-11-30 08:00:00 UTC)".into()
            )
        );
        let failed = Stored {
            error: Some("no release found (HTTP 404)".into()),
            ..found.clone()
        };
        // A failure keeps the release found before: still newer than 0.2.9.
        assert!(
            doctor_line(Some(&failed), "0.2.9", true)
                .1
                .starts_with("Beacon 0.3.0 is")
        );
        assert_eq!(
            doctor_line(Some(&failed), "0.3.0", true),
            (
                false,
                "could not check for a new version (no release found (HTTP 404))".into()
            )
        );
        assert_eq!(
            doctor_line(None, "0.3.0", true),
            (false, "not checked for a new version yet".into())
        );
    }

    #[test]
    fn the_stored_file_round_trips_and_drops_a_foreign_address() {
        let dir = std::env::temp_dir().join(format!("beacon-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), None);
        let s = Stored {
            latest: Some("1.0.0".into()),
            url: Some("https://example.com/x".into()),
            ..Stored::default()
        };
        std::fs::write(file(&dir), serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(
            load(&dir),
            Some(Stored {
                url: None,
                ..s.clone()
            })
        );
        std::fs::write(file(&dir), "not json").unwrap();
        assert_eq!(load(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
