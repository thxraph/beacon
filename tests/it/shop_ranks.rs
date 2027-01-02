//! A search in words on an invented shop with mocks and page objects: what ranks aside, and what
//! does not (decision 0029, 2027-01-01).

use crate::common::open_store;
use crate::locate::{find, refresh, setup};

/// The first line of each query's answer starts with the path given.
fn firsts(name: &str, files: &[(&str, &str)], cases: &[(&str, &str)]) {
    let (dir, repo) = setup(name, files);
    let mut store = open_store(&dir);
    let c = refresh(&mut store, &repo);
    for &(query, path) in cases {
        let out = find(&store, &c, query);
        assert!(out.starts_with(&format!("{path}:")), "{query}: {out}");
    }
}

#[test]
fn a_page_s_own_code_ranks_above_what_imitates_it() {
    firsts(
        "shop",
        &[
            (
                "src/pages/CartPage.tsx",
                r#"export function CartPage() {
  const cart = useCart();
  return (
    <main>
      <CartLines lines={cart.lines} />
      <button onClick={() => saveCart(cart)}>Save</button>
    </main>
  );
}
"#,
            ),
            (
                "src/components/Toolbar.tsx",
                r#"/** The order status filter. */
export function Toolbar({ value, onChange }: ToolbarProps) {
  return <select value={value} onChange={(e) => onChange(e.target.value)} />;
}
"#,
            ),
            (
                "e2e/support/CartPageObject.ts",
                r#"export class CartPageObject {
  /** The save button of the cart page. */
  saveButton() {
    return this.page.getByRole('button', { name: 'Save' });
  }
}
"#,
            ),
            (
                "mocks/orders.ts",
                r#"export function mockOrderStatusFilter(status: string) {
  return ORDERS.filter((o) => o.status === status);
}
"#,
            ),
        ],
        &[
            ("save button of the cart page", "src/pages/CartPage.tsx"),
            ("order status filter", "src/components/Toolbar.tsx"),
        ],
    );
}

#[test]
fn a_name_typed_as_an_identifier_is_not_set_aside() {
    firsts(
        "typed",
        &[
            (
                "src/test-utils/render.tsx",
                "export function renderWithProviders(theme: Theme) {\n  return theme;\n}\n",
            ),
            (
                "src/theme.ts",
                "/** The theme renderWithProviders hands on. */\nexport function applyTheme() {}\n",
            ),
        ],
        &[
            ("renderWithProviders theme", "src/test-utils/render.tsx"),
            // Typed as plain words, it is no name asked for.
            ("renderwithproviders theme", "src/theme.ts"),
        ],
    );
}

#[test]
fn asking_for_page_objects_or_cypress_commands_asks_for_support() {
    firsts(
        "asked",
        &[
            (
                "cypress/support/commands.ts",
                "export function loginByForm() {}\n",
            ),
            (
                "e2e/LoginObjects.ts",
                "export function loginPageObject() {}\n",
            ),
            (
                "src/enter.ts",
                "/** The login page objects and cypress commands. */\nexport function enter() {}\n",
            ),
        ],
        &[
            ("cypress commands login", "cypress/support/commands.ts"),
            ("login page objects", "e2e/LoginObjects.ts"),
        ],
    );
}

/// A sports app's `fixtures/` and end-to-end encryption in `e2e/` are the product's code.
#[test]
fn product_code_in_a_support_folder_is_not_set_aside() {
    firsts(
        "product",
        &[
            (
                "src/fixtures/schedule.ts",
                "export function matchKickoffSchedule() {}\n",
            ),
            (
                "src/e2e/keys.ts",
                "export function encryptMessageKey() {}\n",
            ),
            (
                "src/match.ts",
                "/** The match schedule. */\nexport function matchList() {}\nexport function encryptMessage() {}\n",
            ),
        ],
        &[
            ("match kickoff schedule", "src/fixtures/schedule.ts"),
            ("encrypt message key", "src/e2e/keys.ts"),
        ],
    );
}
