//! Stands in for `claude -p --output-format json` in tests/it/bench.rs.
//! Reads the request from stdin, writes `value.txt` (fixed only when the
//! request says "make the fix"), writes a transcript under `--projects <dir>`
//! and prints a result object. With `--linger` it first starts a copy of itself
//! that holds stdout and stderr for 8 seconds (`--sleep-ms 8000`) and does not
//! wait for it.
use std::io::Read;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(w) = args.windows(2).find(|w| w[0] == "--sleep-ms") {
        std::thread::sleep(std::time::Duration::from_millis(w[1].parse().unwrap()));
        return;
    }
    if args.iter().any(|a| a == "--linger") {
        // Left running on purpose: it stands for a forgotten background process.
        #[allow(clippy::zombie_processes)]
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--sleep-ms", "8000"])
            .current_dir(std::env::temp_dir())
            .spawn()
            .unwrap();
    }
    let projects = args
        .windows(2)
        .find(|w| w[0] == "--projects")
        .map(|w| std::path::PathBuf::from(&w[1]))
        .expect("--projects <dir>");
    let mut request = String::new();
    std::io::stdin().read_to_string(&mut request).unwrap();

    let value = if request.contains("make the fix") {
        "fixed\n"
    } else {
        "still broken\n"
    };
    std::fs::write("value.txt", value).unwrap();

    let cwd = std::env::current_dir().unwrap();
    let session = format!("sess-{}", cwd.file_name().unwrap().to_string_lossy());
    let dir = projects.join("fake-project");
    std::fs::create_dir_all(dir.join(&session).join("subagents")).unwrap();
    let assistant = |id: &str, input: u64, tool: &str| {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-01-01T00:00:01.000Z","message":{{"id":"{id}","usage":{{"input_tokens":{input},"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":7}},"content":[{{"type":"tool_use","id":"t-{id}","name":"{tool}","input":{{"file_path":"value.txt","pattern":"x"}}}}]}}}}"#
        )
    };
    let result = |id: &str| {
        format!(
            r#"{{"type":"user","timestamp":"2026-01-01T00:00:02.000Z","message":{{"content":[{{"type":"tool_result","tool_use_id":"t-{id}","content":"0123456789"}}]}}}}"#
        )
    };
    let main = [
        assistant("m1", 10, "Read"),
        result("m1"),
        assistant("m2", 20, "Edit"),
    ];
    std::fs::write(dir.join(format!("{session}.jsonl")), main.join("\n") + "\n").unwrap();
    let sub = [assistant("s1", 30, "Grep"), result("s1")];
    std::fs::write(
        dir.join(&session).join("subagents").join("agent-1.jsonl"),
        sub.join("\n") + "\n",
    )
    .unwrap();

    let out = serde_json::json!({
        "type": "result",
        "session_id": session,
        "is_error": false,
        "num_turns": 3,
        "total_cost_usd": 0.25,
        "duration_ms": 1200,
        "request": request,
        "args": args,
    });
    println!("{out}");
}
