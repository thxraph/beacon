//! A command for tests/it/run.rs to run through `beacon run`. Arguments:
//! `--out N` stdout lines `out 00001`..., `--err N` stderr lines `err 00001`...,
//! `--fail-at L` (repeatable) makes stdout line L `out L FAILED: expected 1, got 2`,
//! `--color` wraps each stdout line in a red colour code, `--exit S` exits with S,
//! `--sleep-ms M` waits M ms before exiting, `--spawn-sleeper` starts, after the lines, a
//! copy of itself that holds stdout and stderr for 20 s and does not wait for it,
//! `--pid-file P` writes that copy's pid to the file P (without `--spawn-sleeper`, its own pid,
//! before the lines), `--line T` (repeatable) prints T on stdout after the numbered lines.
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].parse::<i32>().unwrap())
            .collect::<Vec<_>>()
    };
    let out_lines = value("--out").first().copied().unwrap_or(0);
    let err_lines = value("--err").first().copied().unwrap_or(0);
    let fail_at = value("--fail-at");
    let color = args.iter().any(|a| a == "--color");
    let text = |flag: &str| {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].clone())
            .collect::<Vec<_>>()
    };
    let sleeper = args.iter().any(|a| a == "--spawn-sleeper");
    if let (false, Some(path)) = (sleeper, text("--pid-file").first()) {
        std::fs::write(path, std::process::id().to_string()).unwrap();
    }
    let mut out = std::io::stdout().lock();
    for i in 1..=out_lines {
        let mut line = format!("out {i:05}");
        if fail_at.contains(&i) {
            line.push_str(" FAILED: expected 1, got 2");
        }
        if color {
            line = format!("\x1b[31m{line}\x1b[0m");
        }
        writeln!(out, "{line}").unwrap();
    }
    for line in text("--line") {
        writeln!(out, "{line}").unwrap();
    }
    out.flush().unwrap();
    let mut err = std::io::stderr().lock();
    for i in 1..=err_lines {
        writeln!(err, "err {i:05}").unwrap();
    }
    err.flush().unwrap();
    if sleeper {
        // After the lines, so they are out however slow the start is under load. Left running
        // on purpose: it stands for a forgotten background process.
        #[allow(clippy::zombie_processes)]
        let sleeper = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--sleep-ms", "20000"])
            .current_dir(std::env::temp_dir())
            .spawn()
            .unwrap();
        if let Some(path) = text("--pid-file").first() {
            std::fs::write(path, sleeper.id().to_string()).unwrap();
        }
    }
    if let Some(ms) = value("--sleep-ms").first() {
        std::thread::sleep(std::time::Duration::from_millis(*ms as u64));
    }
    std::process::exit(value("--exit").first().copied().unwrap_or(0));
}
