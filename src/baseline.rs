use crate::filekind::FileKind;
use crate::report::{n, pct, percentile, table};
use crate::transcript::{Filter, RunStats, Tokens, summarize};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub struct Options {
    pub logs: Vec<PathBuf>,
    pub repos: Vec<String>,
    /// ISO-8601 UTC cutoff; records before it are ignored.
    pub since: String,
    /// Shown as the end of the window.
    pub now: String,
    pub out: PathBuf,
}

struct Run {
    file: String,
    subagent: bool,
    agent_type: String,
    stats: RunStats,
}

/// Writes the report, and the same figures as JSON beside it (`<out>` with the extension
/// `json`), and returns the report's path and a one-line summary.
pub fn run(opts: &Options) -> anyhow::Result<(PathBuf, String)> {
    let mut files = Vec::new();
    for dir in &opts.logs {
        find_transcripts(dir, &mut files)?;
    }
    let filter = Filter {
        since: Some(opts.since.clone()),
        cwd_prefixes: opts.repos.clone(),
    };
    let parsed: Vec<Run> = files
        .par_iter()
        .map(|(path, subagent)| {
            let stats =
                summarize(path, &filter).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            Ok(Run {
                file: path.file_name().unwrap().to_string_lossy().into_owned(),
                subagent: *subagent,
                agent_type: if *subagent {
                    agent_type(path)
                } else {
                    String::new()
                },
                stats,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    let skipped: u64 = parsed.iter().map(|r| r.stats.skipped).sum();
    let runs: Vec<Run> = parsed.into_iter().filter(|r| r.stats.turns > 0).collect();

    let report = render(opts, files.len(), skipped, &runs);
    if let Some(dir) = opts.out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&opts.out, report)?;
    let figures = data(opts, files.len(), skipped, &runs);
    std::fs::write(
        opts.out.with_extension("json"),
        serde_json::to_string_pretty(&figures)?,
    )?;
    let total = merge(&runs);
    let summary = format!(
        "{} runs, {} turns, {} input tokens, {} tool output bytes",
        n(runs.len() as u64),
        n(total.turns),
        n(total.tokens.total_input()),
        n(tool_bytes(&total))
    );
    Ok((opts.out.clone(), summary))
}

/// Top-level `*.jsonl` are main runs; `*/subagents/*.jsonl` are subagent runs.
fn find_transcripts(dir: &Path, out: &mut Vec<(PathBuf, bool)>) -> anyhow::Result<()> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| anyhow::anyhow!("cannot read logs folder {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            let Ok(subs) = std::fs::read_dir(path.join("subagents")) else {
                continue;
            };
            for sub in subs {
                let sub = sub?.path();
                if is_jsonl(&sub) {
                    out.push((sub, true));
                }
            }
        } else if is_jsonl(&path) {
            out.push((path, false));
        }
    }
    Ok(())
}

fn is_jsonl(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| e == "jsonl")
}

fn agent_type(transcript: &Path) -> String {
    let meta = transcript.with_extension("meta.json");
    std::fs::read(meta)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["agentType"].as_str().map(str::to_string))
        .unwrap_or_else(|| "(none)".into())
}

fn merge(runs: &[Run]) -> RunStats {
    let mut t = RunStats::default();
    for r in runs {
        let s = &r.stats;
        t.turns += s.turns;
        t.tokens.add(&s.tokens);
        t.prompts += s.prompts;
        t.compactions += s.compactions;
        t.images += s.images;
        for (k, v) in &s.commands {
            let e = t.commands.entry(k.clone()).or_default();
            e.calls += v.calls;
            e.bytes += v.bytes;
        }
        for (k, v) in &s.tools {
            let e = t.tools.entry(k.clone()).or_default();
            e.calls += v.calls;
            e.bytes += v.bytes;
        }
        for (k, v) in &s.categories {
            let e = t.categories.entry(*k).or_default();
            e.calls += v.calls;
            e.bytes += v.bytes;
            e.persisted += v.persisted;
        }
        for (k, v) in &s.days {
            let e = t.days.entry(k.clone()).or_default();
            e.turns += v.turns;
            e.tokens.add(&v.tokens);
            e.tool_bytes += v.tool_bytes;
        }
        for (k, v) in &s.reads.bytes_by_kind {
            *t.reads.bytes_by_kind.entry(*k).or_default() += v;
        }
        for (k, v) in &s.reads.files {
            let e = t.reads.files.entry(k.clone()).or_default();
            e.calls += v.calls;
            e.bytes += v.bytes;
        }
        t.reads.same_file.calls += s.reads.same_file.calls;
        t.reads.same_file.bytes += s.reads.same_file.bytes;
        t.reads.same_range.calls += s.reads.same_range.calls;
        t.reads.same_range.bytes += s.reads.same_range.bytes;
        for (k, v) in &s.search_files {
            *t.search_files.entry(*k).or_default() += v;
        }
    }
    t
}

fn tool_bytes(s: &RunStats) -> u64 {
    s.categories.values().map(|c| c.bytes).sum()
}

fn render(opts: &Options, files: usize, skipped: u64, runs: &[Run]) -> String {
    let t = merge(runs);
    let tok: &Tokens = &t.tokens;
    let all_bytes = tool_bytes(&t);
    let subs = runs.iter().filter(|r| r.subagent).count() as u64;
    let list = |v: &[String]| {
        if v.is_empty() {
            "(all)".to_string()
        } else {
            v.iter()
                .map(|s| format!("`{s}`"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let logs: Vec<String> = opts.logs.iter().map(|p| p.display().to_string()).collect();
    let mut o = String::new();

    let _ = writeln!(o, "# Beacon baseline\n");
    let _ = writeln!(o, "- Window: {} → {}", opts.since, opts.now);
    let _ = writeln!(o, "- Logs folders: {}", list(&logs));
    let _ = writeln!(o, "- Repo filters: {}", list(&opts.repos));
    let _ = writeln!(o, "- Files parsed: {}", n(files as u64));
    let _ = writeln!(
        o,
        "- Runs counted: {} (main {}, subagent {})",
        n(runs.len() as u64),
        n(runs.len() as u64 - subs),
        n(subs)
    );
    let _ = writeln!(o, "- Lines skipped: {}\n", n(skipped));

    let new_context = tok.input + tok.cache_write;
    let _ = writeln!(o, "## Totals\n");
    table(
        &mut o,
        &["Figure", "Value"],
        vec![
            vec!["Turns".into(), n(t.turns)],
            vec!["Input tokens, uncached".into(), n(tok.input)],
            vec!["Input tokens, cache write".into(), n(tok.cache_write)],
            vec!["Input tokens, cache read".into(), n(tok.cache_read)],
            vec!["Input tokens, total".into(), n(tok.total_input())],
            vec!["Output tokens".into(), n(tok.output)],
            vec!["Typed prompts".into(), n(t.prompts)],
            vec!["Compactions".into(), n(t.compactions)],
            vec!["Image results (not in byte counts)".into(), n(t.images)],
        ],
    );
    let _ = writeln!(
        o,
        "new context = uncached + cache write = {} tokens; tool output ≈ {} est. tokens ({} of new context)\n",
        n(new_context),
        n(all_bytes / 4),
        pct(all_bytes / 4, new_context)
    );

    let _ = writeln!(o, "## Tool output by category\n");
    table(
        &mut o,
        &[
            "Category",
            "Calls",
            "Output bytes",
            "Est. tokens",
            "Share",
            "Persisted bytes",
        ],
        t.categories
            .iter()
            .map(|(k, c)| {
                vec![
                    format!("{k:?}"),
                    n(c.calls),
                    n(c.bytes),
                    n(c.bytes / 4),
                    pct(c.bytes, all_bytes),
                    n(c.persisted),
                ]
            })
            .collect(),
    );

    let _ = writeln!(o, "## By tool name (top 20 by bytes)\n");
    let mut tools: Vec<_> = t.tools.iter().collect();
    tools.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    table(
        &mut o,
        &["Tool", "Calls", "Bytes"],
        tools
            .iter()
            .take(20)
            .map(|(k, c)| vec![k.to_string(), n(c.calls), n(c.bytes)])
            .collect(),
    );

    let _ = writeln!(o, "## Bash by leading command (top 25 by bytes)\n");
    let mut commands: Vec<_> = t.commands.iter().collect();
    commands.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    table(
        &mut o,
        &["Command", "Calls", "Bytes"],
        commands
            .iter()
            .take(25)
            .map(|(k, c)| vec![format!("`{k}`"), n(c.calls), n(c.bytes)])
            .collect(),
    );

    let read_bytes: u64 = t.reads.bytes_by_kind.values().sum();
    let _ = writeln!(o, "## Reads\n");
    kind_table(&mut o, "Bytes", &t.reads.bytes_by_kind);
    table(
        &mut o,
        &["Repeat", "Count", "Bytes", "Share of Read bytes"],
        [
            ("Same file", t.reads.same_file),
            ("Same range", t.reads.same_range),
        ]
        .iter()
        .map(|(k, c)| {
            vec![
                k.to_string(),
                n(c.calls),
                n(c.bytes),
                pct(c.bytes, read_bytes),
            ]
        })
        .collect(),
    );
    let mut files_by_bytes: Vec<_> = t.reads.files.iter().collect();
    files_by_bytes.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    table(
        &mut o,
        &["File", "Reads", "Bytes"],
        files_by_bytes
            .iter()
            .take(20)
            .map(|(k, c)| vec![format!("`{k}`"), n(c.calls), n(c.bytes)])
            .collect(),
    );

    let _ = writeln!(o, "## Search results\n");
    kind_table(&mut o, "File names", &t.search_files);

    let _ = writeln!(o, "## Per day\n");
    table(
        &mut o,
        &[
            "Date",
            "Runs active",
            "Turns",
            "Input tokens",
            "Tool output bytes",
        ],
        t.days
            .iter()
            .map(|(day, d)| {
                let active = runs.iter().filter(|r| r.stats.days.contains_key(day));
                vec![
                    day.clone(),
                    n(active.count() as u64),
                    n(d.turns),
                    n(d.tokens.total_input()),
                    n(d.tool_bytes),
                ]
            })
            .collect(),
    );

    let _ = writeln!(o, "## Per run\n");
    let group = |sub: bool| runs.iter().filter(move |r| r.subagent == sub);
    table(
        &mut o,
        &[
            "Runs",
            "Count",
            "Median turns",
            "p90 turns",
            "Input tokens",
            "Tool output bytes",
        ],
        [("Main", false), ("Subagent", true)]
            .iter()
            .map(|(label, sub)| {
                let turns: Vec<u64> = group(*sub).map(|r| r.stats.turns).collect();
                vec![
                    label.to_string(),
                    n(turns.len() as u64),
                    n(percentile(turns.clone(), 50)),
                    n(percentile(turns, 90)),
                    n(group(*sub).map(|r| r.stats.tokens.total_input()).sum()),
                    n(group(*sub).map(|r| tool_bytes(&r.stats)).sum()),
                ]
            })
            .collect(),
    );
    let mut by_type: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in group(true) {
        by_type.entry(&r.agent_type).or_default().push(r);
    }
    table(
        &mut o,
        &["agentType", "Runs", "Median turns", "Median input tokens"],
        by_type
            .iter()
            .map(|(k, rs)| {
                vec![
                    k.to_string(),
                    n(rs.len() as u64),
                    n(percentile(rs.iter().map(|r| r.stats.turns).collect(), 50)),
                    n(percentile(
                        rs.iter().map(|r| r.stats.tokens.total_input()).collect(),
                        50,
                    )),
                ]
            })
            .collect(),
    );

    let _ = writeln!(o, "## Top 10 runs by input tokens\n");
    let mut top: Vec<&Run> = runs.iter().collect();
    top.sort_by_key(|r| std::cmp::Reverse(r.stats.tokens.total_input()));
    table(
        &mut o,
        &["File", "Kind", "agentType", "Turns", "Input tokens"],
        top.iter()
            .take(10)
            .map(|r| {
                vec![
                    format!("`{}`", r.file),
                    if r.subagent { "subagent" } else { "main" }.into(),
                    r.agent_type.clone(),
                    n(r.stats.turns),
                    n(r.stats.tokens.total_input()),
                ]
            })
            .collect(),
    );
    o
}

const RUN_GROUPS: [(&str, bool); 2] = [("main", false), ("subagent", true)];

/// The report's figures as JSON, for `stats.baseline` and the page. Byte counts are bytes;
/// `tokens` beside them is bytes / 4, as in the report.
fn data(opts: &Options, files: usize, skipped: u64, runs: &[Run]) -> Value {
    let t = merge(runs);
    let tok = &t.tokens;
    let subs = runs.iter().filter(|r| r.subagent).count() as u64;
    let calls = |rows: Vec<(String, u64, u64)>| -> Vec<Value> {
        rows.into_iter()
            .map(|(name, calls, bytes)| json!({"name": name, "calls": calls, "bytes": bytes}))
            .collect()
    };
    let mut tools: Vec<_> = t.tools.iter().collect();
    tools.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    let mut commands: Vec<_> = t.commands.iter().collect();
    commands.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    let mut files_by_bytes: Vec<_> = t.reads.files.iter().collect();
    files_by_bytes.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes).then(a.0.cmp(b.0)));
    let kinds = |by_kind: &BTreeMap<FileKind, u64>| -> Vec<Value> {
        by_kind
            .iter()
            .map(|(k, v)| json!({"kind": format!("{k:?}"), "value": v}))
            .collect()
    };
    let group = |sub: bool| runs.iter().filter(move |r| r.subagent == sub);
    let mut by_type: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for r in group(true) {
        by_type.entry(&r.agent_type).or_default().push(r);
    }
    let mut top: Vec<&Run> = runs.iter().collect();
    top.sort_by_key(|r| std::cmp::Reverse(r.stats.tokens.total_input()));
    json!({
        "since": opts.since,
        "now": opts.now,
        "logs": opts.logs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "repos": opts.repos,
        "files_parsed": files,
        "runs": {"main": runs.len() as u64 - subs, "subagent": subs},
        "lines_skipped": skipped,
        "totals": {
            "turns": t.turns,
            "input_uncached": tok.input,
            "input_cache_write": tok.cache_write,
            "input_cache_read": tok.cache_read,
            "input_total": tok.total_input(),
            "output": tok.output,
            "prompts": t.prompts,
            "compactions": t.compactions,
            "images": t.images,
            "tool_output_bytes": tool_bytes(&t),
        },
        "categories": t.categories.iter().map(|(k, c)| json!({
            "name": format!("{k:?}"),
            "calls": c.calls,
            "bytes": c.bytes,
            "tokens": c.bytes / 4,
            "persisted_bytes": c.persisted,
        })).collect::<Vec<_>>(),
        "tools": calls(tools.iter().take(20).map(|(k, c)| (k.to_string(), c.calls, c.bytes)).collect()),
        "commands": calls(commands.iter().take(25).map(|(k, c)| (k.to_string(), c.calls, c.bytes)).collect()),
        "reads": {
            "bytes_by_kind": kinds(&t.reads.bytes_by_kind),
            "same_file": {"calls": t.reads.same_file.calls, "bytes": t.reads.same_file.bytes},
            "same_range": {"calls": t.reads.same_range.calls, "bytes": t.reads.same_range.bytes},
            "files": calls(files_by_bytes.iter().take(20).map(|(k, c)| (k.to_string(), c.calls, c.bytes)).collect()),
        },
        "search_file_names_by_kind": kinds(&t.search_files),
        "days": t.days.iter().map(|(day, d)| json!({
            "date": day,
            "runs_active": runs.iter().filter(|r| r.stats.days.contains_key(day)).count(),
            "turns": d.turns,
            "input_total": d.tokens.total_input(),
            "tool_output_bytes": d.tool_bytes,
        })).collect::<Vec<_>>(),
        "per_run": RUN_GROUPS.iter().map(|(label, sub)| {
            let turns: Vec<u64> = group(*sub).map(|r| r.stats.turns).collect();
            json!({
                "runs": label,
                "count": turns.len(),
                "median_turns": percentile(turns.clone(), 50),
                "p90_turns": percentile(turns, 90),
                "input_total": group(*sub).map(|r| r.stats.tokens.total_input()).sum::<u64>(),
                "tool_output_bytes": group(*sub).map(|r| tool_bytes(&r.stats)).sum::<u64>(),
            })
        }).collect::<Vec<_>>(),
        "agent_types": by_type.iter().map(|(k, rs)| json!({
            "agent_type": k,
            "runs": rs.len(),
            "median_turns": percentile(rs.iter().map(|r| r.stats.turns).collect(), 50),
            "median_input_total": percentile(rs.iter().map(|r| r.stats.tokens.total_input()).collect(), 50),
        })).collect::<Vec<_>>(),
        "top_runs": top.iter().take(10).map(|r| json!({
            "file": r.file,
            "kind": if r.subagent { "subagent" } else { "main" },
            "agent_type": r.agent_type,
            "turns": r.stats.turns,
            "input_total": r.stats.tokens.total_input(),
        })).collect::<Vec<_>>(),
    })
}

fn kind_table(o: &mut String, label: &str, by_kind: &BTreeMap<FileKind, u64>) {
    let total: u64 = by_kind.values().sum();
    table(
        o,
        &["File kind", label, "Share"],
        by_kind
            .iter()
            .map(|(k, v)| vec![format!("{k:?}"), n(*v), pct(*v, total)])
            .collect(),
    );
}
