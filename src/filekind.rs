#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    Code,
    Test,
    Docs,
    Config,
    Migration,
    Generated,
    Other,
}

const LOCKFILES: &[&str] = &["package-lock.json", "pnpm-lock.yaml"];
const GENERATED_DIRS: &[&str] = &["dist", "build", "node_modules", "target"];
const TEST_DIRS: &[&str] = &["tests", "test", "__tests__"];
const CODE_EXTS: &[&str] = &[
    "ts", "mts", "cts", "tsx", "js", "jsx", "mjs", "cjs", "sql", "rs", "py", "pyi", "go", "java",
    "cs", "rb", "php", "c", "h", "cpp", "css", "scss", "html", "sh", "bash",
];

pub fn classify(path: &str) -> FileKind {
    // PHPUnit's `FooTest.php`, told by its case from `latest.php`.
    let phpunit = path.ends_with("Test.php");
    let path = path.to_lowercase().replace('\\', "/");
    let segments: Vec<&str> = path.split('/').collect();
    let (dirs, name) = segments.split_at(segments.len() - 1);
    let name = name[0];
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    let in_dir = |list: &[&str]| dirs.iter().any(|d| list.contains(d));

    if segments.iter().any(|s| s.starts_with("migration")) {
        FileKind::Migration
    } else if name.contains(".min.")
        || ext == "lock"
        || LOCKFILES.contains(&name)
        || in_dir(GENERATED_DIRS)
    {
        FileKind::Generated
    } else if name.contains(".test.") || name.contains(".spec.") || phpunit || in_dir(TEST_DIRS) {
        FileKind::Test
    } else if ext == "md" || ext == "mdx" || ext == "markdown" {
        FileKind::Docs
    } else if ["json", "yaml", "yml", "toml"].contains(&ext) {
        FileKind::Config
    } else if CODE_EXTS.contains(&ext) {
        FileKind::Code
    } else {
        FileKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_one_case_per_kind() {
        assert_eq!(classify("D:\\Repo\\Src\\App.TS"), FileKind::Code);
        assert_eq!(classify("src/app.test.ts"), FileKind::Test);
        assert_eq!(classify("tests/cli.rs"), FileKind::Test);
        assert_eq!(classify("docs/README.md"), FileKind::Docs);
        assert_eq!(classify("Cargo.toml"), FileKind::Config);
        assert_eq!(classify("db/migrations/001_init.sql"), FileKind::Migration);
        assert_eq!(classify("web/node_modules/x/index.js"), FileKind::Generated);
        assert_eq!(classify("Cargo.lock"), FileKind::Generated);
        assert_eq!(classify("assets/logo.png"), FileKind::Other);
    }

    #[test]
    fn classify_php() {
        assert_eq!(classify("src/Billing/Invoice.php"), FileKind::Code);
        assert_eq!(classify("src/Billing/InvoiceTest.php"), FileKind::Test);
        assert_eq!(classify("tests/Feature/CheckoutCase.php"), FileKind::Test);
        assert_eq!(classify("src/latest.php"), FileKind::Code);
    }
}
