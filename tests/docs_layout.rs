//! `docs/layout.md` names every source, test and example file and every folder under
//! `tests/fixtures/`, and every path a line there starts with exists.

use std::fs;
use std::path::Path;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The `.rs` files in `dir` (repo-relative, with `/`), in its subfolders too when `deep`.
fn rust_files(dir: &str, deep: bool, out: &mut Vec<String>) {
    for entry in fs::read_dir(Path::new(ROOT).join(dir)).unwrap() {
        let entry = entry.unwrap();
        let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if entry.file_type().unwrap().is_dir() {
            if deep {
                rust_files(&path, true, out);
            }
        } else if path.ends_with(".rs") {
            out.push(path);
        }
    }
}

#[test]
fn the_layout_names_every_file_and_every_path_it_names_exists() {
    let layout = fs::read_to_string(Path::new(ROOT).join("docs/layout.md")).unwrap();

    let mut wanted = vec!["build.rs".to_string()];
    rust_files("src", true, &mut wanted);
    rust_files("tests", false, &mut wanted);
    rust_files("examples", false, &mut wanted);
    for entry in fs::read_dir(Path::new(ROOT).join("tests/fixtures")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            wanted.push(format!(
                "tests/fixtures/{}/",
                entry.file_name().to_string_lossy()
            ));
        }
    }
    // A file in a folder under `src/` may be named from `src/`, as `src/imports/mod.rs`'s line
    // names `imports/ts.rs`.
    let missing: Vec<_> = wanted
        .iter()
        .filter(|path| {
            let short = path
                .strip_prefix("src/")
                .filter(|short| short.contains('/'));
            !layout.contains(&format!("`{path}`"))
                && !short.is_some_and(|short| layout.contains(&format!("`{short}`")))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "not named in docs/layout.md: {missing:?}"
    );

    let gone: Vec<_> = layout
        .lines()
        .filter_map(|line| line.strip_prefix("- `")?.split('`').next())
        .filter(|path| !Path::new(ROOT).join(path).exists())
        .collect();
    assert!(
        gone.is_empty(),
        "named in docs/layout.md but missing: {gone:?}"
    );
}
