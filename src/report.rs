use serde_json::Value;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub fn table(o: &mut String, head: &[&str], rows: Vec<Vec<String>>) {
    let _ = writeln!(o, "| {} |", head.join(" | "));
    let _ = writeln!(o, "|{}", "---|".repeat(head.len()));
    for r in rows {
        let _ = writeln!(o, "| {} |", r.join(" | "));
    }
    o.push('\n');
}

/// Nearest-rank percentile; 0 for an empty list.
pub fn percentile(mut v: Vec<u64>, p: usize) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[(v.len() * p).div_ceil(100).max(1) - 1]
}

pub fn pct(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "-".into();
    }
    format!("{:.1}%", part as f64 * 100.0 / whole as f64)
}

/// `t` as `YYYY-MM-DD<sep>HH:MM:SS`: the one date and time format the others here,
/// `state::utc` and `json::time` are built on.
pub fn ymd_hms(t: time::OffsetDateTime, sep: char) -> String {
    format!(
        "{:04}-{:02}-{:02}{sep}{:02}:{:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// Unix seconds as `ymd_hms` in UTC; the epoch for a time out of range.
pub fn unix_ymd_hms(unix: i64, sep: char) -> String {
    let t =
        time::OffsetDateTime::from_unix_timestamp(unix).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    ymd_hms(t, sep)
}

/// The current UTC time as `yyyymmddThhmmssZ`, for file and folder names.
pub fn stamp() -> String {
    let t = ymd_hms(time::OffsetDateTime::now_utc(), 'T');
    format!("{}Z", t.replace(['-', ':'], ""))
}

/// ISO-8601 UTC with milliseconds, so it compares as a string with log timestamps.
pub fn iso(t: time::OffsetDateTime) -> String {
    format!("{}.000Z", ymd_hms(t, 'T'))
}

/// `<home>/reports/<kind>-<UTC date>.md`, the report of a run at `now`.
pub fn report_file(home: &Path, kind: &str, now: time::OffsetDateTime) -> PathBuf {
    home.join("reports")
        .join(format!("{kind}-{}.md", &iso(now)[..10]))
}

/// Bytes in plain words: MB from a megabyte, KB from a kilobyte, else bytes.
pub fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1_048_576 => format!("{:.1} MB", b as f64 / 1_048_576.0),
        b if b >= 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{} bytes", n(b)),
    }
}

/// A JSON number as `u64`; 0 when it is not one.
pub fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// A JSON string; "" when it is not one.
pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// The elements of a JSON array; none when it is not one.
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// Thousands separators.
pub fn n(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_percentiles() {
        assert_eq!(n(0), "0");
        assert_eq!(n(1234567), "1,234,567");
        assert_eq!(percentile(vec![5, 1, 3, 2, 4], 50), 3);
        assert_eq!(percentile((1..=10).collect(), 90), 9);
        assert_eq!(size(1000), "1,000 bytes");
        assert_eq!(size(16 * 1024), "16.0 KB");
        assert_eq!(size(5 * 1_048_576 + 1), "5.0 MB");
    }

    /// The time formats built on `ymd_hms` (tenth audit J6).
    #[test]
    fn the_time_formats() {
        let t = time::OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        assert_eq!(iso(t), "2023-11-14T22:13:20.000Z");
        assert_eq!(crate::state::utc(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(crate::json::time(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(unix_ymd_hms(i64::MAX, ' '), "1970-01-01 00:00:00");
        let s = stamp();
        assert_eq!(s.len(), 16, "{s}");
        assert!(s.chars().enumerate().all(|(i, c)| match i {
            8 => c == 'T',
            15 => c == 'Z',
            _ => c.is_ascii_digit(),
        }));
    }
}
