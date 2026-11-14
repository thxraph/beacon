//! A command for tests/run.rs to run through `beacon run`. Arguments:
//! `--out N` stdout lines `out 00001`..., `--err N` stderr lines `err 00001`...,
//! `--fail-at L` (repeatable) makes stdout line L `out L FAILED: expected 1, got 2`,
//! `--color` wraps each stdout line in a red colour code, `--exit S` exits with S.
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
    out.flush().unwrap();
    let mut err = std::io::stderr().lock();
    for i in 1..=err_lines {
        writeln!(err, "err {i:05}").unwrap();
    }
    std::process::exit(value("--exit").first().copied().unwrap_or(0));
}
