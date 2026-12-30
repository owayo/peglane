use std::{fs, path::PathBuf};

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand, error::ErrorKind};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "peglane",
    version,
    about = "Coordinate work across your computers"
)]
struct Cli {
    /// Print one compact JSON object.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Task {
    /// Request ID, card ID or owner/repo#number.
    card: String,
    /// Reject the operation if the owner has changed since this generation.
    #[arg(long)]
    generation: Option<u64>,
}

#[derive(Subcommand)]
enum Command {
    /// Show the daemon, peers and current session.
    Status,
    /// List computers registered on this PC, including offline ones.
    Peers,
    /// Stop waiting for an offline computer. Its claims and history stay on the board.
    ForgetPeer {
        /// Exact node_id from peglane peers.
        node_id: String,
    },
    /// List active card summaries. Use --column done for completed cards.
    Board {
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        column: Option<String>,
        #[arg(long)]
        mine: bool,
        #[arg(long)]
        to_me: bool,
        /// Cards per page (1 to 100, default 50).
        #[arg(long)]
        limit: Option<u64>,
        /// Pass the previous page's next_after value.
        #[arg(long)]
        after: Option<String>,
    },
    /// Show a card, thread and attachments.
    Show { card: String },
    /// Request exclusive ownership of a card.
    Claim {
        card: String,
        /// Continue interrupted work from the same folder.
        #[arg(long)]
        resume: bool,
        /// The user explicitly confirmed the existing self-assignment or branch.
        #[arg(long, conflicts_with = "resume")]
        confirmed: bool,
        /// Previously fetched GitHub state as a JSON object.
        #[arg(long, value_name = "JSON", value_parser = parse_json)]
        github_state: Option<Value>,
    },
    /// Check that this session still owns the card.
    Verify(Task),
    /// Check a shared PR, exchange progress or confirm this session's own yield.
    Coordinate {
        /// PR ID (owner/repo#number), not an individual Issue.
        card: String,
        /// Observation token from the latest coordination response.
        #[arg(long, conflicts_with = "agree")]
        token: Option<String>,
        /// Structured progress and proposed division of work.
        #[arg(long, requires = "token", value_parser = parse_json)]
        report: Option<Value>,
        /// A short question or reply. Cannot grant permission.
        #[arg(long, requires = "token")]
        message: Option<String>,
        /// Confirm the exact agreement as the stopped session.
        #[arg(long)]
        agree: Option<String>,
    },
    /// Give up this session's claim.
    Release {
        #[command(flatten)]
        task: Task,
        #[arg(long)]
        reason: Option<String>,
        /// Mark a closed Issue or merged PR done after checking its GitHub state.
        #[arg(long, requires = "generation")]
        completed: bool,
        /// Current GitHub state for the claimed Issue or PR, verified by the caller.
        #[arg(long, requires = "completed", value_name = "JSON", value_parser = parse_json)]
        github_state: Option<Value>,
    },
    /// Post a note, link a PR, change status or edit a request.
    Update {
        #[command(flatten)]
        task: Task,
        #[arg(long)]
        pr: Option<u64>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long, value_parser = destination)]
        to: Option<Value>,
    },
    /// Create a request for human approval.
    Send {
        #[arg(long)]
        title: String,
        /// Comma-separated destination, e.g. os=macos,provider=codex.
        #[arg(long, value_parser = destination)]
        to: Value,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long, value_name = "FILE")]
        attach: Vec<String>,
    },
    /// Request transfer of an owned card. The current owner remains until acceptance.
    Handoff {
        #[command(flatten)]
        task: Task,
        #[arg(long, value_parser = destination)]
        to: Value,
        #[arg(long)]
        note_file: PathBuf,
    },
    /// Add a local file to a card.
    #[command(alias = "attachment-add")]
    Attach {
        #[command(flatten)]
        task: Task,
        path: String,
    },
    /// Save one attachment to a new local file.
    #[command(alias = "attachment-save")]
    Save {
        card: String,
        hash: String,
        path: String,
    },
    /// Bundle unpushed commits for handoff.
    AttachGit {
        #[command(flatten)]
        task: Task,
        #[arg(long)]
        range: Option<String>,
    },
    /// Verify and fetch a handoff bundle into a dedicated ref.
    FetchGit { card: String },
    /// List incoming requests and replies.
    Inbox,
    /// Register MCP and session hooks for the selected CLI or all CLIs on PATH.
    Setup {
        #[arg(value_parser = ["claude", "codex"])]
        target: Option<String>,
    },
    /// Read one hook event from stdin.
    Hook {
        #[arg(value_parser = ["SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"])]
        event: String,
        #[arg(long, value_parser = ["claude-code", "codex"])]
        provider: Option<String>,
    },
    /// Serve MCP over standard input and output.
    Mcp,
    /// Run the local background service.
    Daemon,
    /// Used by Windows Setup after starting the scheduled task.
    #[cfg(windows)]
    #[command(hide = true)]
    CheckDaemon {
        #[arg(long)]
        wait: bool,
    },
}

fn parse_json(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(text)
}

fn destination(text: &str) -> Result<Value, String> {
    let mut out = json!({});
    if text == "any" {
        return Ok(out);
    }
    for pair in text.split(',') {
        let (key, value) = pair
            .split_once('=')
            .ok_or("expected os=, node= or provider=")?;
        let (key, value) = (key.trim(), value.trim());
        if !matches!(key, "os" | "node" | "provider") || value.is_empty() || out.get(key).is_some()
        {
            return Err(format!("invalid destination field {key:?}"));
        }
        out[key] = json!(value);
    }
    Ok(out)
}

fn read_text(path: PathBuf) -> Result<String> {
    fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
}

impl Task {
    fn params(self, mut params: Value) -> Value {
        params["card"] = json!(self.card);
        params["generation"] = json!(self.generation);
        params
    }
}

impl Command {
    fn request(self) -> Result<(&'static str, Value)> {
        let (method, mut params) = match self {
            Self::Status => ("whoami", json!({})),
            Self::Peers => ("peer_list", json!({})),
            Self::ForgetPeer { node_id } => ("forget_peer", json!({"node_id":node_id})),
            Self::Board {
                repo,
                column,
                mine,
                to_me,
                limit,
                after,
            } => (
                "board_list",
                json!({"repo":repo, "column":column, "mine":mine, "to_me":to_me,"limit":limit,"after":after}),
            ),
            Self::Show { card } => ("task_get", json!({"card":card})),
            Self::Claim {
                card,
                resume,
                confirmed,
                github_state,
            } => {
                ensure!(
                    github_state.as_ref().is_none_or(Value::is_object),
                    "expected a GitHub state object"
                );
                (
                    "task_claim",
                    json!({"card":card, "resume":resume, "confirmed":confirmed, "github_state":github_state}),
                )
            }
            Self::Verify(task) => ("task_verify", task.params(json!({}))),
            Self::Coordinate {
                card,
                token,
                report,
                message,
                agree,
            } => (
                "task_coordinate",
                json!({"card":card,"token":token,"report":report,"message":message,"agree":agree}),
            ),
            Self::Release {
                task,
                reason,
                completed,
                github_state,
            } => {
                ensure!(
                    github_state.as_ref().is_none_or(Value::is_object),
                    "expected a GitHub state object"
                );
                (
                    "task_release",
                    task.params(json!({"reason":reason, "completed":completed, "github_state":github_state})),
                )
            }
            Self::Update {
                task,
                pr,
                status,
                note,
                title,
                body_file,
                to,
            } => (
                "task_update",
                task.params(json!({
                    "pr":pr, "status":status, "note":note, "title":title, "to":to,
                    "body":body_file.map(read_text).transpose()?
                })),
            ),
            Self::Send {
                title,
                to,
                repo,
                parent,
                body_file,
                attach,
            } => (
                "request_create",
                json!({
                    "title":title, "to":to, "repo":repo, "parent":parent,
                    "body":body_file.map(read_text).transpose()?, "attach":attach
                }),
            ),
            Self::Handoff {
                task,
                to,
                note_file,
            } => (
                "task_handoff",
                task.params(json!({"to":to, "note":read_text(note_file)?})),
            ),
            Self::Inbox => ("inbox", json!({})),
            Self::Attach { task, path } => ("attachment_add", task.params(json!({"path":path}))),
            Self::Save { card, hash, path } => (
                "attachment_save",
                json!({"card":card, "hash":hash, "path":path}),
            ),
            Self::AttachGit { task, range } => ("attach_git", task.params(json!({"range":range}))),
            Self::FetchGit { card } => ("fetch_git", json!({"card":card})),
            _ => unreachable!("local commands do not go through IPC"),
        };
        params.as_object_mut().unwrap().retain(|_, value| {
            !value.is_null()
                && value.as_bool() != Some(false)
                && !value.as_array().is_some_and(Vec::is_empty)
        });
        if !matches!(
            method,
            "attach_git" | "fetch_git" | "peer_list" | "forget_peer"
        ) {
            crate::mcp::prepare(method, &mut params)?;
        }
        Ok((method, params))
    }
}

fn failure(json: bool, code: i32, err: impl std::fmt::Display) -> i32 {
    if json {
        println!(
            "{}",
            json!({"ok":false, "result":"error", "reason":format!("{err:#}")})
        );
    } else {
        eprintln!("peglane: {err:#}");
    }
    code
}

fn print_reply(compact: bool, reply: Value) -> i32 {
    if compact {
        println!("{reply}");
    } else {
        println!("{reply:#}");
    }
    if reply["ok"] == true { 0 } else { 1 }
}

pub fn run() -> i32 {
    let Cli { json, command } = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            let _ = error.print();
            return 0;
        }
        Err(error) => return failure(std::env::args_os().any(|a| a == "--json"), 2, error),
    };
    match command {
        Command::Daemon => crate::daemon::run(),
        #[cfg(windows)]
        Command::CheckDaemon { wait } => crate::ipc::check_installed_daemon(wait),
        Command::Mcp => crate::mcp::run(),
        Command::Hook { event, provider } => crate::hooks::run(&event, provider.as_deref()),
        Command::Setup { target } => {
            return match crate::setup::run(target.as_deref()) {
                Ok(reply) => print_reply(json, reply),
                Err(err) => failure(json, 1, err),
            };
        }
        command => {
            let (method, params) = match command.request() {
                Ok(request) => request,
                Err(err) => return failure(json, 2, err),
            };
            return match crate::call(method, params) {
                Ok(reply) => print_reply(json, reply),
                Err(err) => failure(json, 3, err),
            };
        }
    }
    .map_or_else(|err| failure(false, 1, err), |()| 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_contract() {
        Cli::command().debug_assert();
        let peers = Cli::try_parse_from(["peglane", "peers"]).unwrap();
        assert_eq!(peers.command.request().unwrap(), ("peer_list", json!({})));
        let forget = Cli::try_parse_from(["peglane", "forget-peer", "old-pc"]).unwrap();
        assert_eq!(
            forget.command.request().unwrap(),
            ("forget_peer", json!({"node_id":"old-pc"}))
        );
        let page =
            Cli::try_parse_from(["peglane", "board", "--limit", "10", "--after", "R1"]).unwrap();
        assert_eq!(
            page.command.request().unwrap(),
            ("board_list", json!({"limit":10,"after":"R1"}))
        );
        let args = Cli::try_parse_from([
            "peglane",
            "claim",
            "org/repo#12",
            "--github-state",
            r#"{"state":"open","assignee":"none"}"#,
            "--json",
        ])
        .unwrap();
        assert!(args.json);
        assert_eq!(
            args.command.request().unwrap(),
            (
                "task_claim",
                json!({"card":"org/repo#12","github_state":{"state":"open","assignee":"none"}})
            )
        );
        let args = Cli::try_parse_from(["peglane", "--json", "release", "R1", "--generation", "2"])
            .unwrap();
        assert_eq!(
            args.command.request().unwrap(),
            ("task_release", json!({"card":"R1","generation":2}))
        );
    }

    #[test]
    fn request_accepts_multiple_files_and_multiple_destination_fields() {
        let args = Cli::try_parse_from([
            "peglane",
            "send",
            "--title",
            "ビルド",
            "--to",
            "os=macos,provider=codex",
            "--attach",
            "one",
            "--attach",
            "two",
        ])
        .unwrap();
        let (method, params) = args.command.request().unwrap();
        assert_eq!(method, "request_create");
        assert_eq!(params["to"], json!({"os":"macos","provider":"codex"}));
        assert_eq!(params["attach"].as_array().unwrap().len(), 2);
        assert!(std::path::Path::new(params["attach"][0].as_str().unwrap()).is_absolute());
        assert!(destination("os=windows,os=macos").is_err());
        assert!(destination("provider=").is_err());
    }
}
