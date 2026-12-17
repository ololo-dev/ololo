//! `POST /api/admin/judges/push` — judge definitions pushed as the markdown
//! files themselves.
//!
//! The same bargain as `/api/admin/projects/push`: the client sends the files
//! byte for byte, the server parses them with the parser the boot seed uses
//! and upserts by slug (the file's stem) with the upsert the boot seed uses.
//! So a push does to the row exactly what a deploy carrying the file would —
//! `kind`, `scope`, the evidence mode and the judge's own probes included,
//! which the admin CRUD cannot set on an existing judge.
//!
//! A push is all or nothing. One file that does not parse refuses the whole
//! request and every broken file is named; the writes share a transaction.
//! Definitions the push does not mention are left alone — nothing is deleted.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::State;
use sea_orm::TransactionTrait;
use serde::{Deserialize, Serialize};

use super::ExportImportError;
use crate::api::settings::AdminUser;
use crate::seed::UpsertOutcome;
use crate::seed::judges::{parse_judge_source, upsert_judge};
use crate::state::AppState;

/// More files than any panel of judges has; past this the request is a
/// mistake, not a push.
const MAX_FILES: usize = 500;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushDefinitionsRequest {
    /// The definitions by file name — `correctness.md`. The stem is the slug.
    pub files: BTreeMap<String, String>,
    /// Parse and compare, write nothing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PushedDefinition {
    pub slug: String,
    pub name: String,
    /// What the push did to the row — or, on a dry run, would do.
    pub outcome: UpsertOutcome,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PushDefinitionsResponse {
    pub dry_run: bool,
    /// One entry per pushed file, by slug.
    pub items: Vec<PushedDefinition>,
}

/// A definition's file name is a bare `<slug>.md`: no folders, no dotfiles.
fn plain_md_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && name.len() > ".md".len()
        && name.ends_with(".md")
}

/// Parse every pushed file with `parse`, or refuse the push naming each file
/// that is wrong.
fn parse_all<T>(
    files: &BTreeMap<String, String>,
    what: &str,
    parse: impl Fn(&str, &str) -> Result<T, String>,
    slug_of: impl Fn(&T) -> &str,
) -> Result<Vec<T>, ExportImportError> {
    if files.is_empty() {
        return Err(ExportImportError::BadRequest(format!(
            "no {what} files in the push"
        )));
    }
    if files.len() > MAX_FILES {
        return Err(ExportImportError::BadRequest(format!(
            "too many files ({}) for a push of {what}s",
            files.len()
        )));
    }
    let mut defs = Vec::with_capacity(files.len());
    let mut wrong = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, source) in files {
        if !plain_md_name(name) {
            wrong.push(format!(
                "{name:?}: a {what} definition is a file named <slug>.md"
            ));
            continue;
        }
        match parse(name, source) {
            Ok(def) => {
                // Slugs are normalized, so two file names can land on one.
                if seen.insert(slug_of(&def).to_string()) {
                    defs.push(def);
                } else {
                    wrong.push(format!(
                        "{name}: another file in this push has the slug '{}'",
                        slug_of(&def)
                    ));
                }
            }
            Err(reason) => wrong.push(format!("{name}: {reason}")),
        }
    }
    if !wrong.is_empty() {
        return Err(ExportImportError::BadRequest(wrong.join("\n")));
    }
    Ok(defs)
}

pub async fn push_judges(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(req): Json<PushDefinitionsRequest>,
) -> Result<Json<PushDefinitionsResponse>, ExportImportError> {
    let defs = parse_all(&req.files, "judge", parse_judge_source, |d| &d.slug)?;
    let write = !req.dry_run;
    let txn = state.db.begin().await?;
    let mut items = Vec::with_capacity(defs.len());
    for def in &defs {
        items.push(PushedDefinition {
            slug: def.slug.clone(),
            name: def.name.clone(),
            outcome: upsert_judge(&txn, def, write).await?,
        });
    }
    txn.commit().await?;
    log_push("judge", req.dry_run, &items);
    Ok(Json(PushDefinitionsResponse {
        dry_run: req.dry_run,
        items,
    }))
}

fn log_push(what: &str, dry_run: bool, items: &[PushedDefinition]) {
    if dry_run {
        return;
    }
    let count = |o: UpsertOutcome| items.iter().filter(|i| i.outcome == o).count();
    tracing::info!(
        what,
        created = count(UpsertOutcome::Created),
        updated = count(UpsertOutcome::Updated),
        unchanged = count(UpsertOutcome::Unchanged),
        "definitions upserted from pushed files"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter()
            .map(|(n, s)| (n.to_string(), s.to_string()))
            .collect()
    }

    fn parse_upper(name: &str, source: &str) -> Result<String, String> {
        if source.is_empty() {
            return Err("empty".into());
        }
        Ok(name.trim_end_matches(".md").to_lowercase())
    }

    fn run(list: &[(&str, &str)]) -> Result<Vec<String>, String> {
        parse_all(&files(list), "judge", parse_upper, |s| s.as_str()).map_err(|e| e.to_string())
    }

    #[test]
    fn every_broken_file_is_named_not_only_the_first() {
        let err = run(&[("a.md", ""), ("b.md", "fine"), ("c.md", "")]).unwrap_err();
        assert!(
            err.contains("a.md: empty") && err.contains("c.md: empty"),
            "{err}"
        );
        assert!(!err.contains("b.md"), "{err}");
    }

    #[test]
    fn a_name_that_is_not_a_bare_markdown_file_is_refused() {
        for name in [
            "sub/a.md",
            "..\\a.md",
            ".hidden.md",
            "a.txt",
            ".md",
            "/etc/a.md",
        ] {
            let err = run(&[(name, "x")]).unwrap_err();
            assert!(err.contains("<slug>.md"), "{name}: {err}");
        }
    }

    #[test]
    fn two_files_on_one_slug_are_refused() {
        let err = run(&[("Judge.md", "x"), ("judge.md", "x")]).unwrap_err();
        assert!(err.contains("slug 'judge'"), "{err}");
    }

    #[test]
    fn an_empty_push_is_refused() {
        assert!(run(&[]).unwrap_err().contains("no judge files"));
    }
}
