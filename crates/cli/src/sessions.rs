//! 実行中のプロセス情報はこの PC にだけ保管し、再開時はセッション ID だけ引き継ぐ。
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
use uuid::Uuid;

use crate::launch;

#[cfg(windows)]
mod windows;

const PROCESS_INTERVAL: Duration = Duration::from_secs(30);
const START_TIMEOUT: i64 = 60;

/// Keep only the information used during this request. In particular, no
/// command line or process handle is retained by the session manager.
#[derive(Default)]
struct ProcessInfo {
    started: u64,
    // Windows FILETIME distinguishes processes born in the same Unix second.
    created: Option<u64>,
    parent: Option<Pid>,
    exe: Option<PathBuf>,
    provider: Option<&'static str>,
    exited: bool,
}

#[derive(Default)]
pub struct ProcessSnapshot(BTreeMap<Pid, ProcessInfo>);

pub type ProcessProbe<'a> = dyn FnMut(&[Pid], ProcessRefreshKind) -> Option<ProcessSnapshot> + 'a;

pub fn inspect(pids: &[Pid], kind: ProcessRefreshKind) -> Option<ProcessSnapshot> {
    let mut rows = BTreeMap::new();
    #[cfg(windows)]
    let pids = {
        let mut missing = Vec::new();
        for &pid in pids {
            if let Some(info) = windows::query(pid, kind) {
                rows.insert(pid, info);
            } else {
                missing.push(pid);
            }
        }
        if missing.is_empty() {
            return Some(ProcessSnapshot(rows));
        }
        missing
    };
    #[cfg(windows)]
    let pids = pids.as_slice();
    // On Windows only inaccessible processes or unsupported queries need
    // enumeration. Batch these without replacing successful direct lookups.
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(ProcessesToUpdate::Some(pids), true, kind);
    for &pid in pids {
        if let Some(p) = system.process(pid) {
            rows.insert(
                pid,
                ProcessInfo {
                    started: p.start_time(),
                    created: None,
                    parent: p.parent(),
                    exe: p.exe().map(Path::to_owned),
                    provider: process_provider(p.name(), p.cmd().get(1).map(|arg| arg.as_os_str())),
                    exited: matches!(p.status(), ProcessStatus::Dead | ProcessStatus::Zombie),
                },
            );
        }
    }
    Some(ProcessSnapshot(rows))
}

// Keep real PID lifetimes and parent links for daemon tests, but let their
// client and hook fixtures choose the agent even when run inside another one.
#[cfg(test)]
pub fn inspect_without_agent(pids: &[Pid], kind: ProcessRefreshKind) -> Option<ProcessSnapshot> {
    let mut snapshot = inspect(pids, kind)?;
    for process in snapshot.0.values_mut() {
        process.provider = None;
    }
    Some(snapshot)
}

// Batch the likely ancestors so sysinfo needs only one refresh on macOS
// and on Windows fallback. Never cache desktop access or a resolved caller.
#[derive(Default)]
pub struct McpAncestry(Mutex<VecDeque<Vec<Pid>>>);

const MAX_BRIDGES: usize = 128;

pub struct CheckedPeer<'a> {
    pid: u32,
    pub desktop: bool,
    pub cli: bool,
    batch: Option<Batch<'a>>,
}

struct Batch<'a> {
    ancestry: &'a McpAncestry,
    requested: Vec<Pid>,
    snapshot: Option<ProcessSnapshot>,
}

impl McpAncestry {
    fn hints(&self, peer: Pid) -> Vec<Pid> {
        let paths = self.0.lock().unwrap_or_else(|e| e.into_inner());
        paths
            .iter()
            .find(|path| path.first() == Some(&peer))
            .cloned()
            .unwrap_or_else(|| vec![peer])
    }

    fn remember(&self, path: Vec<Pid>) {
        let mut paths = self.0.lock().unwrap_or_else(|e| e.into_inner());
        paths.retain(|old| old.first() != path.first());
        paths.push_front(path);
        paths.truncate(MAX_BRIDGES);
    }

    pub fn check_peer(
        &self,
        pid: u32,
        method: &str,
        params: &Value,
        probe: &mut ProcessProbe<'_>,
    ) -> CheckedPeer<'_> {
        let peer = Pid::from_u32(pid);
        let kind = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
        if method != "hook" && params.get("clientInfo").is_some() {
            let requested = self.hints(peer);
            let snapshot = probe(&requested, kind.with_cmd(UpdateKind::Always));
            let desktop = is_desktop(peer, snapshot.as_ref());
            CheckedPeer {
                pid,
                desktop,
                cli: false,
                batch: Some(Batch {
                    ancestry: self,
                    requested,
                    snapshot,
                }),
            }
        } else {
            let snapshot = inspect(&[peer], kind);
            let desktop = is_desktop(peer, snapshot.as_ref());
            // Only the peer-management commands need to identify the CLI.
            // The MCP bridge uses the same binary but always sends clientInfo.
            let cli = matches!(method, "peer_list" | "forget_peer")
                && std::env::current_exe()
                    .is_ok_and(|exe| matches_executable(peer, snapshot.as_ref(), &exe));
            CheckedPeer {
                pid,
                desktop,
                cli,
                batch: None,
            }
        }
    }
}

/// デスクトップ専用の操作では、パイプやソケットから得た PID で実行ファイルを照合する。
fn is_desktop(pid: Pid, system: Option<&ProcessSnapshot>) -> bool {
    let Ok(server) = std::env::current_exe() else {
        return false;
    };
    let sibling = server.with_file_name(format!("peglane-desktop{}", std::env::consts::EXE_SUFFIX));
    matches_executable(pid, system, &sibling)
}

fn matches_executable(pid: Pid, system: Option<&ProcessSnapshot>, expected: &Path) -> bool {
    let Some(exe) = system
        .and_then(|s| s.0.get(&pid))
        .filter(|p| !p.exited)
        .and_then(|p| p.exe.as_deref())
    else {
        return false;
    };
    match (exe.canonicalize(), expected.canonicalize()) {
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

fn is_runtime(name: &OsStr) -> bool {
    matches!(
        name.to_string_lossy().to_ascii_lowercase().as_str(),
        "node" | "node.exe" | "bun" | "bun.exe"
    )
}

fn process_provider(name: &OsStr, script: Option<&OsStr>) -> Option<&'static str> {
    if !is_runtime(name) {
        return provider(&name.to_string_lossy());
    }
    // Inspect the script argument only, never prompts, flags or the environment.
    let script = script?.to_string_lossy().replace('\\', "/");
    if script.ends_with("/@anthropic-ai/claude-code/cli.js") {
        Some("claude-code")
    } else if script.ends_with("/@openai/codex/bin/codex.js") {
        Some("codex")
    } else {
        None
    }
}

// The MCP server opens a fresh IPC connection per tool call. Its process,
// unlike the parent Codex process, can be specific to one conversation.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct McpPeer {
    pid: u32,
    started: u64,
    created: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct Caller {
    pid: u32,
    started: u64,
    created: Option<u64>,
    provider: &'static str,
    bridge: Option<McpPeer>,
}

impl CheckedPeer<'_> {
    pub fn identify(self, params: &Value, hook: bool, probe: &mut ProcessProbe<'_>) -> Caller {
        let hint = if hook {
            params["provider"].as_str()
        } else {
            params["clientInfo"]["name"].as_str()
        };
        let mut caller = Caller {
            pid: self.pid,
            started: 0,
            created: None,
            provider: hint.and_then(provider).unwrap_or("human"),
            bridge: self.batch.as_ref().map(|_| McpPeer {
                pid: self.pid,
                started: 0,
                created: None,
            }),
        };
        let mut pid = Pid::from_u32(self.pid);
        let mut path = Vec::new();
        let mut child_started = u64::MAX;
        let mut child_created = None;
        let kind = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
        for depth in 0..32 {
            // Walk only the current parent links, even if a PID has been reused.
            // A changed chain may lead outside the batch. Query that PID once.
            let extra;
            let snapshot = match &self.batch {
                Some(batch) if batch.requested.contains(&pid) => batch.snapshot.as_ref(),
                _ => {
                    extra = probe(&[pid], kind);
                    extra.as_ref()
                }
            };
            if self.batch.is_some() {
                path.push(pid);
            }
            let Some(process) = snapshot.and_then(|s| s.0.get(&pid)) else {
                break;
            };
            if process.exited
                || process.started == 0
                || process.started > child_started
                || process
                    .created
                    .zip(child_created)
                    .is_some_and(|(parent, child)| parent > child)
            {
                break;
            }
            child_started = process.started;
            child_created = process.created;
            if depth == 0
                && let Some(bridge) = &mut caller.bridge
            {
                bridge.started = child_started;
                bridge.created = child_created;
            }
            // 端末のコマンドは呼び出すたびに PID が変わるため、親シェルで同じ実行を識別する。
            if depth < 2 {
                caller.pid = pid.as_u32();
                caller.started = child_started;
                caller.created = child_created;
            }
            if depth != 0
                && let Some(provider) = process.provider
            {
                caller.pid = pid.as_u32();
                caller.started = child_started;
                caller.created = child_created;
                caller.provider = provider;
                break;
            }
            let Some(parent) = process.parent else {
                break;
            };
            if parent == pid || parent.as_u32() <= 1 {
                break;
            }
            pid = parent;
        }
        if let Some(batch) = self.batch {
            batch.ancestry.remember(path);
        }
        caller
    }
}

impl Caller {
    fn matches(self, holder: &Value) -> bool {
        self.started != 0
            && holder["pid"] == self.pid
            && holder["started"] == self.started
            && holder["started_ticks"]
                .as_u64()
                .is_none_or(|t| self.created == Some(t))
            && holder["provider"] == self.provider
    }

    fn session(self, params: &Value, hook: bool) -> Option<&str> {
        if hook && let Some(id) = nonempty(&params["session_id"]) {
            return Some(id);
        }
        (self.provider == "codex")
            .then(|| nonempty(&params["thread_id"]))
            .flatten()
    }
}

#[derive(Default)]
pub struct Sessions {
    revision: u64,
    live: BTreeMap<String, Value>,
    // Keep the binding until the peer exits, even if the run ends. None
    // means this peer has served multiple runs and needs an explicit ID.
    mcp_runs: BTreeMap<McpPeer, Option<String>>,
    // A CLI status probe can run before MCP connects. Only these fresh,
    // unnamed runs may be adopted without an explicit conversation ID.
    status_only: BTreeSet<String>,
    // A bridge keeps its startup directory even when the conversation moves.
    // Track the source locally rather than exposing it in session snapshots.
    hook_worktrees: BTreeSet<String>,
    pending_worktrees: BTreeMap<String, Uuid>,
    checked: Option<Instant>,
}

/// A delayed OS response must not expire a new or rebound conversation.
#[derive(Default)]
pub struct ProcessCheck {
    live: BTreeMap<String, Value>,
    mcp_runs: BTreeMap<McpPeer, Option<String>>,
}

impl ProcessCheck {
    pub fn exited(mut self, probe: &mut ProcessProbe<'_>) -> Self {
        let pids: Vec<_> = self
            .live
            .values()
            .filter_map(pid)
            .chain(self.mcp_runs.keys().map(|peer| Pid::from_u32(peer.pid)))
            .collect();
        if pids.is_empty() {
            return Self::default();
        }
        let Some(system) = probe(&pids, ProcessRefreshKind::nothing()) else {
            return Self::default();
        };
        self.live.retain(|_, holder| exited(&system, holder));
        self.mcp_runs.retain(|peer, _| {
            exited_pid(&system, Pid::from_u32(peer.pid), peer.started, peer.created)
        });
        self
    }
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
    /// Track only the public presence sent by Handler::delta, not pending reads.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A manually started agent can send SessionEnd without a run ID. Its
    /// provider is not known until the parent process lookup finishes.
    pub fn end_targets(&self, params: &Value) -> Vec<String> {
        self.live
            .iter()
            .filter(|(_, h)| h["session"] == params["session_id"])
            .map(|(run, _)| run.clone())
            .collect()
    }

    pub fn occupant(&self, caller: Caller, params: &Value, hook: bool) -> Option<&Value> {
        let id = caller.session(params, hook)?;
        self.live.values().find(|h| {
            h["session"] == id
                && h["provider"] == caller.provider
                && !caller.matches(h)
                && !(h["state"] == "starting" && params["run_id"] == h["run_id"])
        })
    }

    pub fn resolve(
        &mut self,
        caller: Caller,
        settings: &Value,
        params: &Value,
        method: &str,
        departed: Option<&Value>,
    ) -> (Value, Option<Uuid>) {
        let hook = method == "hook";
        // A new run, reservation or conversation may have appeared during the probe.
        // Forget only the observed exit. Bind against the latest state below.
        if let Some(old) = departed
            && let Some(run) = nonempty(&old["run_id"])
            && self.live.get(run) == Some(old)
        {
            self.remove(run);
        }
        let mut actor = self.bind(caller, settings, params, method);
        let request = self.request_worktree(&mut actor, params, hook);
        (actor, request)
    }

    fn request_worktree(&mut self, actor: &mut Value, params: &Value, hook: bool) -> Option<Uuid> {
        let cwd = nonempty(&params["cwd"])?;
        let run = actor["run_id"].as_str()?;
        let live = self.live.get_mut(run)?;
        // The first hook may agree with the bridge's current directory.
        if hook {
            self.hook_worktrees.insert(run.to_owned());
        } else if self.hook_worktrees.contains(run) {
            return None;
        }
        if live["cwd"] != cwd {
            // Do not display the previous folder's branch while Git is running.
            live["cwd"] = json!(cwd);
            Worktree::default().apply(live);
            self.revision += 1;
        } else if !hook || params["event"] != "Stop" {
            return None;
        }
        // Two consecutive Stop hooks may inspect different branches in the same cwd.
        let request = Uuid::new_v4();
        self.pending_worktrees.insert(run.to_owned(), request);
        *actor = live.clone();
        Some(request)
    }

    pub fn worktree_pending(&self, run: &str, request: Uuid) -> bool {
        self.pending_worktrees.get(run) == Some(&request)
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
            if live["branch"] != worktree.branch || live["repo"] != json!(worktree.repo) {
                worktree.apply(live);
                self.revision += 1;
            }
        }
        (live["session"] == actor["session"]).then(|| live.clone())
    }

    fn select(
        &self,
        caller: Caller,
        session: Option<&str>,
        run: Option<&str>,
        ending: bool,
    ) -> Result<Option<&Value>, &'static str> {
        const AMBIGUOUS: &str =
            "Cannot identify this Codex conversation. Provide a conversation ID or reconnect MCP.";
        const ENDED: &str = "The Codex run for this MCP connection ended. Reconnect MCP.";
        let mut existing = self.live.values().filter(|h| caller.matches(h));
        let reservation = run
            .and_then(|id| self.live.get(id))
            .filter(|h| h["state"] == "starting" && h["provider"] == caller.provider);
        let current = if let Some(id) = session {
            let mut named = existing.clone().filter(|h| h["session"] == id);
            let first = named.next();
            if caller.provider == "codex" && named.next().is_some() {
                return Err(AMBIGUOUS);
            }
            first
        } else {
            None
        };
        if caller.provider == "codex" && ending {
            // A delayed end must not consume a provisional run or its successor.
            return Ok(reservation
                .or(current)
                .filter(|h| run.is_none_or(|id| h["run_id"] == id)));
        }
        if let Some(holder) = reservation.or(current) {
            return Ok(Some(holder));
        }
        if caller.provider != "codex" {
            return Ok(existing.next());
        }
        if let Some(peer) = caller.bridge {
            let binding = self.mcp_runs.get(&peer);
            if session.is_some() {
                // A newly supplied thread ID may name this bridge's own run.
                return Ok(binding
                    .and_then(Option::as_ref)
                    .and_then(|id| self.live.get(id))
                    .filter(|h| caller.matches(h) && h["session"] == h["run_id"]));
            }
            let id = match binding {
                Some(Some(id)) if run.is_none_or(|r| r == id.as_str()) => id.as_str(),
                Some(_) => return Err(AMBIGUOUS),
                None => match run {
                    // A launch ID may be inherited by another bridge in the same host.
                    Some(id) if self.mcp_runs.values().any(|r| r.as_deref() == Some(id)) => {
                        return Err(AMBIGUOUS);
                    }
                    Some(id) => id,
                    None => {
                        let Some(only) = existing.next() else {
                            return Ok(None);
                        };
                        if existing.next().is_some()
                            || !only["run_id"]
                                .as_str()
                                .is_some_and(|id| self.status_only.contains(id))
                        {
                            return Err(AMBIGUOUS);
                        }
                        return Ok(Some(only));
                    }
                },
            };
            return self
                .live
                .get(id)
                .filter(|h| caller.matches(h))
                .map(Some)
                .ok_or(ENDED);
        }
        let mut candidates = existing.filter(|h| session.is_none() || h["session"] == h["run_id"]);
        let first = candidates.next();
        if candidates.next().is_some() {
            return Err(AMBIGUOUS);
        }
        Ok(first)
    }

    fn bind(&mut self, caller: Caller, settings: &Value, params: &Value, method: &str) -> Value {
        let hook = method == "hook";
        let event = if hook { params["event"].as_str() } else { None };
        let is_codex = caller.provider == "codex";
        let session = caller.session(params, hook);
        let run = nonempty(&params["run_id"]);
        if is_codex && caller.bridge.is_some_and(|peer| peer.started == 0) {
            return json!({"session_error":"Cannot identify the Codex MCP process. Reconnect MCP."});
        }
        if self.occupant(caller, params, hook).is_some() {
            let mut rejected = new_holder(settings, caller.provider);
            rejected["state"] = json!("interrupted");
            rejected["session_conflict"] = json!(true);
            return rejected;
        }
        let selected = match self.select(caller, session, run, event == Some("SessionEnd")) {
            Ok(holder) => holder,
            Err(reason) => return json!({"session_error":reason}),
        };
        let fresh = selected.is_none();
        let mut holder = selected
            .cloned()
            .unwrap_or_else(|| new_holder(settings, caller.provider));
        holder["node"] = settings["name"].clone();
        holder["pid"] = json!(caller.pid);
        holder["started"] = json!(caller.started);
        // Keep Unix seconds for older holders. Never downgrade a precise match
        // to seconds when a later Windows query cannot read creation time.
        if let Some(ticks) = caller.created {
            holder["started_ticks"] = json!(ticks);
        }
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
            if is_codex
                && method == "whoami"
                && caller.bridge.is_none()
                && session.is_none()
                && run.is_none()
            {
                if fresh {
                    self.status_only.insert(id.clone());
                }
            } else {
                self.status_only.remove(&id);
            }
            if is_codex && let Some(peer) = caller.bridge {
                self.mcp_runs
                    .entry(peer)
                    .and_modify(|bound| {
                        if bound.as_deref() != Some(id.as_str()) {
                            *bound = None;
                        }
                    })
                    .or_insert_with(|| Some(id.clone()));
            }
            if self.live.get(&id) != Some(&holder) {
                self.live.insert(id, holder.clone());
                self.revision += 1;
            }
        }
        holder
    }

    pub fn list(&self) -> Vec<Value> {
        self.live.values().cloned().collect()
    }

    pub fn remove(&mut self, run_id: &str) {
        self.pending_worktrees.remove(run_id);
        self.hook_worktrees.remove(run_id);
        self.status_only.remove(run_id);
        if self.live.remove(run_id).is_some() {
            self.revision += 1;
        }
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
            if let std::collections::btree_map::Entry::Vacant(slot) = self.live.entry(id.to_owned())
            {
                slot.insert(holder.clone());
                self.revision += 1;
            }
            self.checked = None;
        }
    }

    #[cfg(test)]
    pub fn refresh(&mut self) -> Vec<Value> {
        let gone = self.process_check().exited(&mut inspect);
        self.finish_refresh(&gone)
    }

    /// Take a snapshot only when the 30 second process check is due.
    pub fn process_check(&mut self) -> ProcessCheck {
        if self
            .checked
            .is_some_and(|last| last.elapsed() < PROCESS_INTERVAL)
        {
            return ProcessCheck::default();
        }
        self.checked = Some(Instant::now());
        ProcessCheck {
            live: self.live.clone(),
            mcp_runs: self.mcp_runs.clone(),
        }
    }

    /// Check launch reservations every tick, even between OS queries.
    pub fn finish_refresh(&mut self, gone: &ProcessCheck) -> Vec<Value> {
        for (peer, run) in &gone.mcp_runs {
            if self.mcp_runs.get(peer) == Some(run) {
                self.mcp_runs.remove(peer);
            }
        }
        let now = Utc::now();
        let mut expired = Vec::new();
        self.live.retain(|run, holder| {
            let keep = if holder["state"] == "starting" {
                nonempty(&holder["since"])
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|t| now.timestamp() - t.timestamp() < START_TIMEOUT)
            } else {
                gone.live.get(run) != Some(holder)
            };
            if !keep {
                self.revision += 1;
                self.status_only.remove(run);
                self.pending_worktrees.remove(run);
                self.hook_worktrees.remove(run);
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

/// Before the next periodic refresh, allow a resume only after a successful
/// check of the previous process. Missing metadata is not proof of exit.
pub fn process_exited(holder: &Value, probe: &mut ProcessProbe<'_>) -> bool {
    let Some(pid) = pid(holder) else { return false };
    let Some(system) = probe(&[pid], ProcessRefreshKind::nothing()) else {
        return false;
    };
    exited(&system, holder)
}

fn exited(system: &ProcessSnapshot, holder: &Value) -> bool {
    let Some(pid) = pid(holder) else { return false };
    exited_pid(
        system,
        pid,
        holder["started"].as_u64().unwrap_or_default(),
        holder["started_ticks"].as_u64(),
    )
}

fn exited_pid(system: &ProcessSnapshot, pid: Pid, started: u64, created: Option<u64>) -> bool {
    match system.0.get(&pid) {
        None => true,
        Some(p) => {
            p.exited
                || p.started != 0 && started != 0 && started != p.started
                || p.created
                    .zip(created)
                    .is_some_and(|(current, prior)| current != prior)
        }
    }
}

fn pid(holder: &Value) -> Option<Pid> {
    u32::try_from(holder["pid"].as_u64()?)
        .ok()
        .map(Pid::from_u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: Caller = Caller {
        pid: 17,
        started: 100,
        created: None,
        provider: "codex",
        bridge: None,
    };

    const MCP: Caller = bridge(21, 101);

    #[test]
    fn only_live_ancestors_older_than_the_child_can_identify_a_session() {
        let hints = McpAncestry::default();
        let peer = Pid::from_u32(21);
        let parent = Pid::from_u32(17);
        let args = json!({"clientInfo":{"name":"codex"}});
        let identify = |created, ancestor| {
            hints.remember(vec![peer, parent]);
            let checked = hints.check_peer(21, "whoami", &args, &mut |_, _| {
                let mut rows = BTreeMap::from([(
                    peer,
                    ProcessInfo {
                        started: 100,
                        created: Some(created),
                        parent: Some(parent),
                        ..Default::default()
                    },
                )]);
                if let Some((born, exited)) = ancestor {
                    rows.insert(
                        parent,
                        ProcessInfo {
                            started: 100,
                            created: Some(born),
                            exited,
                            provider: Some("codex"),
                            ..Default::default()
                        },
                    );
                }
                Some(ProcessSnapshot(rows))
            });
            assert!(!checked.desktop);
            checked.identify(&args, false, &mut |_, _| unreachable!())
        };
        let first = identify(20, Some((10, false)));
        assert_eq!(first.pid, 17);
        // Same PID and Unix second, distinct Windows creation times.
        let recycled = identify(21, Some((10, false)));
        let mut sessions = Sessions::default();
        let original = sessions.bind(first, &Value::Null, &args, "whoami");
        assert_eq!(original["started"], 100);
        assert!(first.matches(&original));
        assert!(!identify(22, Some((11, false))).matches(&original));
        assert!(
            !Caller {
                created: None,
                ..first
            }
            .matches(&original)
        );
        assert!(
            sessions.bind(recycled, &Value::Null, &args, "whoami")["session_error"].is_string()
        );
        for ancestor in [Some((30, false)), Some((10, true)), None] {
            let other = identify(20, ancestor);
            assert_eq!(other.pid, 21);
            assert!(
                sessions.bind(other, &Value::Null, &args, "whoami")["session_error"].is_string()
            );
        }
        assert_eq!(sessions.list(), [original]);
    }

    #[test]
    fn stale_pid_hints_cannot_identify_a_missing_peer_or_grant_desktop_access() {
        let hints = McpAncestry::default();
        let pid = std::process::id();
        let args = json!({"clientInfo":{"name":"codex"}});
        let peer = hints.check_peer(pid, "whoami", &args, &mut inspect);
        let caller = peer.identify(&args, false, &mut inspect);
        assert_ne!(caller.bridge.unwrap().started, 0);
        let mut sessions = Sessions::default();
        sessions.bind(caller, &Value::Null, &args, "whoami");

        let missing = hints.check_peer(pid, "whoami", &args, &mut |pids, _| {
            assert!(hints.0.try_lock().is_ok());
            assert_eq!(pids[0].as_u32(), pid);
            Some(ProcessSnapshot::default())
        });
        assert!(!missing.desktop);
        let caller = missing.identify(&args, false, &mut |_, _| panic!("missing peer"));
        assert_eq!(caller.bridge.unwrap().started, 0);
        let rejected = sessions.bind(caller, &Value::Null, &args, "whoami");
        assert!(rejected["session_error"].is_string());
    }

    #[test]
    fn pid_hints_are_bounded_and_follow_the_fresh_parent_after_a_change() {
        let hints = McpAncestry::default();
        let pid = std::process::id();
        let peer = Pid::from_u32(pid);
        // A stale batch contains a PID that is no longer the parent.
        let stale = Pid::from_u32(1);
        hints.remember(vec![peer, stale]);
        let args = json!({"clientInfo":{"name":"codex"}});
        let checked = hints.check_peer(pid, "whoami", &args, &mut |pids, kind| {
            assert_eq!(pids, [peer, stale]);
            inspect(&[peer], kind)
        });
        let mut refreshed = Vec::new();
        checked.identify(&args, false, &mut |pids, kind| {
            refreshed.extend_from_slice(pids);
            inspect(pids, kind)
        });
        assert!(!refreshed.is_empty());
        assert!(!refreshed.contains(&stale));
        assert_eq!(&hints.hints(peer)[1..], refreshed);

        for i in 1..=MAX_BRIDGES {
            hints.remember(vec![Pid::from_u32(pid.wrapping_add(i as u32)), peer]);
        }
        assert_eq!(hints.0.lock().unwrap().len(), MAX_BRIDGES);
        assert_eq!(hints.hints(peer), [peer]);
    }

    const fn bridge(pid: u32, started: u64) -> Caller {
        Caller {
            bridge: Some(McpPeer {
                pid,
                started,
                created: None,
            }),
            ..AGENT
        }
    }

    fn codex_hook(sessions: &mut Sessions, event: &str, id: &str) -> Value {
        sessions.bind(
            AGENT,
            &Value::Null,
            &json!({"event":event, "session_id":id}),
            "hook",
        )
    }

    #[test]
    fn only_a_fresh_cli_status_can_be_adopted_by_the_first_bridge() {
        let mut sessions = Sessions::default();
        let probe = sessions.bind(AGENT, &Value::Null, &Value::Null, "whoami");
        let connect =
            |s: &mut Sessions, caller| s.bind(caller, &Value::Null, &Value::Null, "whoami");
        assert_eq!(connect(&mut sessions, MCP), probe);
        assert!(connect(&mut sessions, bridge(22, 101))["session_error"].is_string());

        let mut restored = Sessions::default();
        restored.restore(&probe);
        assert!(connect(&mut restored, MCP)["session_error"].is_string());
        let mut used = Sessions::default();
        connect(&mut used, AGENT);
        used.bind(AGENT, &Value::Null, &Value::Null, "task_claim");
        connect(&mut used, AGENT);
        assert!(connect(&mut used, MCP)["session_error"].is_string());
    }

    #[test]
    fn codex_bridge_follows_its_run_as_hooks_identify_and_end_conversations() {
        let mut sessions = Sessions::default();
        let call = |s: &mut Sessions| s.bind(MCP, &Value::Null, &Value::Null, "whoami");
        let provisional = call(&mut sessions);
        codex_hook(&mut sessions, "SessionEnd", "old");
        assert_eq!(call(&mut sessions), provisional);
        let first = codex_hook(&mut sessions, "SessionStart", "A");
        assert_eq!(first["run_id"], provisional["run_id"]);
        codex_hook(&mut sessions, "SessionStart", "B");
        assert_eq!(call(&mut sessions), first);
        codex_hook(&mut sessions, "SessionEnd", "B");
        assert_eq!(call(&mut sessions), first);
        let other = codex_hook(&mut sessions, "SessionStart", "B");
        codex_hook(&mut sessions, "SessionEnd", "A");
        let rejected = call(&mut sessions);
        assert!(
            rejected["session_error"]
                .as_str()
                .unwrap()
                .contains("ended")
        );
        assert!(rejected["run_id"].is_null());
        assert_eq!(sessions.list(), [other]);
        let resumed = codex_hook(&mut sessions, "SessionStart", "A");
        let late = json!({"event":"SessionEnd", "session_id":"A", "run_id":first["run_id"]});
        sessions.bind(AGENT, &Value::Null, &late, "hook");
        assert!(sessions.list().contains(&resumed));
        assert!(call(&mut sessions)["session_error"].is_string());
    }

    #[test]
    fn codex_bridge_never_guesses_from_the_host_or_a_recycled_peer_pid() {
        let mut sessions = Sessions::default();
        let first = codex_hook(&mut sessions, "SessionStart", "A");
        let call = |s: &mut Sessions, caller| s.bind(caller, &Value::Null, &Value::Null, "whoami");
        assert!(call(&mut sessions, MCP)["session_error"].is_string());
        let explicit = json!({"thread_id":"A"});
        assert_eq!(sessions.bind(MCP, &Value::Null, &explicit, "whoami"), first);
        let second = codex_hook(&mut sessions, "SessionStart", "B");
        let before = sessions.list();
        for caller in [
            AGENT,
            bridge(22, 101),
            bridge(21, 102),
            bridge(21, 0),
            Caller {
                started: 102,
                ..MCP
            },
        ] {
            assert!(call(&mut sessions, caller)["session_error"].is_string());
        }
        assert_eq!(sessions.list(), before);
        assert_eq!(call(&mut sessions, MCP), first);
        assert_eq!(
            sessions.bind(MCP, &Value::Null, &json!({"thread_id":"B"}), "whoami"),
            second
        );
        codex_hook(&mut sessions, "SessionEnd", "B");
        assert!(call(&mut sessions, MCP)["session_error"].is_string());
        assert_eq!(sessions.bind(MCP, &Value::Null, &explicit, "whoami"), first);
    }

    #[test]
    fn codex_bridge_can_bind_a_reservation_and_only_name_its_own_provisional_run() {
        let mut sessions = Sessions::default();
        let reserved = new_holder(&Value::Null, "codex");
        sessions.restore(&reserved);
        let params = json!({"run_id": reserved["run_id"]});
        let first = sessions.bind(MCP, &Value::Null, &params, "whoami");
        assert_eq!(first["run_id"], reserved["run_id"]);
        let other = bridge(22, 101);
        assert!(sessions.bind(other, &Value::Null, &params, "whoami")["session_error"].is_string());
        let second = sessions.bind(other, &Value::Null, &json!({"thread_id":"B"}), "whoami");
        assert_ne!(second["run_id"], first["run_id"]);
        let named = sessions.bind(MCP, &Value::Null, &json!({"thread_id":"A"}), "whoami");
        assert_eq!(named["run_id"], first["run_id"]);
        assert_eq!(
            sessions.bind(MCP, &Value::Null, &Value::Null, "whoami"),
            named
        );
        assert_eq!(
            sessions.bind(other, &Value::Null, &Value::Null, "whoami"),
            second
        );
    }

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
        let first = sessions.bind(AGENT, &settings, &Value::Null, "whoami");
        assert_eq!(first["session"], first["run_id"]);
        let hook = |s: &mut Sessions, event: &str| {
            s.bind(
                AGENT,
                &settings,
                &json!({"event":event,"session_id":"chat"}),
                "hook",
            )
        };
        let started = hook(&mut sessions, "SessionStart");
        assert_eq!(started["run_id"], first["run_id"]);
        assert_eq!(started["session"], "chat");
        assert_eq!(
            sessions.bind(AGENT, &settings, &Value::Null, "whoami")["run_id"],
            started["run_id"]
        );
        assert_eq!(sessions.list(), [started]);
        assert_eq!(hook(&mut sessions, "Stop")["state"], "waiting");
        assert_eq!(
            sessions.bind(AGENT, &settings, &Value::Null, "whoami")["state"],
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
            let provisional = sessions.bind(AGENT, &Value::Null, &Value::Null, "whoami");
            let hook = |s: &mut Sessions, event: &str, id: &str| {
                let mut params = json!({"event": event, "session_id": id});
                if with_thread_id {
                    params["thread_id"] = json!(id);
                }
                s.bind(AGENT, &Value::Null, &params, "hook")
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
                "hook",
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
            sessions.bind(other, &Value::Null, &params, "whoami")["run_id"],
            params["run_id"]
        );
        let matched = sessions.bind(AGENT, &Value::Null, &params, "whoami");
        assert_eq!(matched["run_id"], params["run_id"]);
        assert_eq!(matched["state"], "active");
        let reused = Caller {
            started: 101,
            ..AGENT
        };
        assert_ne!(
            sessions.bind(reused, &Value::Null, &params, "whoami")["run_id"],
            params["run_id"]
        );
    }

    #[test]
    fn delayed_process_check_preserves_changed_mcp_bindings() {
        let mut sessions = Sessions::default();
        let peer = McpPeer {
            pid: std::process::id(),
            started: 1,
            created: None,
        };
        sessions.mcp_runs.insert(peer, Some("old".into()));
        let check = sessions.process_check();
        let gone = check.exited(&mut inspect);
        assert!(gone.mcp_runs.contains_key(&peer));
        sessions.mcp_runs.insert(peer, None);
        sessions.finish_refresh(&gone);
        assert_eq!(sessions.mcp_runs.get(&peer), Some(&None));
        sessions.checked = None;
        let unknown = sessions.process_check().exited(&mut |_, _| None);
        sessions.finish_refresh(&unknown);
        assert!(sessions.mcp_runs.contains_key(&peer));
        sessions.checked = None;
        sessions.refresh();
        assert!(sessions.mcp_runs.is_empty());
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
            started: system.0[&pid].started,
            ..AGENT
        };
        let mut sessions = Sessions::default();
        let hook = json!({"event":"SessionStart","session_id":"chat"});
        let active = sessions.bind(owner, &Value::Null, &hook, "hook");
        let old = sessions.occupant(AGENT, &hook, true).unwrap().clone();
        assert!(!process_exited(&old, &mut inspect));
        assert!(!process_exited(&old, &mut |_, _| None));
        let rejected = sessions.resolve(AGENT, &Value::Null, &hook, "hook", None).0;
        assert_eq!(rejected["session_conflict"], true);
        assert_eq!(sessions.list(), std::slice::from_ref(&active));
        sessions
            .live
            .get_mut(active["run_id"].as_str().unwrap())
            .unwrap()["started"] = json!(1);
        let old = sessions.occupant(AGENT, &hook, true).unwrap().clone();
        assert!(process_exited(&old, &mut inspect));
        let resumed = sessions
            .resolve(AGENT, &Value::Null, &hook, "hook", Some(&old))
            .0;
        assert_ne!(resumed["run_id"], active["run_id"]);
        assert_eq!(resumed["session"], "chat");
        assert_eq!(sessions.list(), [resumed]);
    }

    #[test]
    fn peer_management_requires_the_cli_binary_without_an_mcp_client() {
        let pid = std::process::id();
        let ancestry = McpAncestry::default();
        let check = |args: &Value| ancestry.check_peer(pid, "forget_peer", args, &mut inspect);
        assert!(check(&json!({})).cli);
        assert!(!check(&json!({"clientInfo":{"name":"peglane"}})).cli);
        let missing = ancestry.check_peer(u32::MAX, "forget_peer", &json!({}), &mut inspect);
        assert!(!missing.cli);
        assert!(!missing.desktop);
    }

    #[test]
    fn local_cli_is_not_the_desktop_and_rejoins_the_same_parent() {
        use std::process::{Command, Stdio};
        let pid = std::process::id();
        let ancestry = McpAncestry::default();
        assert!(
            !ancestry
                .check_peer(pid, "whoami", &Value::Null, &mut inspect)
                .desktop
        );
        let mut sessions = Sessions::default();
        let mut call = || {
            // Stand in for two short-lived CLI clients of the same shell.
            let mut client = Command::new("git")
                .args(["hash-object", "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let caller = ancestry
                .check_peer(client.id(), "whoami", &Value::Null, &mut inspect)
                .identify(&Value::Null, false, &mut inspect);
            let (result, _) = sessions.resolve(caller, &Value::Null, &Value::Null, "whoami", None);
            assert!(client.wait().unwrap().success());
            result
        };
        let a = call();
        let b = call();
        assert_eq!(a["run_id"], b["run_id"]);
        assert!(sessions.refresh().is_empty());
    }
}
