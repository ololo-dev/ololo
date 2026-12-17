use std::collections::BTreeMap;

use arena_core::entities::judges;

use super::*;
use crate::seed::UpsertOutcome;

fn judge(name: &str, extra: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: Reads the code.\nrating_scale: {{min: 0, max: 10, step: 0.5}}\n{extra}---\nJudge the work as {name} would.\n"
    )
}

fn request(files: &[(&str, String)], dry_run: bool) -> PushDefinitionsRequest {
    PushDefinitionsRequest {
        files: files
            .iter()
            .map(|(n, s)| (n.to_string(), s.clone()))
            .collect::<BTreeMap<_, _>>(),
        dry_run,
    }
}

async fn judges_push(
    state: &AppState,
    admin: &AdminUser,
    req: PushDefinitionsRequest,
) -> Result<Vec<(String, UpsertOutcome)>, ExportImportError> {
    push_judges(
        AdminUser { id: admin.id },
        axum::extract::State(state.clone()),
        Json(req),
    )
    .await
    .map(|Json(body)| {
        body.items
            .into_iter()
            .map(|i| (i.slug, i.outcome))
            .collect()
    })
}

async fn judge_row(state: &AppState, slug: &str) -> Option<judges::Model> {
    judges::Entity::find()
        .filter(judges::Column::Slug.eq(slug))
        .one(&state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn judges_are_created_left_alone_and_refreshed_by_what_their_files_say() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let files = [
        ("reader.md", judge("Reader", "")),
        ("builder.md", judge("Builder", "criteria: [product]\n")),
    ];
    let created = |slug: &str| (slug.to_string(), UpsertOutcome::Created);

    let dry = judges_push(&state, &admin, request(&files, true))
        .await
        .expect("dry run");
    assert_eq!(dry, [created("builder"), created("reader")]);
    assert!(
        judge_row(&state, "reader").await.is_none(),
        "a dry run writes nothing"
    );

    let first = judges_push(&state, &admin, request(&files, false))
        .await
        .expect("push");
    assert_eq!(first, [created("builder"), created("reader")]);
    let builder = judge_row(&state, "builder").await.expect("written");
    assert_eq!(builder.name, "Builder");
    assert_eq!(builder.criteria.as_deref(), Some(r#"["product"]"#));
    assert_eq!(builder.evidence_mode, "tools");

    // Same files again: nothing to do. Then one file changes what the admin
    // CRUD cannot — the evidence mode — and only that judge is refreshed.
    let again = judges_push(&state, &admin, request(&files, false))
        .await
        .expect("push again");
    assert!(again.iter().all(|(_, o)| *o == UpsertOutcome::Unchanged));

    let edited = [
        ("reader.md", judge("Reader", "evidence: dossier\n")),
        ("builder.md", judge("Builder", "criteria: [product]\n")),
    ];
    let dry = judges_push(&state, &admin, request(&edited, true))
        .await
        .expect("dry run of the edit");
    assert_eq!(
        dry,
        [
            ("builder".to_string(), UpsertOutcome::Unchanged),
            ("reader".to_string(), UpsertOutcome::Updated)
        ]
    );
    assert_eq!(
        judge_row(&state, "reader").await.unwrap().evidence_mode,
        "tools",
        "the dry run left the row as it was"
    );
    judges_push(&state, &admin, request(&edited, false))
        .await
        .expect("push the edit");
    assert_eq!(
        judge_row(&state, "reader").await.unwrap().evidence_mode,
        "dossier"
    );
}

#[tokio::test]
async fn one_broken_judge_file_refuses_the_whole_push() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let err = judges_push(
        &state,
        &admin,
        request(
            &[
                ("fine.md", judge("Fine", "")),
                ("broken.md", judge("Broken", "scope: galaxy\n")),
                (
                    "nameless.md",
                    "---\nrating_scale: {min: 0, max: 10}\n---\nbody\n".into(),
                ),
            ],
            false,
        ),
    )
    .await
    .expect_err("refused");
    let msg = err.to_string();
    assert!(matches!(err, ExportImportError::BadRequest(_)), "{msg}");
    assert!(msg.contains("broken.md") && msg.contains("galaxy"), "{msg}");
    assert!(
        msg.contains("nameless.md"),
        "every broken file is named: {msg}"
    );
    assert!(
        judge_row(&state, "fine").await.is_none(),
        "the file that parsed is not written either"
    );
}
