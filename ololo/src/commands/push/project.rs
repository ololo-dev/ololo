//! `ololo project push` — send a project definition to the server.
//!
//! A project is a folder: `readme.md` and `tasks/<n>.<name>.md`. The folder's
//! name is the project's slug: the first push creates the project, the next
//! ones update it in place, and a task that left the folder is deleted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::{MAX_BYTES, Refused, Target, count, read_text};
use crate::ui;

#[derive(Debug, Serialize)]
struct PushRequest<'a> {
    slug: &'a str,
    files: &'a BTreeMap<String, String>,
    dry_run: bool,
    /// Dry run only: judges to take as known, because the same push would
    /// have created them. Left out when empty, so a server that predates the
    /// field is not handed something it refuses.
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    assume_judges: &'a [String],
}

#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct PushResponse {
    slug: String,
    name: String,
    created: bool,
    tasks: usize,
    #[serde(default)]
    tasks_updated: usize,
    #[serde(default)]
    tasks_inserted: usize,
    #[serde(default)]
    tasks_deleted: usize,
    #[serde(default)]
    dry_run: bool,
}

/// A project folder read into what a push sends: its slug (the folder's
/// name) and its files by path relative to the folder.
#[derive(Debug, PartialEq)]
pub(super) struct ProjectFiles {
    pub(super) slug: String,
    files: BTreeMap<String, String>,
}

impl ProjectFiles {
    /// A campaign's parent is a readme that lists its parts and carries no
    /// tasks of its own.
    fn is_campaign_parent(&self) -> bool {
        !self.files.keys().any(|path| path.starts_with("tasks/"))
    }
}

/// Read a project folder. Only the files the format knows travel:
/// `readme.md` and the markdown files directly inside `tasks/`. A folder
/// without `tasks/` is still sent — a campaign's parent has none, and whether
/// that is right for this project is the server's call.
fn collect(dir: &Path) -> Result<ProjectFiles> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("{}: no such folder", dir.display()))?;
    let slug = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow!(
                "{}: the folder's name is the project's slug, and this one has none",
                dir.display()
            )
        })?;

    let readme = dir.join("readme.md");
    if !readme.is_file() {
        bail!(
            "{}: no readme.md here - a project folder holds readme.md and tasks/<n>.<name>.md",
            dir.display()
        );
    }
    let mut files = BTreeMap::new();
    files.insert("readme.md".to_string(), read_text(&readme, "readme.md")?);

    let tasks_dir = dir.join("tasks");
    if tasks_dir.is_dir() {
        let entries = std::fs::read_dir(&tasks_dir).context("tasks/: cannot list")?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
                continue;
            }
            let rel = format!("tasks/{name}");
            let text = read_text(&path, &rel)?;
            files.insert(rel, text);
        }
    }

    let bytes: usize = files.values().map(String::len).sum();
    if bytes > MAX_BYTES {
        bail!(
            "{slug}: the definition is {} KiB - more than a push carries ({} KiB)",
            bytes / 1024,
            MAX_BYTES / 1024
        );
    }
    Ok(ProjectFiles { slug, files })
}

/// One line saying what the push did — or, for a dry run, what it would do.
pub(super) fn describe(r: &PushResponse) -> String {
    let what = format!("{} ({})", r.slug, r.name);
    match (r.dry_run, r.created) {
        (true, true) => format!(
            "{what}: reads fine - a push would create it, {}",
            count(r.tasks, "task")
        ),
        (true, false) => format!(
            "{what}: reads fine - a push would update the project on the server, {}",
            count(r.tasks, "task")
        ),
        (false, true) => format!("{what}: created, {}", count(r.tasks, "task")),
        (false, false) => format!(
            "{what}: updated - tasks: {} updated, {} added, {} removed",
            r.tasks_updated, r.tasks_inserted, r.tasks_deleted
        ),
    }
}

/// Read several project folders, every one before any is sent: a typo in the
/// third path should not leave the first two pushed. Campaign parents go
/// last, whatever order they were named in — the server refuses a parent
/// whose parts it does not have yet.
pub(super) fn collect_all(dirs: &[PathBuf]) -> Result<Vec<ProjectFiles>> {
    let mut projects = dirs
        .iter()
        .map(|dir| collect(dir))
        .collect::<Result<Vec<_>>>()?;
    projects.sort_by_key(ProjectFiles::is_campaign_parent);
    Ok(projects)
}

pub(super) async fn push(
    target: &Target,
    project: &ProjectFiles,
    dry_run: bool,
    assume_judges: &[String],
) -> Result<PushResponse, Refused> {
    target
        .post(
            "/api/admin/projects/push",
            "projects",
            &PushRequest {
                slug: &project.slug,
                files: &project.files,
                dry_run,
                assume_judges,
            },
        )
        .await
}

/// `ololo project push [dirs…]`. With no folder it is the current one.
pub async fn run_project_push(profile: &str, dirs: Vec<PathBuf>, dry_run: bool) -> Result<()> {
    let dirs = if dirs.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        dirs
    };
    let projects = collect_all(&dirs)?;
    let target = Target::open(profile)?;
    target.announce(dry_run);

    let mut refused = Vec::new();
    for project in &projects {
        match push(&target, project, dry_run, &[]).await {
            Ok(pushed) => {
                ui::success(describe(&pushed));
                if !pushed.dry_run {
                    ui::hint(format!("{}/projects/{}", target.server, pushed.slug));
                }
            }
            // One project's trouble is not the next one's.
            Err(Refused::Item(why)) if projects.len() > 1 => {
                ui::error(format!("{}: {why}", project.slug));
                refused.push(project.slug.as_str());
            }
            Err(Refused::Item(why)) => bail!("{}: {why}", project.slug),
            Err(Refused::Stop(why)) => bail!("{why}"),
        }
    }
    if !refused.is_empty() {
        bail!(
            "{} of {} refused: {}",
            refused.len(),
            count(projects.len(), "project"),
            refused.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(root: &Path, slug: &str) -> PathBuf {
        let dir = root.join(slug);
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        std::fs::write(dir.join("readme.md"), "---\nschema_version: 1\n---\nbody\n").unwrap();
        std::fs::write(dir.join("tasks/0.first.md"), "first").unwrap();
        std::fs::write(dir.join("tasks/1.second.md"), "second").unwrap();
        dir
    }

    #[test]
    fn reads_the_readme_and_the_tasks_under_the_folders_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "url-shortener");
        // What the format has no place for stays home.
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        std::fs::write(dir.join("tasks/.draft.md"), "hidden").unwrap();
        std::fs::write(dir.join("tasks/todo.txt"), "not markdown").unwrap();
        std::fs::create_dir_all(dir.join("tasks/old")).unwrap();
        std::fs::write(dir.join("tasks/old/0.first.md"), "nested").unwrap();

        let got = collect(&dir).expect("reads");
        assert_eq!(got.slug, "url-shortener");
        assert_eq!(
            got.files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["readme.md", "tasks/0.first.md", "tasks/1.second.md"]
        );
        assert_eq!(got.files["tasks/1.second.md"], "second");
    }

    #[test]
    fn a_folder_without_tasks_still_travels() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("campaign");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("readme.md"), "parent").unwrap();
        let got = collect(&dir).expect("reads");
        assert_eq!(got.files.len(), 1);
    }

    #[test]
    fn a_folder_that_is_not_a_project_says_so() {
        let root = tempfile::tempdir().unwrap();
        let err = collect(root.path()).unwrap_err().to_string();
        assert!(err.contains("no readme.md"), "{err}");
        let err = collect(&root.path().join("missing"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no such folder"), "{err}");
    }

    #[test]
    fn a_file_that_is_not_text_is_named() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "demo");
        std::fs::write(dir.join("tasks/2.bin.md"), [0xff, 0xfe, 0x00]).unwrap();
        let err = collect(&dir).unwrap_err().to_string();
        assert!(err.contains("tasks/2.bin.md"), "{err}");
    }

    fn response(dry_run: bool, created: bool) -> PushResponse {
        PushResponse {
            slug: "url-shortener".into(),
            name: "URL Shortener".into(),
            created,
            tasks: 3,
            tasks_updated: 2,
            tasks_inserted: 1,
            tasks_deleted: 0,
            dry_run,
        }
    }

    #[test]
    fn says_what_happened_and_what_would() {
        assert_eq!(
            describe(&response(false, true)),
            "url-shortener (URL Shortener): created, 3 tasks"
        );
        assert_eq!(
            describe(&response(false, false)),
            "url-shortener (URL Shortener): updated - tasks: 2 updated, 1 added, 0 removed"
        );
        assert!(describe(&response(true, true)).contains("would create it, 3 tasks"));
        assert!(describe(&response(true, false)).contains("would update the project"));
    }

    #[test]
    fn reads_the_servers_answer() {
        let body = r#"{"project_id":"7a1b9a6e-0000-4000-8000-000000000001","slug":"demo","name":"Demo",
            "created":true,"tasks":1,"tasks_updated":0,"tasks_inserted":1,"tasks_deleted":0,"dry_run":false}"#;
        let got: PushResponse = serde_json::from_str(body).expect("parses");
        assert_eq!(
            (got.slug.as_str(), got.created, got.tasks),
            ("demo", true, 1)
        );
        // A dry run of a new project names no id.
        let dry = r#"{"slug":"demo","name":"Demo","created":true,"tasks":1,"tasks_updated":0,
            "tasks_inserted":0,"tasks_deleted":0,"dry_run":true}"#;
        assert!(
            serde_json::from_str::<PushResponse>(dry)
                .expect("parses")
                .dry_run
        );
    }

    #[test]
    fn campaign_parents_are_sent_after_their_parts() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("saga");
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(parent.join("readme.md"), "parts: [saga-1, saga-2]").unwrap();
        let one = project(root.path(), "saga-1");
        let two = project(root.path(), "saga-2");

        let order: Vec<String> = collect_all(&[parent, two, one])
            .expect("reads")
            .into_iter()
            .map(|p| p.slug)
            .collect();
        assert_eq!(
            order,
            ["saga-2", "saga-1", "saga"],
            "parts keep the order given; the parent waits for them"
        );
    }

    #[test]
    fn a_bad_folder_among_several_stops_before_anything_is_sent() {
        let root = tempfile::tempdir().unwrap();
        let good = project(root.path(), "good");
        let err = collect_all(&[good, root.path().join("typo")])
            .unwrap_err()
            .to_string();
        assert!(err.contains("no such folder"), "{err}");
    }

    #[test]
    fn the_request_names_assumed_judges_only_when_there_are_some() {
        let files = BTreeMap::new();
        let body = |assume_judges: &[String]| {
            serde_json::to_value(PushRequest {
                slug: "demo",
                files: &files,
                dry_run: true,
                assume_judges,
            })
            .unwrap()
        };
        assert!(body(&[]).get("assume_judges").is_none());
        assert_eq!(body(&["new-judge".into()])["assume_judges"][0], "new-judge");
    }
}
