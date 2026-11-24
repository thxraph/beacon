# Contributing to Beacon

- **How to work on Beacon:** [docs/development.md](docs/development.md): branches, the checks on Windows and Linux, test conventions, docs and decisions with each change, cleaning up.
- **Adding a language:** [docs/adding-a-language.md](docs/adding-a-language.md).
- **The rules in short:** [CLAUDE.md](CLAUDE.md), which every Claude Code session in this repo also follows.

A change is done when these pass on Windows and on Linux:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

This GitHub repository carries `main` only: fork it, branch from `main`, and open a pull request. Fixtures are synthetic; never add code or session logs from another repository. Just want to use Beacon? See [docs/install.md](docs/install.md).
