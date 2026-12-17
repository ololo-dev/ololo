use std::collections::BTreeMap;

use super::*;

const README: &str = concat!(
    "---\n",
    "schema_version: 1\n",
    "project:\n",
    "  name: Pushed From Files\n",
    "  category: Productivity\n",
    "  tags: [web]\n",
    "---\n",
    "The description players read.\n",
);

fn task(title: &str, judges: &str) -> String {
    format!(
        concat!(
            "---\n",
            "title: {title}\n",
            "{judges}",
            "test_template:\n",
            "  kind: shell\n",
            "  placeholders:\n",
            "    - name: baseDir\n",
            "      description: auto\n",
            "---\n",
            "## Verify something\n",
            "\n",
            "```js fixtures\n",
            "({{ baseDir: \".\" }})\n",
            "```\n",
            "\n",
            "```sh command\n",
            "test -d {{baseDir}} && echo ok\n",
            "```\n",
            "\n",
            "```js validation\n",
            "result.trim() === 'ok'\n",
            "```\n",
        ),
        title = title,
        judges = judges,
    )
}

fn request(files: &[(&str, String)], dry_run: bool) -> PushProjectRequest {
    PushProjectRequest {
        slug: "pushed-files".into(),
        files: files
            .iter()
            .map(|(p, s)| (p.to_string(), s.clone()))
            .collect::<BTreeMap<_, _>>(),
        dry_run,
        assume_judges: Vec::new(),
    }
}

async fn push(
    state: &AppState,
    admin_id: Uuid,
    req: PushProjectRequest,
) -> Result<PushProjectResponse, ExportImportError> {
    push_project(
        AdminUser { id: admin_id },
        axum::extract::State(state.clone()),
        Json(req),
    )
    .await
    .map(|Json(body)| body)
}

async fn project_count(state: &AppState) -> u64 {
    projects::Entity::find().count(&state.db).await.unwrap()
}

#[tokio::test]
async fn a_dry_run_checks_the_files_and_writes_nothing() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let files = [
        ("readme.md", README.to_string()),
        ("tasks/0.first.md", task("First", "")),
        ("tasks/1.second.md", task("Second", "")),
    ];

    let dry = push(&state, admin.id, request(&files, true))
        .await
        .expect("dry run");
    assert!(dry.dry_run);
    assert!(
        dry.created,
        "nothing answers to the slug yet: a push would create it"
    );
    assert_eq!(dry.project_id, None);
    assert_eq!(
        (dry.slug.as_str(), dry.name.as_str(), dry.tasks),
        ("pushed-files", "Pushed From Files", 2)
    );
    assert_eq!(project_count(&state).await, 0, "a dry run writes nothing");
}

#[tokio::test]
async fn a_push_creates_the_project_and_the_next_one_updates_it_in_place() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;

    let first = push(
        &state,
        admin.id,
        request(
            &[
                ("readme.md", README.to_string()),
                ("tasks/0.first.md", task("First", "")),
                ("tasks/1.second.md", task("Second", "")),
            ],
            false,
        ),
    )
    .await
    .expect("first push");
    assert!(first.created);
    assert_eq!((first.tasks, first.tasks_inserted), (2, 2));
    let id = first.project_id.expect("a real push names the project");

    let project = projects::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .unwrap()
        .expect("exists");
    assert_eq!(project.slug.as_deref(), Some("pushed-files"));
    assert_eq!(project.name, "Pushed From Files");
    assert_eq!(project.description, "The description players read.");
    assert!(
        !project.public,
        "a definition that does not say `public: true` arrives private"
    );

    // The same slug again: task 0 retitled, task 1 gone, task 2 new.
    let dry = push(
        &state,
        admin.id,
        request(
            &[
                ("readme.md", README.to_string()),
                ("tasks/0.first.md", task("First", "")),
            ],
            true,
        ),
    )
    .await
    .expect("dry run over an existing project");
    assert!(!dry.created, "the slug is taken: a push would update");

    let second = push(
        &state,
        admin.id,
        request(
            &[
                ("readme.md", README.to_string()),
                ("tasks/0.first.md", task("First, renamed", "")),
                ("tasks/2.third.md", task("Third", "")),
            ],
            false,
        ),
    )
    .await
    .expect("second push");
    assert!(!second.created);
    assert_eq!(second.project_id, Some(id), "updated in place, not copied");
    assert_eq!(
        (
            second.tasks_updated,
            second.tasks_inserted,
            second.tasks_deleted
        ),
        (1, 1, 1)
    );
    assert_eq!(project_count(&state).await, 1);

    let mut titles: Vec<(i32, String)> = tasks::Entity::find()
        .filter(tasks::Column::ProjectIdFk.eq(id))
        .all(&state.db)
        .await
        .unwrap()
        .into_iter()
        .map(|t| (t.ordinal, t.title))
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        [(0, "First, renamed".to_string()), (2, "Third".to_string())]
    );
}

#[tokio::test]
async fn a_file_that_does_not_parse_is_the_authors_error_and_names_the_file() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let err = push(
        &state,
        admin.id,
        request(
            &[
                ("readme.md", README.to_string()),
                ("tasks/first.md", task("No ordinal in the name", "")),
            ],
            false,
        ),
    )
    .await
    .expect_err("refused");
    assert!(matches!(err, ExportImportError::BadRequest(_)), "{err}");
    assert!(err.to_string().contains("first.md"), "{err}");
    assert_eq!(project_count(&state).await, 0);
}

#[tokio::test]
async fn a_judge_the_server_does_not_have_stops_the_push_dry_or_not() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let files = [
        ("readme.md", README.to_string()),
        (
            "tasks/0.first.md",
            task("First", "judges:\n  - slug: nobody-home\n"),
        ),
    ];
    for dry_run in [true, false] {
        let err = push(&state, admin.id, request(&files, dry_run))
            .await
            .expect_err("refused");
        assert!(matches!(err, ExportImportError::BadRequest(_)), "{err}");
        assert!(
            err.to_string().contains("nobody-home"),
            "dry_run={dry_run}: {err}"
        );
    }
    assert_eq!(project_count(&state).await, 0);
}

#[tokio::test]
async fn a_dry_run_takes_the_judges_the_same_push_would_create_as_known() {
    let state = fresh_state().await;
    let admin = seed_admin(&state).await;
    let files = [
        ("readme.md", README.to_string()),
        (
            "tasks/0.first.md",
            task("First", "judges:\n  - slug: arriving-soon\n"),
        ),
    ];

    let mut dry = request(&files, true);
    dry.assume_judges = vec!["arriving-soon".into()];
    let checked = push(&state, admin.id, dry).await.expect("dry run");
    assert!(checked.created && checked.dry_run);

    // A real push cannot take anyone's word for a judge: the row has to be
    // there to attach.
    let mut real = request(&files, false);
    real.assume_judges = vec!["arriving-soon".into()];
    let err = push(&state, admin.id, real).await.expect_err("refused");
    assert!(err.to_string().contains("only for a dry run"), "{err}");
    assert_eq!(project_count(&state).await, 0);
}
