//! The list of repos Beacon tracks, `<home>/repos.toml`: the listed repos, whether each is
//! paused, what to do with a repo that is not listed, and whether the read gate is on. See
//! docs/architecture.md#the-repo-list.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// An unlisted repo is tracked on first use, as before the list existed.
    #[default]
    Track,
    /// Beacon does nothing for an unlisted repo.
    Ignore,
}

impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Policy::Track => "track",
            Policy::Ignore => "ignore",
        }
    }

    pub fn parse(s: &str) -> Result<Policy> {
        match s {
            "track" => Ok(Policy::Track),
            "ignore" => Ok(Policy::Ignore),
            _ => bail!("unlisted must be \"track\" or \"ignore\", not {s:?}"),
        }
    }
}

/// The read gate's switch (decision 0048, "The switch"): `read_gate = "on" | "off"`, or `true`
/// and `false` as the profile's `[hooks] read_gate` takes them (eleventh audit D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Switch {
    #[default]
    On,
    Off,
}

impl Switch {
    pub fn name(self) -> &'static str {
        match self {
            Switch::On => "on",
            Switch::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Result<Switch> {
        match s {
            "on" => Ok(Switch::On),
            "off" => Ok(Switch::Off),
            _ => bail!("read_gate must be \"on\" or \"off\", not {s:?}"),
        }
    }
}

impl<'de> Deserialize<'de> for Switch {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Switch, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Text(String),
        }
        let switch = match Raw::deserialize(d) {
            Ok(Raw::Bool(true)) => Some(Switch::On),
            Ok(Raw::Bool(false)) => Some(Switch::Off),
            Ok(Raw::Text(s)) => Switch::parse(&s).ok(),
            Err(_) => None,
        };
        switch.ok_or_else(|| {
            serde::de::Error::custom("read_gate must be \"on\", \"off\", true or false")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The repository's common git dir.
    pub path: String,
    #[serde(default)]
    pub paused: bool,
}

/// The parsed list file. A missing file is the default: no entries, unlisted repos tracked, the
/// read gate on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct List {
    pub unlisted: Policy,
    /// The read gate for every repo whose profile does not set `[hooks] read_gate`.
    pub read_gate: Switch,
    #[serde(rename = "repo")]
    pub repos: Vec<Entry>,
}

/// A repo's state in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Active,
    Paused,
    Unlisted,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Paused => "paused",
            State::Unlisted => "unlisted",
        }
    }
}

impl List {
    pub fn entry(&self, common_dir: &str) -> Option<&Entry> {
        let key = crate::profile::same_dir(common_dir);
        self.repos
            .iter()
            .find(|e| crate::profile::same_dir(&e.path) == key)
    }

    pub fn state(&self, common_dir: &str) -> State {
        match self.entry(common_dir) {
            Some(e) if e.paused => State::Paused,
            Some(_) => State::Active,
            None => State::Unlisted,
        }
    }

    /// Whether Beacon serves the repo: listed and not paused, or unlisted while unlisted repos
    /// are tracked.
    pub fn serves(&self, common_dir: &str) -> bool {
        match self.state(common_dir) {
            State::Active => true,
            State::Paused => false,
            State::Unlisted => self.unlisted == Policy::Track,
        }
    }
}

/// `<home>/repos.toml`.
pub fn file(home: &Path) -> PathBuf {
    home.join("repos.toml")
}

/// Reads the list; a missing file is the default list.
pub fn load(home: &Path) -> Result<List> {
    let path = file(home);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(List::default()),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    parse(&text).with_context(|| format!("repo list {}", path.display()))
}

pub fn parse(text: &str) -> Result<List> {
    Ok(toml::from_str(text)?)
}

/// Size and modification time of the list file, or `None` when it does not exist.
pub type Stamp = Option<(u64, Option<SystemTime>)>;

pub fn stamp(home: &Path) -> Stamp {
    let meta = std::fs::metadata(file(home)).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// Applies `edit` to the list file's document, keeping its comments and order, checks that the
/// result still parses, and replaces the file atomically.
fn edit(home: &Path, edit: impl FnOnce(&mut DocumentMut) -> Result<()>) -> Result<()> {
    let path = file(home);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("repo list {}", path.display()))?;
    edit(&mut doc)?;
    let out = doc.to_string();
    parse(&out).context("the edited repo list does not parse")?;
    write_atomic(&path, &out)
}

/// Writes `text` to a temporary file beside `path`, then renames it over `path`.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text).with_context(|| tmp.display().to_string())?;
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())
}

/// The index of the `[[repo]]` table for `common_dir`, if any.
fn position(doc: &DocumentMut, common_dir: &str) -> Option<usize> {
    let key = crate::profile::same_dir(common_dir);
    doc.get("repo")?.as_array_of_tables()?.iter().position(|t| {
        t.get("path")
            .and_then(|p| p.as_str())
            .is_some_and(|p| crate::profile::same_dir(p) == key)
    })
}

/// Lists the repo, or updates its entry, with `paused` set; returns whether it was listed.
pub fn set(home: &Path, common_dir: &str, paused: bool) -> Result<bool> {
    let mut listed = false;
    edit(home, |doc| {
        if let Some(i) = position(doc, common_dir) {
            listed = true;
            let tables = doc["repo"].as_array_of_tables_mut().expect("found above");
            tables.get_mut(i).expect("found above")["paused"] = value(paused);
            return Ok(());
        }
        let repos = doc
            .entry("repo")
            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
        let Some(tables) = repos.as_array_of_tables_mut() else {
            bail!("`repo` in the repo list is not a list of [[repo]] tables");
        };
        let mut t = Table::new();
        t["path"] = value(common_dir);
        t["paused"] = value(paused);
        tables.push(t);
        Ok(())
    })?;
    Ok(listed)
}

/// Removes the repo's entry; returns whether there was one.
pub fn remove(home: &Path, common_dir: &str) -> Result<bool> {
    let mut found = false;
    edit(home, |doc| {
        if let Some(i) = position(doc, common_dir) {
            found = true;
            let tables = doc["repo"].as_array_of_tables_mut().expect("found above");
            tables.remove(i);
        }
        Ok(())
    })?;
    Ok(found)
}

/// Sets the policy for unlisted repos.
pub fn set_policy(home: &Path, policy: Policy) -> Result<()> {
    edit(home, |doc| {
        doc["unlisted"] = value(policy.name());
        Ok(())
    })
}

/// Sets the read gate's switch for every repo whose profile does not set its own.
pub fn set_read_gate(home: &Path, switch: Switch) -> Result<()> {
    edit(home, |doc| {
        doc["read_gate"] = value(switch.name());
        Ok(())
    })
}

/// The one line a paused or ignored repo gets instead of an answer, or `None` when it is
/// served.
pub fn refusal(list: &List, common_dir: &str, name: &str) -> Option<String> {
    match list.state(common_dir) {
        State::Paused => Some(format!(
            "Beacon is paused for this repository; run `beacon repo resume {name}` to use it again"
        )),
        State::Unlisted if list.unlisted == Policy::Ignore => Some(
            "Beacon does not track this repository; run `beacon repo add` in it to track it"
                .to_string(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("beacon-registry-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_file_tracks_everything() {
        let h = home("missing");
        let list = load(&h).unwrap();
        assert_eq!(list, List::default());
        assert_eq!(list.state("D:/a/.git"), State::Unlisted);
        assert!(list.serves("D:/a/.git"));
        assert_eq!(stamp(&h), None);
    }

    #[test]
    fn parses_entries_and_compares_paths_like_profiles() {
        let list = parse(
            "unlisted = \"ignore\"\n[[repo]]\npath = \"D:/Work/Shop/.git/\"\npaused = true\n\
             [[repo]]\npath = \"D:/other/.git\"\n",
        )
        .unwrap();
        assert_eq!(list.state("d:\\work\\shop\\.git"), State::Paused);
        assert_eq!(list.state("D:/other/.git"), State::Active);
        assert_eq!(list.state("D:/third/.git"), State::Unlisted);
        assert!(!list.serves("D:/third/.git"));
        assert!(parse("unlisted = \"maybe\"").is_err());
        assert_eq!(list.read_gate, Switch::On);
        assert_eq!(parse("read_gate = \"off\"").unwrap().read_gate, Switch::Off);
        assert!(parse("read_gate = \"no\"").is_err());
        assert!(parse("read_gate = 0").is_err());
    }

    /// Eleventh audit D1: the list also takes the profile's form of the switch, a boolean, so a
    /// `read_gate = false` copied from a profile turns the gate off instead of breaking the list.
    #[test]
    fn the_read_gate_takes_a_boolean_too() {
        let list = parse("read_gate = false\n[[repo]]\npath = \"D:/shop/.git\"\n").unwrap();
        assert_eq!(list.read_gate, Switch::Off);
        assert_eq!(list.state("D:/shop/.git"), State::Active);
        assert_eq!(parse("read_gate = true").unwrap().read_gate, Switch::On);
        // Written back as a word.
        let h = home("boolean");
        std::fs::write(file(&h), "read_gate = false\n").unwrap();
        assert_eq!(load(&h).unwrap().read_gate, Switch::Off);
        set_read_gate(&h, Switch::On).unwrap();
        assert_eq!(
            std::fs::read_to_string(file(&h)).unwrap(),
            "read_gate = \"on\"\n"
        );
        let _ = std::fs::remove_dir_all(&h);
        assert!(parse("[[repo]]\npath = \"x\"\nextra = 1\n").is_err());
    }

    #[test]
    fn writes_keep_comments_and_order() {
        let h = home("comments");
        std::fs::write(
            file(&h),
            "# my repos\nunlisted = \"track\" # default\n\n# the shop\n[[repo]]\npath = \"D:/shop/.git\"\npaused = false\n",
        )
        .unwrap();
        assert!(!set(&h, "D:/blog/.git", false).unwrap());
        assert!(set(&h, "d:/SHOP/.git", true).unwrap());
        set_policy(&h, Policy::Ignore).unwrap();
        set_read_gate(&h, Switch::Off).unwrap();
        let text = std::fs::read_to_string(file(&h)).unwrap();
        assert!(text.starts_with("# my repos\n"), "{text}");
        assert!(text.contains("# the shop\n[[repo]]"), "{text}");
        assert!(text.find("D:/shop").unwrap() < text.find("D:/blog").unwrap());
        let list = load(&h).unwrap();
        assert_eq!(list.unlisted, Policy::Ignore);
        assert_eq!(list.read_gate, Switch::Off);
        assert_eq!(list.state("D:/shop/.git"), State::Paused);
        assert_eq!(list.state("D:/blog/.git"), State::Active);
        assert!(remove(&h, "D:/shop/.git").unwrap());
        assert!(!remove(&h, "D:/shop/.git").unwrap());
        let text = std::fs::read_to_string(file(&h)).unwrap();
        assert!(text.starts_with("# my repos\n"), "{text}");
        assert_eq!(load(&h).unwrap().repos.len(), 1);
        // No temporary file is left beside it.
        let names: Vec<_> = std::fs::read_dir(&h)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("repos.toml")]);
    }

    #[test]
    fn creates_the_file_and_refuses_a_broken_one() {
        let h = home("create");
        set(&h, "D:/a/.git", false).unwrap();
        assert_eq!(load(&h).unwrap().repos.len(), 1);
        assert!(stamp(&h).is_some());
        std::fs::write(file(&h), "repo = 3\n").unwrap();
        assert!(set(&h, "D:/a/.git", true).is_err());
        assert_eq!(std::fs::read_to_string(file(&h)).unwrap(), "repo = 3\n");
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let h = home("atomic");
        let p = h.join("x.toml");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        assert_eq!(std::fs::read_dir(&h).unwrap().count(), 1);
    }
}
