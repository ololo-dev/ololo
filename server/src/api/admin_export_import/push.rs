//! `POST /api/admin/projects/push` — a project definition pushed as the
//! markdown files themselves.
//!
//! `/apply-seed` takes an already-parsed envelope, which means its caller has
//! to carry the markdown parser — fine for `push-seeds`, which is built from
//! this crate, and wrong for the `ololo` CLI: a parser shipped in a client
//! goes stale the day the format grows a field. Here the client sends
//! `readme.md` and `tasks/*.md` byte for byte and the server parses them with
//! the one parser the boot seed uses, then upserts by slug exactly like
//! `/apply-seed`. With `dry_run` it stops after the checks: nothing is
//! written, and the answer says what a real push would do.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ExportImportError, apply_seed_envelope, check_seed_envelope};
use crate::api::settings::AdminUser;
use crate::seed::markdown::{MarkdownProjectFiles, MarkdownTaskFile, parse_markdown_project};
use crate::state::AppState;

/// A project is a readme and a handful of tasks; a push with more files than
/// this is not a project definition.
const MAX_FILES: usize = 200;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushProjectRequest {
    /// The project's slug — the directory's name on the author's disk. The
    /// upsert key.
    pub slug: String,
    /// The definition's files by path relative to the project directory:
    /// `readme.md` and `tasks/<n>.<name>.md`. Nothing else is accepted.
    pub files: BTreeMap<String, String>,
    /// Parse and check, write nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Dry run only: judge slugs to take as known although the server has no
    /// such judge yet. A push of a whole folder sends its judges first; its
    /// dry run sends nothing, so it names here the judges it would have
    /// created, and a project that uses one is not refused for it.
    #[serde(default)]
    pub assume_judges: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PushProjectResponse {
    /// The project's id; absent on a dry run of a project that does not
    /// exist yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    /// The project did not exist: it was created (or, on a dry run, would be).
    pub created: bool,
    /// Tasks in the pushed definition.
    pub tasks: usize,
    pub tasks_updated: usize,
    pub tasks_inserted: usize,
    pub tasks_deleted: usize,
    pub dry_run: bool,
}

/// `tasks/0.setup.md` → `0.setup.md`; anything that is not a markdown file
/// directly inside `tasks/` is refused.
fn task_file_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix("tasks/")?;
    let plain = !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && name.ends_with(".md");
    plain.then_some(name)
}

/// Sort the pushed files into what the parser reads. A path the definition
/// format has no place for is an error rather than something to skip: the
/// author meant it to matter.
fn project_files(req: PushProjectRequest) -> Result<MarkdownProjectFiles, ExportImportError> {
    if req.files.len() > MAX_FILES {
        return Err(ExportImportError::BadRequest(format!(
            "too many files ({}): a project is readme.md and its tasks/*.md",
            req.files.len()
        )));
    }
    let mut readme = None;
    let mut tasks = Vec::new();
    for (path, source) in req.files {
        if path == "readme.md" {
            readme = Some(source);
        } else if let Some(name) = task_file_name(&path) {
            tasks.push(MarkdownTaskFile {
                name: name.to_string(),
                source: Ok(source),
            });
        } else {
            return Err(ExportImportError::BadRequest(format!(
                "unexpected file {path:?}: a project is readme.md and tasks/<n>.<name>.md"
            )));
        }
    }
    let readme = readme.ok_or_else(|| {
        ExportImportError::BadRequest("readme.md: missing from the pushed files".into())
    })?;
    Ok(MarkdownProjectFiles {
        slug: req.slug,
        readme,
        // A campaign parent pushes no tasks at all — the parser decides
        // whether that is right for this project.
        tasks: if tasks.is_empty() {
            Err("no tasks/*.md among the pushed files".into())
        } else {
            Ok(tasks)
        },
        tasks_label: "tasks/".into(),
    })
}

pub async fn push_project(
    admin: AdminUser,
    State(state): State<AppState>,
    Json(mut req): Json<PushProjectRequest>,
) -> Result<Json<PushProjectResponse>, ExportImportError> {
    let dry_run = req.dry_run;
    let assume_judges = std::mem::take(&mut req.assume_judges);
    if !dry_run && !assume_judges.is_empty() {
        return Err(ExportImportError::BadRequest(
            "assume_judges is only for a dry run: a real push needs its judges on the server"
                .into(),
        ));
    }
    let envelope =
        parse_markdown_project(project_files(req)?).map_err(ExportImportError::BadRequest)?;
    let tasks = envelope.tasks.len();

    if dry_run {
        let (slug, exists) = check_seed_envelope(&state, &envelope, &assume_judges).await?;
        return Ok(Json(PushProjectResponse {
            project_id: None,
            slug,
            name: envelope.project.name,
            created: !exists,
            tasks,
            tasks_updated: 0,
            tasks_inserted: 0,
            tasks_deleted: 0,
            dry_run: true,
        }));
    }

    let slug = envelope.project.slug.clone().unwrap_or_default();
    let applied = apply_seed_envelope(&state, admin.id, envelope).await?;
    Ok(Json(PushProjectResponse {
        project_id: Some(applied.project_id),
        slug,
        name: applied.name,
        created: applied.created,
        tasks,
        tasks_updated: applied.tasks_updated,
        tasks_inserted: applied.tasks_inserted,
        tasks_deleted: applied.tasks_deleted,
        dry_run: false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(files: &[(&str, &str)]) -> PushProjectRequest {
        PushProjectRequest {
            slug: "demo".into(),
            files: files
                .iter()
                .map(|(p, s)| (p.to_string(), s.to_string()))
                .collect(),
            dry_run: false,
            assume_judges: Vec::new(),
        }
    }

    #[test]
    fn sorts_the_readme_and_the_task_files_apart() {
        let files = project_files(req(&[
            ("tasks/1.b.md", "b"),
            ("readme.md", "r"),
            ("tasks/0.a.md", "a"),
        ]))
        .expect("accepted");
        assert_eq!(files.slug, "demo");
        assert_eq!(files.readme, "r");
        let names: Vec<_> = files
            .tasks
            .expect("tasks")
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["0.a.md", "1.b.md"]);
    }

    #[test]
    fn refuses_a_path_the_format_has_no_place_for() {
        for path in [
            "notes.md",
            "tasks/sub/0.a.md",
            "tasks/../readme.md",
            "tasks/.hidden.md",
            "tasks/0.a.txt",
            "tasks\\0.a.md",
            "/etc/passwd",
        ] {
            let err = project_files(req(&[("readme.md", "r"), (path, "x")]))
                .err()
                .unwrap_or_else(|| panic!("{path} must be refused"));
            assert!(err.to_string().contains("unexpected file"), "{path}: {err}");
        }
    }

    #[test]
    fn needs_a_readme() {
        let err = project_files(req(&[("tasks/0.a.md", "a")]))
            .err()
            .expect("refused");
        assert!(err.to_string().contains("readme.md"), "{err}");
    }

    #[test]
    fn carries_the_absence_of_tasks_to_the_parser() {
        let files = project_files(req(&[("readme.md", "r")])).expect("accepted");
        assert!(
            files.tasks.is_err(),
            "a campaign parent has no tasks; the parser rules on it"
        );
    }

    #[test]
    fn refuses_a_pile_of_files() {
        let many: Vec<(String, String)> = (0..=MAX_FILES)
            .map(|i| (format!("tasks/{i}.t.md"), String::new()))
            .collect();
        let borrowed: Vec<(&str, &str)> =
            many.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
        let err = project_files(req(&borrowed)).err().expect("refused");
        assert!(err.to_string().contains("too many files"), "{err}");
    }
}
