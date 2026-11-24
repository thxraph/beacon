//! `docs/layout.md` has a line for every `.rs` file under `src/`, `tests/` and `examples/`,
//! `build.rs`, and every folder under `tests/fixtures/`; a file under `assets/` or `tests/page/`
//! counts when a line starts with it or with a folder holding it. Every path a line starts with
//! exists.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The files under `dir` and its subfolders, repo-relative with `/`.
fn walk(dir: &str, out: &mut Vec<String>) {
    for entry in fs::read_dir(Path::new(ROOT).join(dir)).unwrap() {
        let entry = entry.unwrap();
        let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if entry.file_type().unwrap().is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn files(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    walk(dir, &mut out);
    out
}

#[test]
fn the_layout_names_every_file_and_every_path_it_names_exists() {
    let layout = fs::read_to_string(Path::new(ROOT).join("docs/layout.md")).unwrap();
    let heads: HashSet<&str> = layout
        .lines()
        .filter_map(|line| line.strip_prefix("- `")?.split('`').next())
        .collect();

    let mut wanted = vec!["build.rs".to_string()];
    for dir in ["src", "tests", "examples"] {
        wanted.extend(files(dir).into_iter().filter(|p| p.ends_with(".rs")));
    }
    for entry in fs::read_dir(Path::new(ROOT).join("tests/fixtures")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            let name = entry.file_name();
            wanted.push(format!("tests/fixtures/{}/", name.to_string_lossy()));
        }
    }
    // The `src/imports/mod.rs` line names the other files of its folder from `src/`.
    let imports_line = layout
        .lines()
        .find(|line| line.starts_with("- `src/imports/mod.rs`"))
        .unwrap();
    let mut missing: Vec<_> = wanted
        .iter()
        .filter(|path| !heads.contains(path.as_str()))
        .filter(|path| {
            !path
                .strip_prefix("src/imports/")
                .is_some_and(|name| imports_line.contains(&format!("`imports/{name}`")))
        })
        .collect();
    // A page or asset file counts under its own line or a line of a folder holding it.
    let grouped: Vec<_> = [files("assets"), files("tests/page")].concat();
    missing.extend(grouped.iter().filter(|path| {
        !heads.contains(path.as_str())
            && !heads
                .iter()
                .any(|head| head.ends_with('/') && path.starts_with(head))
    }));
    assert!(
        missing.is_empty(),
        "no line in docs/layout.md starts with: {missing:?}"
    );

    let gone: Vec<_> = heads
        .iter()
        .filter(|path| !Path::new(ROOT).join(path).exists())
        .collect();
    assert!(
        gone.is_empty(),
        "named in docs/layout.md but missing: {gone:?}"
    );
}
