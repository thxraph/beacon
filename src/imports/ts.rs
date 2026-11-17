//! TypeScript and JavaScript: a specifier resolves through the tsconfig or jsconfig aliases of
//! the importing file, then by `impact::resolve` (relative paths, workspace packages).

use crate::git::Checkout;
use crate::impact::{ENTRY_FILES, resolve};
use crate::store::File;
use crate::tsconfig::{Aliases, Config};
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// The workspace packages' entry files by package name, and the aliases of every config.
pub(super) struct Context {
    entries: HashMap<String, String>,
    aliases: Aliases,
}

impl Context {
    pub(super) fn read(
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<Context> {
        let entries = crate::modules::workspace_packages(checkout, files)?
            .into_iter()
            .filter_map(|(name, dir)| {
                ENTRY_FILES
                    .iter()
                    .map(|e| format!("{dir}/{e}"))
                    .find(|p| paths.contains(p.as_str()))
                    .map(|p| (name, p))
            })
            .collect();
        Ok(Context {
            entries,
            aliases: Aliases::read(checkout, files)?,
        })
    }

    /// Per file, the tsconfig or jsconfig that applies to it, when any sets `paths` or
    /// `baseUrl`.
    pub(super) fn resolver(&self, files: &[File]) -> Resolver<'_> {
        let configs = if self.aliases.is_empty() {
            Vec::new()
        } else {
            files
                .iter()
                .map(|f| self.aliases.nearest(&f.path))
                .collect()
        };
        Resolver {
            entries: &self.entries,
            configs,
        }
    }
}

pub(super) struct Resolver<'c> {
    entries: &'c HashMap<String, String>,
    configs: Vec<Option<&'c Config>>,
}

impl Resolver<'_> {
    /// The aliases of the file at index `at` first, then `impact::resolve`.
    pub(super) fn resolve<'a>(
        &'a self,
        at: usize,
        from: &str,
        spec: &str,
        paths: &HashSet<&'a str>,
        buf: &mut String,
    ) -> Option<&'a str> {
        let aliased = self
            .configs
            .get(at)
            .copied()
            .flatten()
            .and_then(|c| c.resolve(spec, paths, buf));
        aliased.or_else(|| resolve(from, spec, paths, self.entries, buf))
    }
}
