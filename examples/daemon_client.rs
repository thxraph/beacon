//! A short-lived client for tests/it/daemon.rs: `daemon_client <beacon exe>` connects to the
//! daemon of `BEACON_HOME` (starting it from that executable), prints its pid and exits.
//! `daemon_client <beacon exe> --wait` first reads one line from stdin, and after printing the
//! pid stays until stdin closes, so a test can place it in a job before it starts the daemon.

use std::io::BufRead;

fn main() -> anyhow::Result<()> {
    let exe = std::env::args().nth(1).expect("<beacon exe>");
    let wait = std::env::args().nth(2).as_deref() == Some("--wait");
    let mut stdin = std::io::stdin().lock();
    if wait {
        stdin.read_line(&mut String::new())?;
    }
    let home = beacon::home::dir()?;
    let mut client = beacon::client::Client::connect_exe(&home, exe.as_ref())?;
    println!("{}", client.call("ping", serde_json::Value::Null)?["pid"]);
    if wait {
        std::io::copy(&mut stdin, &mut std::io::sink())?;
    }
    Ok(())
}
