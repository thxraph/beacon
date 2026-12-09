//! A stand-in for an installed Beacon of an older version, for `tests/it/upgrade.rs`: prints
//! `beacon 0.3.2 (test)` for `--version`, as that build does, and does nothing else.
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("beacon 0.3.2 (test)");
    }
}
