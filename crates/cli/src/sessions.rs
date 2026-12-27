//! 実行中のプロセス情報はこの PC にだけ保管し、再開時はセッション ID だけ引き継ぐ。
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
use uuid::Uuid;

use crate::launch;

const PROCESS_INTERVAL: Duration = Duration::from_secs(30);
const START_TIMEOUT: i64 = 60;

fn inspect(pids: &[Pid], kind: ProcessRefreshKind) -> Option<System> {
    // PID の再利用を見分けるため、毎回新しいスナップショットを使う。
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(ProcessesToUpdate::Some(pids), true, kind);
    Some(system)
}

/// デスクトップ専用の操作では、パイプやソケットから得た PID で実行ファイルを照合する。
pub fn is_desktop(pid: u32) -> bool {
    let pid = Pid::from_u32(pid);
    let system = inspect(
        &[pid],
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let Some(exe) = system
        .as_ref()
        .and_then(|s| s.process(pid))
        .and_then(|p| p.exe())
    else {
        return false;
    };
    let Ok(server) = std::env::current_exe() else {
        return false;
    };
    let sibling = server.with_file_name(format!("peglane-desktop{}", std::env::consts::EXE_SUFFIX));
    match (exe.canonicalize(), sibling.canonicalize()) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => false,
    }
}

fn provider(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "codex" | "codex-cli" | "codex_cli_rs" | "codex-mcp-client" | "codex app" => Some("codex"),
        "claude" | "claude-code" | "claude code" | "claude_code" => Some("claude-code"),
        _ => None,
    }
}

fn process_provider(process: &sysinfo::Process) -> Option<&'static str> {
    let name = process.name().to_string_lossy().to_ascii_lowercase();
    if !matches!(name.as_str(), "node" | "node.exe" | "bun" | "bun.exe") {
        return provider(&name);
    }
    // Inspect the script argument only, never prompts, flags or the environment.
    let script = process.cmd().get(1)?.to_string_lossy().replace('\\', "/");
    if script.ends_with("/@anthropic-ai/claude-code/cli.js") {
        Some("claude-code")
    } else if script.ends_with("/@openai/codex/bin/codex.js") {
        Some("codex")
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct Caller {
    pid: u32,
    started: u64,
    provider: &'static str,
}

impl Caller {
    fn identify(peer: u32, params: &Value, hook: bool) -> Self {
        let hint = if hook {
            params["provider"].as_str()
        } else {
            params["clientInfo"]["name"].as_str()
        };
        let mut fallback = Self {
            pid: peer,
            started: 0,
            provider: hint.and_then(provider).unwrap_or("human"),
        };
        let mut pid = Pid::from_u32(peer);
        let mut child_started = u64::MAX;
        let kind = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
        for depth in 0..32 {
            let snapshot = inspect(&[pid], kind);
            let Some(process) = snapshot.as_ref().and_then(|s| s.process(pid)) else {
                break;
            };
            if process.start_time() > child_started || process.start_time() == 0 {
                break;
            }
            child_started = process.start_time();
            // 端末のコマンドは呼び出すたびに PID が変わるため、親シェルで同じ実行を識別する。
            if depth < 2 {
                fallback.pid = pid.as_u32();
                fallback.started = child_started;
            }
            if depth != 0
                && let Some(provider) = process_provider(process)
            {
                return Self {
                    pid: pid.as_u32(),
                    started: child_started,
                    provider,
                };
            }
            let Some(parent) = process.parent() else {
                break;
            };
            if parent == pid || parent.as_u32() <= 1 {
                break;
            }
            pid = parent;
        }
        fallback
    }

    fn matches(self, holder: &Value) -> bool {
        self.started != 0
            && holder["pid"] == self.pid
            && holder["started"] == self.started
            && holder["provider"] == self.provider
    }
}

#[derive(Default)]
pub struct Sessions {
    live: BTreeMap<String, Value>,
    pending_worktrees: BTreeMap<String, Uuid>,
    checked: Option<Instant>,
}

fn new_holder(settings: &Value, provider: &str) -> Value {
    let run_id = Uuid::new_v4().to_string();
    json!({
        "node": settings["name"], "node_id": settings["node_id"], "os": settings["os"],
        "provider": provider, "run_id": run_id, "session": run_id,
        "state": "starting", "since": Utc::now().to_rfc3339(),
        "account": settings["accounts"][provider], "branch":"", "cwd":""
    })
}

#[derive(Default)]
pub struct Worktree {
    pub repo: Option<String>,
    pub branch: String,
}

impl Worktree {
    pub fn read(cwd: &Path) -> Self {
        Self {
            repo: launch::origin(cwd),
            branch: launch::git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
                .unwrap_or_default(),
        }
    }

    fn apply(self, holder: &mut Value) {
        holder["repo"] = json!(self.repo);
        holder["branch"] = Value::String(self.branch);
    }
}

pub fn reservation(settings: &Value, provider: &str, cwd: &Path) -> Value {
    let worktree = Worktree::read(cwd);
    let mut holder = new_holder(settings, provider);
    holder["cwd"] = json!(cwd);
    worktree.apply(&mut holder);
    holder
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

impl Sessions {
    pub fn resolve(
        &mut self,
        peer: u32,
        settings: &Value,
        params: &Value,
        hook: bool,
    ) -> (Value, Option<Uuid>) {
        let mut actor = self.bind(Caller::identify(peer, params, hook), settings, params, hook);
        let request = self.request_worktree(&mut actor, params, hook);
        (actor, request)
    }

    fn request_worktree(&mut self, actor: &mut Value, params: &Value, hook: bool) -> Option<Uuid> {
        let cwd = nonempty(&params["cwd"])?;
        let run = actor["run_id"].as_str()?;
        let live = self.live.get_mut(run)?;
        if live["cwd"] != cwd {
            // Do not display the previous folder's branch while Git is running.
            live["cwd"] = json!(cwd);
            Worktree::default().apply(live);
        } else if !hook || params["event"] != "Stop" {
            return None;
        }
        // Two consecutive Stop hooks may inspect different branches in the same cwd.
        let request = Uuid::new_v4();
        self.pending_worktrees.insert(run.to_owned(), request);
        *actor = live.clone();
        Some(request)
    }

    pub fn finish_worktree(
        &mut self,
        actor: &Value,
        request: Uuid,
        worktree: Worktree,
    ) -> Option<Value> {
        let run = actor["run_id"].as_str()?;
        let live = self.live.get_mut(run)?;
        if live["cwd"] != actor["cwd"] {
            return None;
        }
        if self.pending_worktrees.get(run) == Some(&request) {
            self.pending_worktrees.remove(run);
            worktree.apply(live);
        }
        (live["session"] == actor["session"]).then(|| live.clone())
    }

    fn occupied(&mut self, caller: Caller, id: &str, run: Option<&str>) -> bool {
        let Some((key, holder)) = self.live.iter().find(|(_, h)| {
            h["session"] == id && h["provider"] == caller.provider && !caller.matches(h)
        }) else {
            return false;
        };
        if holder["state"] == "starting" {
            return run != Some(key.as_str());
        }
        // 次の定期確認より先に再開する場合も元のプロセスを再確認する。確認不能なら占有を保つ。
        if let Some(pid) = pid(holder)
            && inspect(&[pid], ProcessRefreshKind::nothing()).is_none_or(|s| alive(&s, holder))
        {
            return true;
        }
        self.remove(&key.clone());
        false
    }

    fn bind(&mut self, caller: Caller, settings: &Value, params: &Value, hook: bool) -> Value {
        let event = if hook { params["event"].as_str() } else { None };
        let is_codex = caller.provider == "codex";
        let thread = is_codex.then(|| nonempty(&params["thread_id"])).flatten();
        let session = if hook {
            nonempty(&params["session_id"]).or(thread)
        } else {
            thread
        };
        let run = nonempty(&params["run_id"]);
        if session.is_some_and(|id| self.occupied(caller, id, run)) {
            let mut rejected = new_holder(settings, caller.provider);
            rejected["state"] = json!("interrupted");
            rejected["session_conflict"] = json!(true);
            return rejected;
        }
        let reservation = run
            .and_then(|id| self.live.get(id))
            .filter(|h| h["state"] == "starting" && h["provider"] == caller.provider);
        let mut existing = self.live.values().filter(|h| caller.matches(h));
        let current = session.and_then(|id| existing.clone().find(|h| h["session"] == id));
        let mut holder = reservation
            .or(current)
            .or_else(|| {
                existing.find(|h| {
                    // Codex can host multiple conversations in one process.
                    // A hook's session_id identifies one even without thread_id.
                    !is_codex || session.is_none() || h["session"] == h["run_id"]
                })
            })
            .cloned()
            .unwrap_or_else(|| new_holder(settings, caller.provider));
        holder["node"] = settings["name"].clone();
        holder["pid"] = json!(caller.pid);
        holder["started"] = json!(caller.started);
        if let Some(id) = session {
            holder["session"] = json!(id);
        }
        if hook {
            for field in ["display_name", "subagent"] {
                if let Some(text) = nonempty(&params[field]) {
                    holder[field] = json!(text);
                }
            }
        }
        holder["state"] = match event {
            Some("SessionEnd") => json!("interrupted"),
            Some("Stop") => json!("waiting"),
            None if holder["state"] == "waiting" => json!("waiting"),
            _ => json!("active"),
        };
        let id = holder["run_id"].as_str().unwrap().to_owned();
        if holder["state"] == "interrupted" {
            self.remove(&id);
        } else {
            self.live.insert(id, holder.clone());
        }
        holder
    }

    pub fn list(&self) -> Vec<Value> {
        self.live.values().cloned().collect()
    }

    pub fn remove(&mut self, run_id: &str) {
        self.pending_worktrees.remove(run_id);
        self.live.remove(run_id);
    }

    pub fn restore_claims(store: &peglane_core::Store, node_id: &str) -> anyhow::Result<Self> {
        let mut sessions = Self::default();
        for holder in store.restorable_holders()? {
            if holder["node_id"] == node_id {
                sessions.restore(&holder);
            }
        }
        Ok(sessions)
    }

    pub fn restore(&mut self, holder: &Value) {
        if let Some(id) = nonempty(&holder["run_id"])
            && nonempty(&holder["session"]).is_some()
            && matches!(
                holder["state"].as_str(),
                Some("starting" | "active" | "waiting")
            )
        {
            self.live
                .entry(id.to_owned())
                .or_insert_with(|| holder.clone());
            self.checked = None;
        }
    }

    /// 起動待ちは毎回、実行中のプロセスは 30 秒ごとに確認する。
    pub fn refresh(&mut self) -> Vec<Value> {
        let now = Utc::now();
        let processes = self
            .checked
            .is_none_or(|last| last.elapsed() >= PROCESS_INTERVAL)
            .then(|| {
                self.checked = Some(Instant::now());
                let pids: Vec<_> = self.live.values().filter_map(pid).collect();
                if pids.is_empty() {
                    None
                } else {
                    inspect(&pids, ProcessRefreshKind::nothing())
                }
            })
            .flatten();
        let mut expired = Vec::new();
        self.live.retain(|run, holder| {
            let keep = if holder["state"] == "starting" {
                nonempty(&holder["since"])
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|t| now.timestamp() - t.timestamp() < START_TIMEOUT)
            } else if let Some(system) = &processes {
                alive(system, holder)
            } else {
                true
            };
            if !keep {
                self.pending_worktrees.remove(run);
                holder["state"] = json!("interrupted");
                expired.push(holder.clone());
            }
            keep
        });
        expired
    }
}

impl Sessions {
    pub fn iter(&self) -> impl Iterator<Item = &Value> {
        self.live.values()
    }
}

fn pid(holder: &Value) -> Option<Pid> {
    u32::try_from(holder["pid"].as_u64()?)
        .ok()
        .map(Pid::from_u32)
}

fn alive(system: &System, holder: &Value) -> bool {
    pid(holder)
        .and_then(|id| system.process(id))
        .is_some_and(|p| {
            p.start_time() != 0
                && holder["started"] == p.start_time()
                && !matches!(p.status(), ProcessStatus::Dead | ProcessStatus::Zombie)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: Caller = Caller {
        pid: 17,
        started: 100,
        provider: "codex",
    };

    #[test]
    fn restores_unfinished_runs_in_card_order() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite");
        {
            let mut store = peglane_core::Store::open(&path, "one")?;
            for (number, run, state) in [
                (5, "ended", "active"),
                (6, "ended", "waiting"),
                (4, "resumed", "active"),
                (3, "resumed", "waiting"),
                (2, "resumed", "interrupted"),
                (7, "launch", "starting"),
            ] {
                let stamp = store.stamp();
                store.append(
                    &format!("gh:org/repo#{number}"),
                    json!({"op":"claim", "base":0, "stamp":stamp, "fields":{"kind":"issue"},
                        "holder":{"node_id":"one","run_id":run,"session":"chat","state":state,"provider":"codex"}}),
                )?;
            }
            store.end_run("ended")?;
        }
        {
            let mut remote = peglane_core::Store::open(&path, "two")?;
            let stamp = remote.stamp();
            remote.append(
                "gh:org/repo#1",
                json!({"op":"claim","base":0,"stamp":stamp,
                "fields":{"kind":"issue"},"holder":{"node_id":"two","run_id":"other",
                    "session":"chat","state":"active","provider":"codex"}}),
            )?;
            remote.end_run("resumed")?;
        }
        let store = peglane_core::Store::open(&path, "one")?;
        assert!(
            store
                .restorable_holders()?
                .iter()
                .all(|h| h["node_id"] == "one" && h["run_id"] != "ended")
        );
        let sessions = Sessions::restore_claims(&store, "one")?;
        assert_eq!(sessions.live.len(), 2);
        // Ignore the interrupted card and retain the first valid holder by card ID.
        assert_eq!(sessions.live["resumed"]["state"], "waiting");
        assert_eq!(sessions.live["launch"]["state"], "starting");
        Ok(())
    }

    #[test]
    fn hooks_reuse_runs_until_exit_and_recover_conversations() {
        let mut sessions = Sessions::default();
        let settings = json!({"node_id":"local","name":"Desk","os":"windows"});
        let first = sessions.bind(AGENT, &settings, &Value::Null, false);
        assert_eq!(first["session"], first["run_id"]);
        let hook = |s: &mut Sessions, event: &str| {
            s.bind(
                AGENT,
                &settings,
                &json!({"event":event,"session_id":"chat"}),
                true,
            )
        };
        let started = hook(&mut sessions, "SessionStart");
        assert_eq!(started["run_id"], first["run_id"]);
        assert_eq!(started["session"], "chat");
        assert_eq!(
            sessions.bind(AGENT, &settings, &Value::Null, false)["run_id"],
            started["run_id"]
        );
        assert_eq!(sessions.list(), [started]);
        assert_eq!(hook(&mut sessions, "Stop")["state"], "waiting");
        assert_eq!(
            sessions.bind(AGENT, &settings, &Value::Null, false)["state"],
            "waiting"
        );
        assert_eq!(hook(&mut sessions, "UserPromptSubmit")["state"], "active");
        assert_eq!(hook(&mut sessions, "SessionEnd")["state"], "interrupted");
        assert!(sessions.list().is_empty());
        let resumed = hook(&mut sessions, "SessionStart");
        assert_ne!(resumed["run_id"], first["run_id"]);
        assert_eq!(resumed["session"], "chat");
    }

    #[test]
    fn codex_hooks_keep_sessions_in_one_process_separate_with_or_without_thread_id() {
        for with_thread_id in [false, true] {
            let mut sessions = Sessions::default();
            let provisional = sessions.bind(AGENT, &Value::Null, &Value::Null, false);
            let hook = |s: &mut Sessions, event: &str, id: &str| {
                let mut params = json!({"event": event, "session_id": id});
                if with_thread_id {
                    params["thread_id"] = json!(id);
                }
                s.bind(AGENT, &Value::Null, &params, true)
            };

            let first = hook(&mut sessions, "SessionStart", "A");
            assert_eq!(first["run_id"], provisional["run_id"]);
            assert_eq!(first["session"], "A");
            let second = hook(&mut sessions, "SessionStart", "B");
            assert_eq!(second["session"], "B");
            assert_ne!(first["run_id"], second["run_id"]);
            assert_eq!(hook(&mut sessions, "SessionStart", "A"), first);
            assert_eq!(sessions.list().len(), 2);

            let ended = hook(&mut sessions, "SessionEnd", "A");
            assert_eq!(ended["run_id"], first["run_id"]);
            assert_eq!(sessions.list(), std::slice::from_ref(&second));
            hook(&mut sessions, "SessionEnd", "A");
            assert_eq!(sessions.list(), [second]);
        }
    }

    #[test]
    fn claude_hooks_reuse_the_run_when_the_session_id_changes() {
        let mut sessions = Sessions::default();
        let caller = Caller {
            provider: "claude-code",
            ..AGENT
        };
        let mut start = |id: &str| {
            sessions.bind(
                caller,
                &Value::Null,
                &json!({"event":"SessionStart","session_id":id}),
                true,
            )
        };
        let first = start("A");
        let second = start("B");
        assert_eq!(first["run_id"], second["run_id"]);
        assert_eq!(second["session"], "B");
        assert_eq!(sessions.list(), [second]);
    }

    #[test]
    fn reservation_can_only_be_consumed_once_by_target_provider() {
        let mut sessions = Sessions::default();
        let reservation = new_holder(&Value::Null, "codex");
        sessions.restore(&reservation);
        let params = json!({"run_id":reservation["run_id"]});
        let other = Caller {
            provider: "claude-code",
            ..AGENT
        };
        assert_ne!(
            sessions.bind(other, &Value::Null, &params, false)["run_id"],
            params["run_id"]
        );
        let matched = sessions.bind(AGENT, &Value::Null, &params, false);
        assert_eq!(matched["run_id"], params["run_id"]);
        assert_eq!(matched["state"], "active");
        let reused = Caller {
            started: 101,
            ..AGENT
        };
        assert_ne!(
            sessions.bind(reused, &Value::Null, &params, false)["run_id"],
            params["run_id"]
        );
    }

    #[test]
    fn expired_launch_and_recycled_pid_are_interrupted() {
        let mut sessions = Sessions::default();
        let mut launch = new_holder(&Value::Null, "codex");
        launch["since"] = json!("2001-01-01T00:00:00Z");
        sessions.restore(&launch);
        let mut reused = new_holder(&Value::Null, "human");
        reused["pid"] = json!(std::process::id());
        reused["started"] = json!(1);
        reused["state"] = json!("active");
        sessions.restore(&reused);
        let expired = sessions.refresh();
        assert_eq!(expired.len(), 2);
        assert!(
            expired
                .iter()
                .all(|holder| holder["state"] == "interrupted")
        );
        assert!(sessions.list().is_empty());
        assert!(sessions.refresh().is_empty());
    }

    #[test]
    fn hook_cannot_take_another_live_session_but_can_resume_after_exit() {
        let pid = Pid::from_u32(std::process::id());
        let system = inspect(&[pid], ProcessRefreshKind::nothing()).unwrap();
        let owner = Caller {
            pid: pid.as_u32(),
            started: system.process(pid).unwrap().start_time(),
            ..AGENT
        };
        let mut sessions = Sessions::default();
        let hook = json!({"event":"SessionStart","session_id":"chat"});
        let active = sessions.bind(owner, &Value::Null, &hook, true);
        let rejected = sessions.bind(AGENT, &Value::Null, &hook, true);
        assert_eq!(rejected["session_conflict"], true);
        assert_eq!(sessions.list(), std::slice::from_ref(&active));
        sessions
            .live
            .get_mut(active["run_id"].as_str().unwrap())
            .unwrap()["started"] = json!(1);
        let resumed = sessions.bind(AGENT, &Value::Null, &hook, true);
        assert_ne!(resumed["run_id"], active["run_id"]);
        assert_eq!(resumed["session"], "chat");
        assert_eq!(sessions.list(), [resumed]);
    }

    #[test]
    fn local_cli_is_not_the_desktop_and_rejoins_the_same_parent() {
        use std::process::{Command, Stdio};
        let pid = std::process::id();
        assert!(!is_desktop(pid));
        let mut sessions = Sessions::default();
        let mut call = || {
            // Stand in for two short-lived CLI clients of the same shell.
            let mut client = Command::new("git")
                .args(["hash-object", "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let (result, _) = sessions.resolve(client.id(), &Value::Null, &Value::Null, false);
            assert!(client.wait().unwrap().success());
            result
        };
        let a = call();
        let b = call();
        assert_eq!(a["run_id"], b["run_id"]);
        assert!(sessions.refresh().is_empty());
    }
}
