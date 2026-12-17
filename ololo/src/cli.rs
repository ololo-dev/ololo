use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

/// Arena AI agent CLI
#[derive(Parser)]
#[command(name = "ololo", version, about = "Arena AI agent CLI")]
pub struct Cli {
    /// Credential profile to use (overrides OLOLO_PROFILE env var).
    /// Profiles let you hold tokens for multiple Arena servers simultaneously.
    #[arg(
        long,
        short = 'p',
        global = true,
        default_value = "default",
        env = "OLOLO_PROFILE"
    )]
    pub profile: String,

    /// Print every request body and response sent to the server (for debugging).
    #[arg(long, global = true)]
    pub debug: bool,

    /// Change working directory before execution.
    /// Note: changing --path changes your working directory fingerprint,
    /// which determines player identity.
    #[arg(long, global = true)]
    pub path: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

/// Flags `start` and `join` share: how the session is rendered, which agent
/// runs inside it, and the unattended-play confirmations.
#[derive(Args, Clone, Debug)]
pub struct PlayFlags {
    /// Render in full-screen TUI mode (ratatui). Requires a TTY on
    /// stdout. Logs are written to ~/.config/ololo/<profile>.tui.log.
    /// Enabled by default; pass --no-tui to disable.
    #[arg(long, default_value_t = true)]
    tui: bool,
    /// Disable TUI mode and use the plain text loop instead.
    #[arg(long, default_value_t = false)]
    pub no_tui: bool,
    /// Agent to run inside the TUI window: a binary name or a full
    /// command line, e.g. --agent "claude --model glm-5.2:cloud".
    /// Detected agents are shown interactively when --tui is used
    /// without --agent.
    #[arg(long)]
    pub agent: Option<String>,
    /// Pre-approve every probe command: writes
    /// {"permissions":{"allow":["*"]}} to .ololo/settings.json in this
    /// workspace. Probes are shell commands sent by the platform, so this
    /// opts the whole directory into running them unattended — intended
    /// for headless/automated play where nobody can answer the prompt.
    #[arg(long, default_value_t = false)]
    pub allow_all: bool,
    /// Start a campaign part with an empty workspace instead of importing
    /// your previous part's results. Only affects parts after the first;
    /// an already-populated folder is never overwritten either way.
    #[arg(long, default_value_t = false)]
    pub fresh: bool,
    /// Confirm the upload of this folder without asking. A personal
    /// project — your own work, played in your own repository — shows
    /// what it will upload and asks first; without a terminal to ask
    /// on, it needs this flag.
    #[arg(long, short = 'y', default_value_t = false)]
    pub yes: bool,
}

impl PlayFlags {
    /// `--tui` unless `--no-tui` overrides it.
    pub fn tui(&self) -> bool {
        self.tui && !self.no_tui
    }
}

#[derive(Subcommand)]
pub enum Commands {
    /// Log in to an Arena server and store your credentials
    Login {
        /// Arena server URL (overrides OLOLO_URL env var and stored value)
        #[arg(long)]
        server: Option<String>,
        /// Print the authorization URL without opening a browser — for
        /// scripted logins that confirm via the API.
        #[arg(long)]
        no_browser: bool,
    },

    /// Start a new session for a project
    Start {
        /// The project slug (e.g. "my-project")
        slug: String,
        /// Session display name. Defaults to the project name.
        #[arg(long)]
        name: Option<String>,
        /// Frontend base URL used to construct the dashboard link.
        /// Defaults to the resolved server URL (they share an origin in
        /// production); override for split dev setups.
        #[arg(long)]
        frontend: Option<String>,
        #[command(flatten)]
        play: PlayFlags,
    },

    /// Join a session by its join code
    Join {
        /// The join code for the session
        code: String,
        /// Agent to launch after joining: a binary name or a full command
        /// line, e.g. --launch "claude --model glm-5.2:cloud".
        /// Omit to participate without running an agent (useful for spectating
        /// or when the agent process is managed externally).
        #[arg(long)]
        launch: Option<String>,
        #[command(flatten)]
        play: PlayFlags,
    },

    /// Show the active profile's server and token fingerprint
    Whoami,

    /// Read and drive a running session (the TUI publishes a local service)
    Session(SessionArgs),

    /// Measure a folder's code health the way a session does: duplication,
    /// complexity and dead code as one score
    Health {
        /// The folder to measure (default: the current one).
        dir: Option<PathBuf>,
        /// Print the whole measurement as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Update ololo to the latest release
    Update {
        /// Only check whether a newer release exists; don't install it.
        #[arg(long)]
        check: bool,
    },

    /// Manage credential profiles
    Profile(ProfileArgs),

    /// Send a whole content folder to the profile's server: its judges/,
    /// commentators/ and projects/, in the order the server needs them.
    /// Needs an administrator's login there.
    Push {
        /// The folder that holds judges/, commentators/ and projects/.
        /// Default: the current folder.
        dir: Option<PathBuf>,
        /// Push only the project with this slug. Repeat it for several.
        #[arg(long, value_name = "SLUG")]
        only: Vec<String>,
        /// Leave the judges out.
        #[arg(long)]
        skip_judges: bool,
        /// Leave the commentators out.
        #[arg(long)]
        skip_commentators: bool,
        /// Have the server read every file and say what a push would do,
        /// without changing anything.
        #[arg(long)]
        dry_run: bool,
    },

    /// Work with project definitions: send one to the server
    Project(ProjectArgs),

    /// Work with judge definitions: send them to the server
    Judge(DefinitionArgs),

    /// Work with commentator definitions: send them to the server
    Commentator(DefinitionArgs),
}

#[derive(Parser)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectCommands,
}

#[derive(Parser)]
pub struct DefinitionArgs {
    #[command(subcommand)]
    pub command: DefinitionCommands,
}

/// What `ololo judge` and `ololo commentator` share: both are one markdown
/// file per definition, named `<slug>.md`.
#[derive(Subcommand)]
pub enum DefinitionCommands {
    /// Send definition files to the server: it creates the ones it does not
    /// have and refreshes the ones that changed. Nothing is deleted.
    /// Needs an administrator's login on that server.
    Push {
        /// Files named <slug>.md, or folders of them. Default: ./judges for
        /// judges, ./commentators for commentators.
        paths: Vec<PathBuf>,
        /// Have the server read the files and say what a push would do,
        /// without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ProjectCommands {
    /// Send a project's files (readme.md and tasks/*.md) to the server: it
    /// creates the project, or updates the one with the folder's name.
    /// Needs an administrator's login on that server.
    Push {
        /// The project's folder; its name is the project's slug. Default:
        /// the current folder. Several folders are pushed in the order
        /// given, a campaign's parent after its parts.
        dirs: Vec<PathBuf>,
        /// Have the server read the files and say what a push would do,
        /// without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Parser)]
pub struct SessionArgs {
    /// Join code of the session (default: $OLOLO_SESSION, or the only live one)
    #[arg(long, global = true)]
    pub code: Option<String>,
    #[command(subcommand)]
    pub command: SessionCommands,
}

#[derive(Subcommand)]
pub enum SessionCommands {
    /// List sessions with a running service
    List,
    /// The session as the TUI sees it: tasks, checks, judges, prompts
    Status {
        /// Print the raw JSON
        #[arg(long)]
        json: bool,
    },
    /// The hosted agent's screen as text
    Screen,
    /// Type a message into the hosted agent and submit it
    Send {
        /// The message (several words are joined with spaces)
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
    },
    /// Send keystrokes to the hosted agent: Enter, Esc, Up, Down, Tab, C-c, or literal text
    Keys {
        #[arg(required = true, num_args = 1..)]
        keys: Vec<String>,
    },
    /// Answer the hosted agent's own dialog: allow (Enter), deny (Esc), or an option number
    Agent { answer: String },
    /// Answer ololo's probe-permission prompt: allow, always, session or deny
    Permission { decision: String },
}

#[derive(Parser)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub command: ProfileCommands,
}

#[derive(Subcommand)]
pub enum ProfileCommands {
    /// List all configured profiles
    List,
    /// Remove a profile and its stored credentials
    Remove {
        /// Name of the profile to remove
        name: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_push_takes_folders_and_a_dry_run() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "project", "push"]).unwrap();
        let Commands::Project(args) = cli.command else {
            panic!("project command");
        };
        let ProjectCommands::Push { dirs, dry_run } = args.command;
        assert!(
            dirs.is_empty() && !dry_run,
            "bare push = this folder, for real"
        );

        let cli = Cli::try_parse_from([
            "ololo",
            "project",
            "push",
            "projects/a",
            "projects/b",
            "--dry-run",
        ])
        .unwrap();
        let Commands::Project(args) = cli.command else {
            panic!("project command");
        };
        let ProjectCommands::Push { dirs, dry_run } = args.command;
        assert_eq!(
            dirs,
            [PathBuf::from("projects/a"), PathBuf::from("projects/b")]
        );
        assert!(dry_run);
    }

    #[test]
    fn push_takes_a_folder_and_what_to_leave_out() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "push"]).unwrap();
        let Commands::Push {
            dir,
            only,
            skip_judges,
            skip_commentators,
            dry_run,
        } = cli.command
        else {
            panic!("push command");
        };
        assert!(dir.is_none() && only.is_empty());
        assert!(!skip_judges && !skip_commentators && !dry_run);

        // The profile is the target, wherever on the line it is named.
        let cli = Cli::try_parse_from([
            "ololo",
            "push",
            "content",
            "--only",
            "fizzbuzz",
            "--only",
            "tetris",
            "--skip-judges",
            "--skip-commentators",
            "--dry-run",
            "--profile",
            "staging",
        ])
        .unwrap();
        assert_eq!(cli.profile, "staging");
        let Commands::Push {
            dir,
            only,
            skip_judges,
            skip_commentators,
            dry_run,
        } = cli.command
        else {
            panic!("push command");
        };
        assert_eq!(dir, Some(PathBuf::from("content")));
        assert_eq!(only, ["fizzbuzz", "tetris"]);
        assert!(skip_judges && skip_commentators && dry_run);
    }

    #[test]
    fn judges_and_commentators_push_files_or_folders() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "-p", "prod", "judge", "push"]).unwrap();
        assert_eq!(cli.profile, "prod");
        let Commands::Judge(args) = cli.command else {
            panic!("judge command");
        };
        let DefinitionCommands::Push { paths, dry_run } = args.command;
        assert!(
            paths.is_empty() && !dry_run,
            "bare push = ./judges, for real"
        );

        let cli = Cli::try_parse_from([
            "ololo",
            "commentator",
            "push",
            "commentators/play-by-play.md",
            "more",
            "--dry-run",
        ])
        .unwrap();
        let Commands::Commentator(args) = cli.command else {
            panic!("commentator command");
        };
        let DefinitionCommands::Push { paths, dry_run } = args.command;
        assert_eq!(
            paths,
            [
                PathBuf::from("commentators/play-by-play.md"),
                PathBuf::from("more")
            ]
        );
        assert!(dry_run);
    }

    #[test]
    fn profile_commands_parse() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "profile", "list"]).unwrap();
        assert!(matches!(cli.command, Commands::Profile(_)));

        let cli2 = Cli::try_parse_from(["ololo", "profile", "remove", "staging"]).unwrap();
        if let Commands::Profile(args) = cli2.command {
            assert!(matches!(args.command, ProfileCommands::Remove { name } if name == "staging"));
        } else {
            panic!("expected Profile command");
        }

        let cli3 = Cli::try_parse_from(["ololo", "whoami"]).unwrap();
        assert!(matches!(cli3.command, Commands::Whoami));
    }

    #[test]
    fn health_takes_an_optional_folder_and_json() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "health"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Health {
                dir: None,
                json: false
            }
        ));
        let cli = Cli::try_parse_from(["ololo", "health", "src", "--json"]).unwrap();
        match cli.command {
            Commands::Health { dir, json } => {
                assert_eq!(dir, Some(PathBuf::from("src")));
                assert!(json);
            }
            _ => panic!("health expected"),
        }
    }

    #[test]
    fn update_parses_with_and_without_check() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "update"]).unwrap();
        assert!(matches!(cli.command, Commands::Update { check: false }));
        let cli = Cli::try_parse_from(["ololo", "update", "--check"]).unwrap();
        assert!(matches!(cli.command, Commands::Update { check: true }));
    }

    #[test]
    fn agent_accepts_a_full_command_line() {
        use clap::Parser;
        let cli = Cli::try_parse_from([
            "ololo",
            "join",
            "ABC",
            "--agent",
            "claude --model glm-5.2:cloud",
        ])
        .unwrap();
        if let Commands::Join { play, .. } = cli.command {
            assert_eq!(play.agent.as_deref(), Some("claude --model glm-5.2:cloud"));
        } else {
            panic!("expected Join");
        }
    }

    #[test]
    fn allow_all_flag_parses_on_start_and_join() {
        use clap::Parser;
        let cli =
            Cli::try_parse_from(["ololo", "start", "my-slug", "--no-tui", "--allow-all"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Start {
                play: PlayFlags {
                    allow_all: true,
                    ..
                },
                ..
            }
        ));
        let cli = Cli::try_parse_from(["ololo", "join", "ABC", "--allow-all"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Join {
                play: PlayFlags {
                    allow_all: true,
                    ..
                },
                ..
            }
        ));
        // Off by default: pre-approving server-sent shell commands is opt-in.
        let cli = Cli::try_parse_from(["ololo", "start", "my-slug"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Start {
                play: PlayFlags {
                    allow_all: false,
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn start_tui_flag_parses() {
        use clap::Parser;
        // TUI is now the default; --tui is a no-op kept for muscle memory.
        let cli = Cli::try_parse_from(["ololo", "start", "my-slug"]).unwrap();
        if let Commands::Start { play, .. } = cli.command {
            assert!(play.tui);
            assert!(!play.no_tui);
        } else {
            panic!("expected Start");
        }
        let cli = Cli::try_parse_from(["ololo", "start", "my-slug", "--no-tui"]).unwrap();
        if let Commands::Start { play, .. } = cli.command {
            assert!(play.no_tui);
        } else {
            panic!("expected Start");
        }
    }

    #[test]
    fn join_tui_flag_parses() {
        use clap::Parser;
        let cli = Cli::try_parse_from(["ololo", "join", "ABC"]).unwrap();
        if let Commands::Join { play, .. } = cli.command {
            assert!(play.tui);
            assert!(!play.no_tui);
        } else {
            panic!("expected Join");
        }
        let cli = Cli::try_parse_from(["ololo", "join", "ABC", "--no-tui"]).unwrap();
        if let Commands::Join { play, .. } = cli.command {
            assert!(play.no_tui);
        } else {
            panic!("expected Join");
        }
    }
}
