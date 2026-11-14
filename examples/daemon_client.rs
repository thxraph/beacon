//! A short-lived client for tests/daemon.rs: `daemon_client <beacon exe>` connects to the
//! daemon of `BEACON_HOME` (starting it from that executable), prints its pid and exits.

fn main() -> anyhow::Result<()> {
    let exe = std::env::args().nth(1).expect("<beacon exe>");
    let home = beacon::home::dir()?;
    let mut client = beacon::client::Client::connect_exe(&home, exe.as_ref())?;
    println!("{}", client.call("ping", serde_json::Value::Null)?["pid"]);
    Ok(())
}
