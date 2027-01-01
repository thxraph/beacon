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
/// Folders whose files are generated or installed, not written in the repo.
pub const GENERATED_DIRS: &[&str] = &["dist", "build", "node_modules", "target"];
/// Folders whose files are migrations (Django, Laravel, Flyway, sea-orm, plain SQL); `schema`
/// reads the `.sql` files under them (decision 0045).
pub const MIGRATION_DIRS: &[&str] = &["migration", "migrations"];
/// Folders of tests.
pub const TEST_DIRS: &[&str] = &["tests", "test", "__tests__"];
/// Folders of test support: code a test runs on and no product runs (mocks, fixtures, page
/// objects). Its files stay `code`; `locate` ranks them aside (decision 0029, 2027-01-01).
const SUPPORT_DIRS: &[&str] = &[
    "mocks",
    "__mocks__",
    "fixtures",
    "__fixtures__",
    "test-utils",
    "test-support",
    "e2e",
    "cypress",
];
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

    // A `migration` or `migrations` folder (Django, Laravel, Flyway, sea-orm, plain SQL); a
    // file or folder whose name only starts with `migration` is not one (fourth audit L11).
    if in_dir(MIGRATION_DIRS) {
        FileKind::Migration
    } else if name.contains(".min.")
        || ext == "lock"
        || LOCKFILES.contains(&name)
        || in_dir(GENERATED_DIRS)
    {
        FileKind::Generated
    } else if name.contains(".test.")
        || name.contains(".spec.")
        || phpunit
        || pytest(name)
        || in_dir(TEST_DIRS)
    {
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

/// Whether `path` is test support: in one of [`SUPPORT_DIRS`], or named as a mock or a fixture
/// (`cart.mock.ts`, `orders.fixtures.ts`).
pub fn test_support(path: &str) -> bool {
    let path = path.to_lowercase();
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", &path));
    dirs.split('/').any(|d| SUPPORT_DIRS.contains(&d))
        || name
            .split('.')
            .skip(1)
            .any(|p| matches!(p, "mock" | "mocks" | "fixture" | "fixtures"))
}

/// pytest's file names, wherever they sit: `test_*.py`, `*_test.py`, `conftest.py` (fourth
/// audit L11); and Django's `tests.py` of an app (sixth audit P3).
fn pytest(name: &str) -> bool {
    name.strip_suffix(".py").is_some_and(|stem| {
        stem.starts_with("test_")
            || stem.ends_with("_test")
            || stem == "conftest"
            || stem == "tests"
    })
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
    fn test_support_is_told_by_its_folder_or_name() {
        for path in [
            "web/mocks/orders.ts",
            "web/src/__mocks__/money.ts",
            "web/e2e/support/CartPage.ts",
            "cypress/support/commands.ts",
            "web/src/test-utils/render.tsx",
            "Shop/Fixtures/Orders.cs",
            "src/cart.mock.ts",
            "src/orders.fixtures.ts",
        ] {
            assert!(test_support(path), "{path}");
        }
        for path in [
            "src/support/Tickets.tsx",
            "src/mock.ts",
            "src/mockups/Cart.tsx",
            "src/fixtures.ts",
        ] {
            assert!(!test_support(path), "{path}");
        }
    }

    #[test]
    fn classify_php() {
        assert_eq!(classify("src/Billing/Invoice.php"), FileKind::Code);
        assert_eq!(classify("src/Billing/InvoiceTest.php"), FileKind::Test);
        assert_eq!(classify("tests/Feature/CheckoutCase.php"), FileKind::Test);
        assert_eq!(classify("src/latest.php"), FileKind::Code);
    }

    /// Fourth audit L11: only a `migration` or `migrations` folder makes a migration; a file or
    /// folder whose name merely starts with `migration` is classed by the other rules.
    #[test]
    fn classify_migrations() {
        for path in [
            "db/migrations/001_init.sql",
            "app/migrations/0001_initial.py",
            "database/migrations/2024_01_01_create_users.php",
            "migration/src/m20240101_create_post.rs",
            "src/main/resources/db/migration/V1__init.sql",
            "Migrations/001.sql",
        ] {
            assert_eq!(classify(path), FileKind::Migration, "{path}");
        }
        for path in [
            "src/migration.rs",
            "src/migrations.rs",
            "src/migration_runner/mod.rs",
            "migrations.py",
        ] {
            assert_eq!(classify(path), FileKind::Code, "{path}");
        }
    }

    /// Fourth audit L11: pytest's file names are tests wherever they sit.
    #[test]
    fn classify_pytest_files() {
        for path in [
            "src/test_utils.py",
            "pkg/models_test.py",
            "conftest.py",
            "pkg/sub/conftest.py",
        ] {
            assert_eq!(classify(path), FileKind::Test, "{path}");
        }
        for path in ["src/testing.py", "src/latest.py", "src/test_utils.rs"] {
            assert_eq!(classify(path), FileKind::Code, "{path}");
        }
    }

    /// Sixth audit P3: a Django app's `tests.py` and its `tests/` folder are tests.
    #[test]
    fn classify_django_tests_p3() {
        for path in ["polls/tests.py", "tests.py", "polls/tests/test_models.py"] {
            assert_eq!(classify(path), FileKind::Test, "{path}");
        }
        for path in ["polls/models.py", "polls/testsuite.py"] {
            assert_eq!(classify(path), FileKind::Code, "{path}");
        }
    }
}
