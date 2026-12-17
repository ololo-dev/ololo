//! Pushing definitions to a server: `ololo push`, `ololo project push`,
//! `ololo judge push`, `ololo commentator push`.
//!
//! A server's content is markdown: `projects/<slug>/` folders, `judges/*.md`,
//! `commentators/*.md`. These commands read those files and hand them to the
//! server as they are; the server parses them and upserts by slug. The CLI
//! does not parse the files itself — a parser shipped in a client goes stale
//! the day the format grows a field, so what a definition means is the
//! server's to say, and a mistake in a file comes back in the server's words.
//!
//! Where a push goes is the profile's business: the server and the token are
//! the ones `ololo login` stored for `--profile` (or `$OLOLO_PROFILE`), so
//! `ololo --profile staging push` and `ololo --profile prod push` send the
//! same folder to two servers. Pushing is an administrator's act on each.

mod definitions;
mod project;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::ui;

pub use definitions::{DefKind, run_definitions_push};
pub use project::run_project_push;

/// The server takes up to 4 MiB a request; stop short of it with a message
/// that names what is too big, rather than let the upload fail with a bare
/// status.
const MAX_BYTES: usize = 3 * 1024 * 1024;

/// Why a push was not taken.
#[derive(Debug, PartialEq)]
enum Refused {
    /// The server said no to this one thing — a file it could not read, a
    /// judge it does not know. The next item may still go through.
    Item(String),
    /// Nothing will get through: no login, no rights, a server without the
    /// endpoint, no network. Going on would repeat the same line per item.
    Stop(String),
}

/// How to log in for a profile, as a command to copy.
fn login_command(profile: &str) -> String {
    if profile == "default" {
        "ololo login".to_string()
    } else {
        format!("ololo --profile {profile} login")
    }
}

/// Where a push goes: a profile's server and the token stored for it.
struct Target {
    server: String,
    profile: String,
    token: String,
    http: reqwest::Client,
}

impl Target {
    fn open(profile: &str) -> Result<Self> {
        let cfg = Config::load(profile).ok_or_else(|| {
            anyhow!(
                "profile '{profile}' has no login; run '{} --server <url>' first",
                login_command(profile)
            )
        })?;
        Ok(Self {
            server: cfg.server_url.trim_end_matches('/').to_string(),
            profile: profile.to_string(),
            token: cfg.token,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        })
    }

    /// Say where this push goes before anything is sent.
    fn announce(&self, dry_run: bool) {
        ui::step(format!(
            "{} {} (profile {})",
            if dry_run {
                "checking against"
            } else {
                "pushing to"
            },
            self.server,
            self.profile
        ));
        if dry_run {
            ui::hint("dry run: the server reads the files and changes nothing");
        }
    }

    /// POST `body` to an admin push endpoint. `things` is what is being
    /// pushed, in the plural, for the messages that are about the server
    /// rather than about a file.
    async fn post<B: Serialize + ?Sized, R: DeserializeOwned>(
        &self,
        path: &str,
        things: &str,
        body: &B,
    ) -> Result<R, Refused> {
        let resp = self
            .http
            .post(format!("{}{path}", self.server))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(|e| Refused::Stop(format!("cannot reach {}: {e}", self.server)))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(refusal(
                status.as_u16(),
                &text,
                things,
                &self.server,
                &self.profile,
            ));
        }
        serde_json::from_str(&text)
            .map_err(|e| Refused::Stop(format!("unexpected answer from {}: {e}", self.server)))
    }
}

/// What a refusal means, in words the author can act on.
fn refusal(status: u16, body: &str, things: &str, server: &str, profile: &str) -> Refused {
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("detail")
                .or_else(|| v.get("error"))
                .and_then(|d| d.as_str())
                .map(str::to_string)
        });
    match status {
        400 | 422 => Refused::Item(
            detail.unwrap_or_else(|| "the server could not read the definition".to_string()),
        ),
        401 => Refused::Stop(format!(
            "your login on {server} is not accepted - run '{}' again",
            login_command(profile)
        )),
        403 => Refused::Stop(format!(
            "pushing {things} needs an administrator's account on {server}"
        )),
        // No such route: 404, or 405 where the path falls into an `/:id`
        // route that takes no POST. Either the server is older than this
        // command, or its edition has no such thing (commentators).
        404 | 405 => Refused::Stop(format!(
            "{server} does not take pushes of {things} - it runs a version older than this command, or one without {things}"
        )),
        413 => Refused::Item("larger than the server accepts".to_string()),
        _ => Refused::Item(format!(
            "the server answered {status}{}",
            detail.map(|d| format!(" ({d})")).unwrap_or_default()
        )),
    }
}

/// Read a definition file as text, naming it by `label` when it cannot be.
fn read_text(path: &Path, label: &str) -> Result<String> {
    use anyhow::Context;
    let bytes = std::fs::read(path).with_context(|| format!("{label}: cannot read"))?;
    String::from_utf8(bytes).map_err(|_| anyhow!("{label}: not UTF-8 text"))
}

/// `n thing` / `n things`.
fn count(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

/// The project folders directly inside a `projects/` folder, by name. A
/// subfolder without `readme.md` is not a project; it is named and left.
fn project_folders(projects_dir: &Path) -> Result<Vec<PathBuf>> {
    use anyhow::Context;
    let entries = std::fs::read_dir(projects_dir)
        .with_context(|| format!("{}: cannot list", projects_dir.display()))?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| n.starts_with('.'));
        if hidden || !path.is_dir() {
            continue;
        }
        if path.join("readme.md").is_file() {
            dirs.push(path);
        } else {
            ui::warn(format!(
                "{}: no readme.md - not a project, skipped",
                path.display()
            ));
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Keep the folders `only` names, or say which name matches nothing.
fn select_only(dirs: Vec<PathBuf>, only: &[String], projects_dir: &Path) -> Result<Vec<PathBuf>> {
    if only.is_empty() {
        return Ok(dirs);
    }
    let name = |p: &PathBuf| {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string()
    };
    if let Some(missing) = only.iter().find(|o| !dirs.iter().any(|d| name(d) == **o)) {
        bail!("no project '{missing}' in {}", projects_dir.display());
    }
    Ok(dirs
        .into_iter()
        .filter(|d| only.contains(&name(d)))
        .collect())
}

/// What `ololo push` was asked to leave out or narrow down to.
pub struct PushOptions {
    pub only: Vec<String>,
    pub skip_judges: bool,
    pub skip_commentators: bool,
    pub dry_run: bool,
}

/// `ololo push [dir]` — everything a content folder holds, in the order the
/// server needs it: judges first (a project is refused for naming a judge the
/// server does not know), then commentators, then projects with campaign
/// parents after their parts.
pub async fn run_push(profile: &str, root: Option<PathBuf>, opts: PushOptions) -> Result<()> {
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let folder = |name: &str| Some(root.join(name)).filter(|p| p.is_dir());
    let judges_dir = folder("judges").filter(|_| !opts.skip_judges);
    let commentators_dir = folder("commentators").filter(|_| !opts.skip_commentators);
    let projects_dir = folder("projects");
    if judges_dir.is_none() && commentators_dir.is_none() && projects_dir.is_none() {
        bail!(
            "{}: nothing to push here - a content folder holds judges/, commentators/ and projects/",
            root.display()
        );
    }
    if !opts.only.is_empty() && projects_dir.is_none() {
        bail!(
            "{}: --only names a project, and there is no projects/ here",
            root.display()
        );
    }

    // Read everything before sending anything: a file that cannot be read
    // should not leave half the folder pushed.
    let judges = judges_dir
        .map(|dir| definitions::collect(DefKind::Judge, &[dir]))
        .transpose()?;
    let commentators = commentators_dir
        .map(|dir| definitions::collect(DefKind::Commentator, &[dir]))
        .transpose()?;
    let projects = match &projects_dir {
        Some(dir) => {
            let dirs = select_only(project_folders(dir)?, &opts.only, dir)?;
            project::collect_all(&dirs)?
        }
        None => Vec::new(),
    };

    let target = Target::open(profile)?;
    target.announce(opts.dry_run);

    let mut refused = 0usize;
    let mut stop = |r: Refused, what: &str| -> Result<()> {
        match r {
            Refused::Item(why) => {
                ui::error(format!("{what}: {why}"));
                refused += 1;
                Ok(())
            }
            Refused::Stop(why) => bail!("{why}"),
        }
    };

    // On a dry run the judges are not written, so the projects' check has to
    // be told which judges this push would have brought.
    let mut arriving_judges = Vec::new();
    if let Some(files) = &judges {
        match definitions::push(&target, DefKind::Judge, files, opts.dry_run).await {
            Ok(pushed) => {
                if opts.dry_run {
                    arriving_judges = pushed.created_slugs();
                }
                definitions::report(DefKind::Judge, &pushed);
            }
            Err(r) => stop(r, "judges")?,
        }
    }
    if let Some(files) = &commentators {
        match definitions::push(&target, DefKind::Commentator, files, opts.dry_run).await {
            Ok(pushed) => definitions::report(DefKind::Commentator, &pushed),
            Err(r) => stop(r, "commentators")?,
        }
    }
    for files in &projects {
        match project::push(&target, files, opts.dry_run, &arriving_judges).await {
            Ok(pushed) => ui::success(project::describe(&pushed)),
            Err(r) => stop(r, &files.slug)?,
        }
    }

    if refused > 0 {
        bail!(
            "{refused} refused (named above) - {}",
            if opts.dry_run {
                "a push would send the rest"
            } else {
                "the rest went through"
            }
        );
    }
    ui::success(if opts.dry_run {
        "everything reads fine".to_string()
    } else {
        format!("done: {}", target.server)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = "https://ololo.example";

    fn item(r: Refused) -> String {
        match r {
            Refused::Item(why) => why,
            Refused::Stop(why) => panic!("expected an item refusal, got a stop: {why}"),
        }
    }

    fn halt(r: Refused) -> String {
        match r {
            Refused::Stop(why) => why,
            Refused::Item(why) => panic!("expected a stop, got an item refusal: {why}"),
        }
    }

    #[test]
    fn a_file_the_server_cannot_read_is_one_items_trouble() {
        let bad =
            r#"{"error":"bad_request","detail":"0.first.md frontmatter: missing field `title`"}"#;
        assert_eq!(
            item(refusal(400, bad, "projects", SERVER, "default")),
            "0.first.md frontmatter: missing field `title`"
        );
        assert!(
            item(refusal(
                500,
                r#"{"error":"database_error"}"#,
                "projects",
                SERVER,
                "default"
            ))
            .contains("500 (database_error)")
        );
    }

    #[test]
    fn a_refusal_of_the_whole_push_stops_it_and_says_what_to_do() {
        assert!(halt(refusal(401, "", "projects", SERVER, "default")).contains("'ololo login'"));
        assert!(
            halt(refusal(401, "", "projects", SERVER, "prod"))
                .contains("'ololo --profile prod login'"),
            "the login to renew is the profile's"
        );
        assert!(
            halt(refusal(
                403,
                r#"{"error":"forbidden"}"#,
                "judges",
                SERVER,
                "default"
            ))
            .contains("pushing judges needs an administrator")
        );
        assert!(
            halt(refusal(
                404,
                "404 page not found",
                "judges",
                SERVER,
                "default"
            ))
            .contains("does not take pushes of judges")
        );
        assert!(
            halt(refusal(405, "", "judges", SERVER, "default")).contains("older than this command"),
            "on an older server the path lands in /judges/:id, which takes no POST"
        );
    }

    #[test]
    fn a_profile_without_a_login_names_the_command_to_get_one() {
        let name = format!("no-such-profile-{}", std::process::id());
        let err = Target::open(&name).err().expect("no login").to_string();
        assert!(
            err.contains(&format!("ololo --profile {name} login --server <url>")),
            "{err}"
        );
    }

    fn projects(root: &Path, names: &[&str]) -> PathBuf {
        let dir = root.join("projects");
        for name in names {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("readme.md"), "r").unwrap();
        }
        dir
    }

    fn names(dirs: &[PathBuf]) -> Vec<String> {
        dirs.iter()
            .map(|d| d.file_name().unwrap().to_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn project_folders_are_the_ones_with_a_readme_by_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = projects(root.path(), &["tetris", "fizzbuzz"]);
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("readme.md"), "not a project").unwrap();
        assert_eq!(
            names(&project_folders(&dir).unwrap()),
            ["fizzbuzz", "tetris"]
        );
    }

    #[test]
    fn only_narrows_to_the_named_projects_and_refuses_a_name_that_is_not_there() {
        let root = tempfile::tempdir().unwrap();
        let dir = projects(root.path(), &["a", "b", "c"]);
        let all = project_folders(&dir).unwrap();
        assert_eq!(
            names(&select_only(all.clone(), &[], &dir).unwrap()),
            ["a", "b", "c"]
        );
        let picked = select_only(all.clone(), &["c".into(), "a".into()], &dir).unwrap();
        assert_eq!(names(&picked), ["a", "c"]);
        let err = select_only(all, &["a".into(), "zebra".into()], &dir)
            .unwrap_err()
            .to_string();
        assert!(err.contains("no project 'zebra'"), "{err}");
    }

    #[test]
    fn counts_read_as_words() {
        assert_eq!(count(1, "task"), "1 task");
        assert_eq!(count(3, "task"), "3 tasks");
    }
}
