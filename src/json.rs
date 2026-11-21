//! The JSON answers of `--json` (Dashboard's contract v1, decision 0050): the envelope with its
//! version, the error codes, and the time format.

use serde_json::{Map, Value, json};

/// The contract version every answer carries as `"v"`.
pub const VERSION: u64 = 1;

/// An error answer's `code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// The folder is in no repo Beacon serves, or the repo is paused or ignored.
    NotServed,
    /// `--base` does not resolve.
    BadBase,
    /// The daemon could not be reached or started.
    Daemon,
    /// Bad arguments.
    Invalid,
    /// Anything else.
    Failed,
}

impl Code {
    pub fn name(self) -> &'static str {
        match self {
            Code::NotServed => "not_served",
            Code::BadBase => "bad_base",
            Code::Daemon => "daemon",
            Code::Invalid => "invalid",
            Code::Failed => "failed",
        }
    }
}

/// The answer `fields` (an object) with `"v"` first.
pub fn answer(fields: Value) -> Value {
    let mut out = Map::new();
    out.insert("v".into(), json!(VERSION));
    if let Value::Object(m) = fields {
        out.extend(m);
    }
    Value::Object(out)
}

/// An error answer.
pub fn error(code: Code, message: impl std::fmt::Display) -> Value {
    json!({"v": VERSION, "error": {"code": code.name(), "message": message.to_string()}})
}

/// Whether `answer` is an error answer.
pub fn is_error(answer: &Value) -> bool {
    answer.get("error").is_some()
}

/// A method's result as the answer: its fields, or the error with the code its type gives
/// (`bad_base` for a revision that does not resolve, else `failed`).
pub fn wrap(result: anyhow::Result<Value>) -> Value {
    match result {
        Ok(v) if is_error(&v) => v,
        Ok(v) => answer(v),
        Err(e) if e.downcast_ref::<crate::git::BadRev>().is_some() => {
            error(Code::BadBase, format!("{e:#}"))
        }
        Err(e) => error(Code::Failed, format!("{e:#}")),
    }
}

/// Unix seconds as ISO 8601 in UTC: `2026-11-21T08:10:00Z`.
pub fn time(unix: i64) -> String {
    let t =
        time::OffsetDateTime::from_unix_timestamp(unix).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// Unix seconds of an RFC 3339 time (`2026-11-21T08:10:00Z`, any offset, fractions allowed).
pub fn parse_time(s: &str) -> anyhow::Result<i64> {
    let t = time::OffsetDateTime::parse(s.trim(), &time::format_description::well_known::Rfc3339)
        .map_err(|e| {
        anyhow::anyhow!("{s:?} is not an ISO 8601 time such as 2026-11-21T08:10:00Z ({e})")
    })?;
    Ok(t.unix_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_round_trip_and_bad_ones_are_refused() {
        assert_eq!(time(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(parse_time("2023-11-14T22:13:20Z").unwrap(), 1_700_000_000);
        assert_eq!(
            parse_time("2023-11-14T23:13:20.5+01:00").unwrap(),
            1_700_000_000
        );
        assert!(parse_time("yesterday").is_err());
    }

    #[test]
    fn the_envelope_puts_the_version_first_and_codes_errors() {
        let a = answer(json!({"x": 1}));
        assert_eq!(a.to_string(), r#"{"v":1,"x":1}"#);
        assert!(!is_error(&a));
        let e = wrap(Err(anyhow::anyhow!("boom")));
        assert_eq!(
            e,
            json!({"v": 1, "error": {"code": "failed", "message": "boom"}})
        );
        let bad = wrap(Err(crate::git::BadRev("nope".into()).into()));
        assert_eq!(bad["error"]["code"], "bad_base");
        assert_eq!(wrap(Ok(e.clone())), e);
    }
}
