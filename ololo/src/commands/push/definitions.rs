//! `ololo judge push` and `ololo commentator push` — definitions that are one
//! markdown file each, named `<slug>.md`.
//!
//! A push of these is all or nothing on the server: one file that does not
//! read refuses the lot, and every broken file is named. Files the push does
//! not mention are left alone; nothing is ever deleted.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{MAX_BYTES, Refused, Target, count, read_text};
use crate::ui;

/// The two kinds of one-file definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Judge,
    Commentator,
}

impl DefKind {
    fn noun(self) -> &'static str {
        match self {
            Self::Judge => "judge",
            Self::Commentator => "commentator",
        }
    }

    /// The folder these live in, and the plural the messages use.
    fn folder(self) -> &'static str {
        match self {
            Self::Judge => "judges",
            Self::Commentator => "commentators",
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Judge => "/api/admin/judges/push",
            Self::Commentator => "/api/admin/commentators/push",
        }
    }
}

#[derive(Debug, Serialize)]
struct Request<'a> {
    files: &'a BTreeMap<String, String>,
    dry_run: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Created,
    Updated,
    Unchanged,
    /// An outcome a newer server knows and this build does not.
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct Item {
    slug: String,
    name: String,
    outcome: Outcome,
}

#[derive(Debug, Deserialize)]
pub(super) struct Pushed {
    #[serde(default)]
    dry_run: bool,
    items: Vec<Item>,
}

impl Pushed {
    /// The definitions the server did not have.
    pub(super) fn created_slugs(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.outcome == Outcome::Created)
            .map(|i| i.slug.clone())
            .collect()
    }
}

/// Read definition files by name. Each path is a `.md` file or a folder,
/// whose markdown files directly inside all travel. Two files with one name
/// are a mistake: the name is the slug.
pub(super) fn collect(kind: DefKind, paths: &[PathBuf]) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let add = |path: &std::path::Path, files: &mut BTreeMap<String, String>| -> Result<()> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{}: not a file name", path.display()))?
            .to_string();
        let text = read_text(path, &path.display().to_string())?;
        if files.insert(name.clone(), text).is_some() {
            bail!(
                "two files are named {name}: a {}'s file name is its slug",
                kind.noun()
            );
        }
        Ok(())
    };
    for path in paths {
        if path.is_dir() {
            let entries = std::fs::read_dir(path)
                .with_context(|| format!("{}: cannot list", path.display()))?;
            let before = files.len();
            for entry in entries.flatten() {
                let file = entry.path();
                let plain = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.') && n.ends_with(".md"));
                if plain && file.is_file() {
                    add(&file, &mut files)?;
                }
            }
            if files.len() == before {
                bail!("{}: no {} files (*.md) here", path.display(), kind.noun());
            }
        } else if path.is_file() {
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                bail!(
                    "{}: a {} is a markdown file named <slug>.md",
                    path.display(),
                    kind.noun()
                );
            }
            add(path, &mut files)?;
        } else {
            bail!("{}: no such file or folder", path.display());
        }
    }
    let bytes: usize = files.values().map(String::len).sum();
    if bytes > MAX_BYTES {
        bail!(
            "the {} are {} KiB together - more than a push carries ({} KiB); push them in parts",
            kind.folder(),
            bytes / 1024,
            MAX_BYTES / 1024
        );
    }
    Ok(files)
}

pub(super) async fn push(
    target: &Target,
    kind: DefKind,
    files: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<Pushed, Refused> {
    target
        .post(kind.endpoint(), kind.folder(), &Request { files, dry_run })
        .await
}

/// One line for the lot: how many files, and what became of them.
fn summary(kind: DefKind, pushed: &Pushed) -> String {
    let n = |o: Outcome| pushed.items.iter().filter(|i| i.outcome == o).count();
    let (created, updated, unchanged) = (
        n(Outcome::Created),
        n(Outcome::Updated),
        n(Outcome::Unchanged),
    );
    let files = count(pushed.items.len(), "file");
    let folder = kind.folder();
    if created + updated == 0 {
        return if pushed.dry_run {
            format!("{folder}: {files} read fine - the server already has them as they are")
        } else {
            format!("{folder}: {files} - nothing to change")
        };
    }
    if pushed.dry_run {
        format!(
            "{folder}: {files} read fine - a push would create {created}, update {updated}, leave {unchanged}"
        )
    } else {
        format!("{folder}: {files} - {created} created, {updated} updated, {unchanged} unchanged")
    }
}

/// The definitions a push changes (or would), one line each.
fn changes(pushed: &Pushed) -> Vec<String> {
    pushed
        .items
        .iter()
        .filter_map(|i| {
            let mark = match i.outcome {
                Outcome::Created => "+",
                Outcome::Updated => "~",
                Outcome::Unchanged | Outcome::Other => return None,
            };
            Some(format!("{mark} {} ({})", i.slug, i.name))
        })
        .collect()
}

pub(super) fn report(kind: DefKind, pushed: &Pushed) {
    ui::success(summary(kind, pushed));
    for line in changes(pushed) {
        ui::hint(line);
    }
}

/// `ololo judge push [paths…]` / `ololo commentator push [paths…]`. With no
/// path it is the kind's folder under the current one: `./judges`.
pub async fn run_definitions_push(
    profile: &str,
    kind: DefKind,
    paths: Vec<PathBuf>,
    dry_run: bool,
) -> Result<()> {
    let paths = if paths.is_empty() {
        vec![PathBuf::from(kind.folder())]
    } else {
        paths
    };
    let files = collect(kind, &paths)?;
    let target = Target::open(profile)?;
    target.announce(dry_run);
    match push(&target, kind, &files, dry_run).await {
        Ok(pushed) => {
            report(kind, &pushed);
            Ok(())
        }
        // The server names each broken file on a line of its own.
        Err(Refused::Item(why)) => bail!("{} refused:\n{why}", kind.folder()),
        Err(Refused::Stop(why)) => bail!("{why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(root: &std::path::Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    fn keys(files: &BTreeMap<String, String>) -> Vec<&str> {
        files.keys().map(String::as_str).collect()
    }

    #[test]
    fn a_folder_gives_its_markdown_files_and_a_path_gives_that_file() {
        let root = tempfile::tempdir().unwrap();
        let dir = folder(
            root.path(),
            "judges",
            &[
                ("correctness.md", "c"),
                ("security.md", "s"),
                (".draft.md", "hidden"),
                ("notes.txt", "mine"),
            ],
        );
        std::fs::create_dir_all(dir.join("old")).unwrap();
        std::fs::write(dir.join("old/retired.md"), "nested").unwrap();

        let all = collect(DefKind::Judge, std::slice::from_ref(&dir)).expect("reads");
        assert_eq!(keys(&all), ["correctness.md", "security.md"]);

        let one = collect(DefKind::Judge, &[dir.join("security.md")]).expect("reads");
        assert_eq!(keys(&one), ["security.md"]);
        assert_eq!(one["security.md"], "s");
    }

    #[test]
    fn what_cannot_be_a_definition_is_named() {
        let root = tempfile::tempdir().unwrap();
        let dir = folder(root.path(), "judges", &[("notes.txt", "mine")]);
        let err = |paths: &[PathBuf]| collect(DefKind::Judge, paths).unwrap_err().to_string();
        assert!(err(std::slice::from_ref(&dir)).contains("no judge files"));
        assert!(err(&[dir.join("notes.txt")]).contains("<slug>.md"));
        assert!(err(&[dir.join("missing.md")]).contains("no such file or folder"));

        let a = folder(root.path(), "a", &[("same.md", "1")]);
        let b = folder(root.path(), "b", &[("same.md", "2")]);
        assert!(err(&[a, b]).contains("two files are named same.md"));
    }

    fn pushed(dry_run: bool, outcomes: &[(&str, &str)]) -> Pushed {
        let items: Vec<String> = outcomes
            .iter()
            .map(|(slug, outcome)| {
                format!(
                    r#"{{"slug":"{slug}","name":"{}","outcome":"{outcome}"}}"#,
                    slug.to_uppercase()
                )
            })
            .collect();
        serde_json::from_str(&format!(
            r#"{{"dry_run":{dry_run},"items":[{}]}}"#,
            items.join(",")
        ))
        .expect("parses")
    }

    #[test]
    fn says_what_became_of_the_files() {
        let mixed = [("a", "created"), ("b", "updated"), ("c", "unchanged")];
        assert_eq!(
            summary(DefKind::Judge, &pushed(false, &mixed)),
            "judges: 3 files - 1 created, 1 updated, 1 unchanged"
        );
        assert_eq!(
            summary(DefKind::Judge, &pushed(true, &mixed)),
            "judges: 3 files read fine - a push would create 1, update 1, leave 1"
        );
        assert_eq!(changes(&pushed(false, &mixed)), ["+ a (A)", "~ b (B)"]);

        let same = [("voice", "unchanged")];
        assert_eq!(
            summary(DefKind::Commentator, &pushed(false, &same)),
            "commentators: 1 file - nothing to change"
        );
        assert!(summary(DefKind::Commentator, &pushed(true, &same)).contains("already has them"));
        assert!(changes(&pushed(false, &same)).is_empty());
    }

    #[test]
    fn the_judges_a_push_brings_are_the_created_ones() {
        let got = pushed(
            true,
            &[("a", "created"), ("b", "updated"), ("c", "created")],
        );
        assert_eq!(got.created_slugs(), ["a", "c"]);
        // A newer server's outcome is not this build's to trip on.
        assert!(
            pushed(false, &[("a", "archived")])
                .created_slugs()
                .is_empty()
        );
    }
}
