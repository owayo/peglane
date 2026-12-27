//! 設定フォルダの有無にかかわらず、起動せずにローカルの CLI を検出する。
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Availability {
    Missing,
    SetupOnly,
    Launchable,
}

const PATH_TTL: Duration = Duration::from_secs(30);

struct PathStatus {
    path: OsString,
    checked: Instant,
    agents: [Availability; Agent::ALL.len()],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    Claude,
    Codex,
}

impl Agent {
    const ALL: [Self; 2] = [Self::Codex, Self::Claude];

    pub fn from_provider(provider: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.provider() == provider)
            .context("Invalid AI provider")
    }

    pub fn provider(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn can_launch(self) -> bool {
        let path = env::var_os("PATH").unwrap_or_default();
        self.launcher_in(&path).is_some()
    }

    fn folder(self, selected: &Value) -> Result<PathBuf> {
        if !selected.is_null() {
            return selected_folder(selected);
        }
        let (var, default) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
            Self::Codex => ("CODEX_HOME", ".codex"),
        };
        if let Some(dir) = env::var_os(var) {
            ensure!(!dir.is_empty(), "{var} is empty");
            return Ok(std::path::absolute(dir)?);
        }
        Ok(env::home_dir()
            .context("Cannot find the user home directory")?
            .join(default))
    }

    // カードの引数を渡す起動は .exe と .ps1 に限る。固定引数の設定時はバッチも使える。
    fn candidates(self, path: &OsStr) -> impl Iterator<Item = (PathBuf, bool)> {
        #[cfg(windows)]
        let suffixes = [
            (".exe", true),
            (".cmd", false),
            (".bat", false),
            (".ps1", true),
        ];
        #[cfg(not(windows))]
        let suffixes = [("", true)];
        env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .flat_map(move |dir| {
                suffixes.into_iter().map(move |(suffix, launch)| {
                    (dir.join(format!("{}{suffix}", self.command())), launch)
                })
            })
    }

    fn find_in(self, path: &OsStr) -> Option<PathBuf> {
        self.candidates(path)
            .find_map(|(file, _)| executable_file(&file).then_some(file))
    }

    fn launcher_in(self, path: &OsStr) -> Option<PathBuf> {
        self.candidates(path)
            .find_map(|(file, launch)| (launch && executable_file(&file)).then_some(file))
    }

    fn availability(self, path: &OsStr) -> Availability {
        let mut status = Availability::Missing;
        for (file, launch) in self.candidates(path) {
            if (launch || status == Availability::Missing) && executable_file(&file) {
                if launch {
                    return Availability::Launchable;
                }
                status = Availability::SetupOnly;
            }
        }
        status
    }
}

#[cfg(test)]
thread_local! {
    static PATH_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn executable_file(path: &Path) -> bool {
    #[cfg(test)]
    PATH_PROBES.set(PATH_PROBES.get() + 1);
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

fn selected_folder(value: &Value) -> Result<PathBuf> {
    let name = value.as_str().context("Expected a configuration folder")?;
    let path = PathBuf::from(name);
    ensure!(
        path.is_absolute() && !name.chars().any(char::is_control) && path.is_dir(),
        "Select an existing configuration folder: {name}"
    );
    Ok(path)
}

// 従来の単一パスも読み込む。null はデーモンの環境に従う既定のフォルダ。
fn profiles(saved: &Value) -> &[Value] {
    match saved.as_array() {
        Some(items) => items,
        None => std::slice::from_ref(saved),
    }
}

// 初回の setup では保存先が未作成のこともある。実在する親までリンクを解決する。
fn identity(path: &Path) -> Result<PathBuf> {
    let mut prefix = path;
    loop {
        match prefix.canonicalize() {
            Ok(base) => {
                let suffix = path.strip_prefix(prefix)?;
                // 作成前の部分は canonicalize で大文字・小文字を解決できない。
                // 既存のパスはそのままにし、未作成の保存先の衝突を避ける。
                if cfg!(any(windows, target_os = "macos"))
                    && !suffix.as_os_str().is_empty()
                    && let Some(text) = suffix.to_str()
                {
                    return Ok(base.join(text.to_lowercase()));
                }
                return Ok(base.join(suffix));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && prefix.file_name().is_some() => {
                prefix = prefix
                    .parent()
                    .context("Missing configuration directory parent")?;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn checked_identity(path: &Path, home: &Path) -> Result<PathBuf> {
    let key = identity(path)?;
    ensure!(
        key != home,
        "Select the agent's configuration folder, not Peglane's"
    );
    Ok(key)
}

pub fn edit_folders(agent: Agent, saved: &Value, edit: &Value, home: &Path) -> Result<Value> {
    let mut items = profiles(saved).to_vec();
    match (edit.get("add"), edit.get("remove"), edit.get("folder")) {
        (None, Some(remove), None) => {
            let index = items
                .iter()
                .position(|item| item == remove)
                .context("This folder is no longer listed")?;
            items.remove(index);
        }
        (add, None, replace) if add.is_some() != replace.is_some() => {
            let additions = if let Some(folder) = replace {
                // 旧クライアントからの置き換えで複数の設定を消さない。
                ensure!(
                    items.len() == 1,
                    "Update the desktop app to manage multiple folders"
                );
                items.clear();
                std::slice::from_ref(folder)
            } else {
                edit["add"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .context("Missing folders")?
            };
            let home = identity(home)?;
            let mut seen: std::collections::HashSet<_> = items
                .iter()
                .filter_map(|item| agent.folder(item).ok())
                .filter_map(|path| identity(&path).ok())
                .collect();
            for item in additions {
                let path = agent.folder(item)?;
                if seen.insert(checked_identity(&path, &home)?) {
                    items.push(item.clone());
                }
            }
        }
        _ => anyhow::bail!("Expected one folder operation"),
    }
    Ok(match items.len() {
        0 => Value::Null,
        1 => items.remove(0),
        _ => Value::Array(items),
    })
}

pub fn snapshot(folders: &Value) -> Value {
    // 表示用の判定だけを共有し、起動・設定時の実行ファイルは毎回探す。
    static CACHE: Mutex<Option<PathStatus>> = Mutex::new(None);
    let path = env::var_os("PATH").unwrap_or_default();
    let agents = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        availability_at(&mut cache, &path, Instant::now())
    };
    describe(folders, agents)
}

fn availability_at(
    cache: &mut Option<PathStatus>,
    path: &OsStr,
    now: Instant,
) -> [Availability; Agent::ALL.len()] {
    if let Some(entry) = cache
        && entry.path == path
        && now.duration_since(entry.checked) < PATH_TTL
    {
        return entry.agents;
    }
    let agents = Agent::ALL.map(|agent| agent.availability(path));
    *cache = Some(PathStatus {
        path: path.to_owned(),
        checked: now,
        agents,
    });
    agents
}

fn describe(folders: &Value, agents: [Availability; Agent::ALL.len()]) -> Value {
    let mut result = json!({});
    for (agent, status) in Agent::ALL.into_iter().zip(agents) {
        let provider = agent.provider();
        let rows: Vec<_> = profiles(&folders[provider]).iter().map(|selected| {
            let folder = agent.folder(selected);
            json!({
                "custom":!selected.is_null(),
                "folder":folder.as_ref().ok().and_then(|p| p.to_str()).or_else(|| selected.as_str()),
                "valid":folder.is_ok()
            })
        }).collect();
        let primary = rows.first().unwrap_or(&Value::Null);
        result[provider] = json!({
            "installed":status != Availability::Missing,
            "can_launch":status == Availability::Launchable,
            "custom":primary["custom"],"folder":primary["folder"],"valid":primary["valid"],
            "folders":rows
        });
    }
    result
}

pub struct Target {
    pub agent: Agent,
    pub executable: PathBuf,
    pub folder: PathBuf,
    pub custom: bool,
}

// 書き込み直前に CLI と保存先を再確認する。従来の CLI は先頭の一件を使う。
pub fn targets(
    only: Option<Agent>,
    folders: &Value,
    requested: Option<&Value>,
) -> Result<Vec<Target>> {
    targets_in(
        only,
        folders,
        requested,
        &env::var_os("PATH").unwrap_or_default(),
        &crate::home()?,
    )
}

fn targets_in(
    only: Option<Agent>,
    folders: &Value,
    requested: Option<&Value>,
    path: &OsStr,
    home: &Path,
) -> Result<Vec<Target>> {
    ensure!(requested.is_none() || only.is_some(), "Missing provider");
    let home = identity(home)?;
    let mut targets = Vec::new();
    for agent in Agent::ALL {
        if only.is_some_and(|a| a != agent) {
            continue;
        }
        let Some(executable) = agent.find_in(path) else {
            ensure!(only.is_none(), "{} was not found on PATH", agent.command());
            continue;
        };
        let items = profiles(&folders[agent.provider()]);
        let mut seen = std::collections::HashSet::new();
        for (folder, custom) in destinations(agent, items, requested)? {
            if seen.insert(checked_identity(&folder, &home)?) {
                targets.push(Target {
                    agent,
                    executable: executable.clone(),
                    folder,
                    custom,
                });
            }
        }
    }
    ensure!(
        !targets.is_empty(),
        "Neither claude nor codex was found on PATH"
    );
    Ok(targets)
}

// 画面が指定できるのは、保存済みの一件か、表示した順序の全件だけ。
// 一件の操作では、ほかのフォルダが移動済みでも選んだフォルダを使える。
fn destinations(
    agent: Agent,
    items: &[Value],
    requested: Option<&Value>,
) -> Result<Vec<(PathBuf, bool)>> {
    let resolve = |item: &Value| -> Result<_> { Ok((agent.folder(item)?, !item.is_null())) };
    let Some(requested) = requested else {
        return Ok(vec![resolve(
            items.first().context("Missing configuration folder")?,
        )?]);
    };
    let paths = requested.as_array().context("Expected a list of folders")?;
    if let [path] = paths.as_slice() {
        let path = path.as_str().context("Invalid folder")?;
        let selected = items
            .iter()
            .filter_map(|item| resolve(item).ok())
            .find(|(folder, _)| folder == Path::new(path))
            .context("Folder is missing or no longer selected")?;
        return Ok(vec![selected]);
    }
    ensure!(
        !paths.is_empty() && paths.len() == items.len(),
        "Folder selection changed"
    );
    items
        .iter()
        .zip(paths)
        .map(|(item, expected)| {
            let (folder, custom) = resolve(item)?;
            ensure!(
                expected.as_str().is_some_and(|p| folder == Path::new(p)),
                "Folder selection changed"
            );
            Ok((folder, custom))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn snapshot_in(folders: &Value, path: &OsStr) -> Value {
        describe(folders, availability_at(&mut None, path, Instant::now()))
    }

    fn stub(bin: &Path, agent: Agent) -> Result<PathBuf> {
        #[cfg(windows)]
        let (file, script) = (
            bin.join(format!("{}.cmd", agent.command())),
            "@echo off\r\n> \"%CLAUDE_CONFIG_DIR%\\mcp-args\" echo %*\r\n",
        );
        #[cfg(unix)]
        let (file, script) = (
            bin.join(agent.command()),
            "#!/bin/sh\nprintf '%s' \"$*\" > \"$CLAUDE_CONFIG_DIR/mcp-args\"\n",
        );
        fs::write(&file, script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
        }
        Ok(file)
    }

    #[test]
    fn profiles_match_missing_directories_without_creating_them() -> Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        fs::create_dir(&bin)?;
        let home = identity(&root.path().join("new/peglane"))?;
        assert!(checked_identity(&bin.join("../new/peglane"), &home).is_err());
        #[cfg(any(windows, target_os = "macos"))]
        assert!(checked_identity(&root.path().join("New/Peglane"), &home).is_err());
        checked_identity(&bin.join("../new/claude"), &home)?;
        assert!(!root.path().join("new").try_exists()?);
        Ok(())
    }

    #[test]
    fn profiles_reject_peglane_home_before_bulk_registration() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("peglane");
        let bin = root.path().join("bin");
        let other = root.path().join("agent");
        for dir in [&home, &bin, &other] {
            fs::create_dir(dir)?;
        }
        for agent in Agent::ALL {
            stub(&bin, agent)?;
            for conflict in [&home, &bin.join("../peglane")] {
                let all = json!([other, conflict]);
                let saved = json!({(agent.provider()):all});
                let select = |paths: &Value| {
                    targets_in(Some(agent), &saved, Some(paths), bin.as_os_str(), &home)
                };
                assert!(select(&all).is_err());
                assert!(select(&json!([conflict])).is_err());
                assert_eq!(select(&json!([other]))?[0].folder, other);
            }
        }
        Ok(())
    }

    #[test]
    fn individual_and_bulk_setup_use_only_the_selected_profiles() -> Result<()> {
        let home = tempfile::tempdir()?;
        let bin = home.path().join("bin");
        let first = home.path().join("work");
        let second = home.path().join("個人 用");
        let unlisted = home.path().join("unused");
        for path in [&bin, &first, &second, &unlisted] {
            fs::create_dir(path)?;
        }
        for agent in Agent::ALL {
            stub(&bin, agent)?;
            let all = json!([first, second]);
            let saved = json!({(agent.provider()):all});
            let select = |paths: &Value| {
                targets_in(
                    Some(agent),
                    &saved,
                    Some(paths),
                    bin.as_os_str(),
                    home.path(),
                )
            };
            let settings = match agent {
                Agent::Codex => "config.toml",
                Agent::Claude => "settings.json",
            };
            let single = select(&json!([second]))?;
            assert_eq!(single.len(), 1);
            crate::setup::register(&single)?;
            crate::skill::install(&single)?;
            assert!(second.join(settings).is_file());
            assert!(!first.join(settings).exists());
            assert!(second.join("skills/peglane/SKILL.md").is_file());
            let group = select(&all)?;
            assert_eq!(group.len(), 2);
            crate::setup::register(&group)?;
            crate::skill::install(&group)?;
            for folder in [&first, &second] {
                assert!(folder.join(settings).is_file());
                assert!(folder.join("skills/peglane/SKILL.md").is_file());
                if agent == Agent::Claude {
                    assert!(folder.join("mcp-args").is_file());
                }
            }
            let cli = targets_in(Some(agent), &saved, None, bin.as_os_str(), home.path())?;
            assert_eq!(cli.len(), 1);
            assert_eq!(cli[0].folder, first);
            for invalid in [
                json!([]),
                json!([unlisted]),
                json!([second, first]),
                json!([first, first]),
                json!(null),
            ] {
                assert!(select(&invalid).is_err());
            }
            assert_eq!(fs::read_dir(&unlisted)?.count(), 0);
            let moved = home.path().join("moved");
            fs::rename(&first, &moved)?;
            assert!(select(&all).is_err());
            assert!(select(&json!([first])).is_err());
            assert_eq!(select(&json!([second]))?.len(), 1);
            let rows = &snapshot_in(&saved, bin.as_os_str())[agent.provider()]["folders"];
            assert_eq!(rows[0]["valid"], false);
            assert_eq!(rows[1]["valid"], true);
            fs::rename(moved, &first)?;
        }
        Ok(())
    }

    #[test]
    fn skill_installation_tracks_installed_clis_and_rechecks_before_writing() -> Result<()> {
        let home = tempfile::tempdir()?;
        let bin = home.path().join("bin");
        let path = bin.as_os_str();
        let claude = home.path().join(".claude-private");
        let codex = home.path().join(".codex personal");
        for dir in [&bin, &claude, &codex] {
            fs::create_dir(dir)?;
        }
        let folders = json!({"claude-code":claude,"codex":codex});
        assert!(targets_in(None, &folders, None, path, home.path()).is_err());
        let command = stub(&bin, Agent::Codex)?;
        let state = snapshot_in(&folders, path);
        assert_eq!(state["claude-code"]["installed"], false);
        assert_eq!(state["codex"]["installed"], true);
        assert!(targets_in(Some(Agent::Claude), &folders, None, path, home.path()).is_err());
        let targets = targets_in(None, &folders, None, path, home.path())?;
        crate::setup::register(&targets)?;
        let result = crate::skill::install(&targets)?;
        let skill = codex.join("skills").join("peglane").join("SKILL.md");
        assert_eq!(result["paths"], json!([skill]));
        assert!(skill.is_file());
        let config = fs::read_to_string(codex.join("config.toml"))?;
        assert!(config.contains("[mcp_servers.peglane]"));
        assert!(config.contains("peglane hook"));
        assert_eq!(fs::read_dir(&claude)?.count(), 0);
        fs::remove_file(command)?;
        assert!(targets_in(Some(Agent::Codex), &folders, None, path, home.path()).is_err());
        assert!(targets_in(None, &folders, None, path, home.path()).is_err());
        Ok(())
    }

    #[test]
    fn private_claude_profile_receives_mcp_hooks_and_skill_only_when_selected() -> Result<()> {
        let home = tempfile::tempdir()?;
        let bin = home.path().join("agent bin");
        let path = bin.as_os_str();
        let claude = home.path().join(".claude-private");
        let codex = home.path().join(".codex");
        for dir in [&bin, &claude, &codex] {
            fs::create_dir(dir)?;
        }
        stub(&bin, Agent::Claude)?;
        stub(&bin, Agent::Codex)?;
        let folders = json!({"claude-code":claude,"codex":codex});
        assert_eq!(
            targets_in(None, &folders, None, path, home.path())?.len(),
            2
        );
        let targets = targets_in(Some(Agent::Claude), &folders, None, path, home.path())?;
        crate::setup::register(&targets)?;
        crate::skill::install(&targets)?;
        assert_eq!(
            fs::read_to_string(claude.join("mcp-args"))?.trim(),
            "mcp add --scope user peglane -- peglane mcp"
        );
        assert!(fs::read_to_string(claude.join("settings.json"))?.contains("peglane hook"));
        assert!(claude.join("skills/peglane/SKILL.md").is_file());
        assert_eq!(fs::read_dir(&codex)?.count(), 0);
        fs::rename(&claude, home.path().join("moved"))?;
        assert_eq!(snapshot_in(&folders, path)["claude-code"]["valid"], false);
        assert!(targets_in(Some(Agent::Claude), &folders, None, path, home.path()).is_err());
        assert!(!claude.try_exists()?);
        assert!(targets_in(Some(Agent::Codex), &folders, None, path, home.path()).is_ok());
        Ok(())
    }

    #[test]
    fn repeated_snapshots_do_not_scan_path_for_each_profile_or_poll() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dirs: Vec<_> = (0..50).map(|i| root.path().join(i.to_string())).collect();
        let path = env::join_paths(&dirs)?;
        let folders = json!({"codex":[dirs[0],dirs[1]]});
        let mut cache = None;
        let now = Instant::now();
        let mut poll = |at| describe(&folders, availability_at(&mut cache, &path, at));
        PATH_PROBES.set(0);
        let state = poll(now);
        assert_eq!(state["codex"]["installed"], false);
        assert_eq!(state["codex"]["folders"][0]["valid"], false);
        let expected = 2 * dirs.len() * if cfg!(windows) { 4 } else { 1 };
        assert_eq!(PATH_PROBES.get(), expected);
        fs::create_dir(&dirs[0])?;
        let next = poll(now + Duration::from_secs(2));
        assert_eq!(next["codex"]["folders"][0]["valid"], true);
        assert_eq!(next["codex"]["folders"][1]["valid"], false);
        assert_eq!(PATH_PROBES.get(), expected);
        let installed = stub(&dirs[0], Agent::Codex)?;
        assert_eq!(poll(now + PATH_TTL)["codex"]["installed"], true);
        assert!(PATH_PROBES.get() > expected);
        fs::remove_file(installed)?;
        assert_eq!(Agent::Codex.find_in(&path), None);
        assert_eq!(Agent::Codex.launcher_in(&path), None);
        assert_eq!(poll(now + PATH_TTL * 2)["codex"]["installed"], false);
        Ok(())
    }

    #[test]
    fn changed_path_bypasses_cached_availability() -> Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        fs::create_dir(&bin)?;
        stub(&bin, Agent::Codex)?;
        let mut cache = None;
        let now = Instant::now();
        let mut poll = |path: &Path| {
            describe(
                &Value::Null,
                availability_at(&mut cache, path.as_os_str(), now),
            )
        };
        assert_eq!(poll(root.path())["codex"]["installed"], false);
        assert_eq!(poll(&bin)["codex"]["installed"], true);
        Ok(())
    }

    #[test]
    fn snapshot_distinguishes_setup_and_launch_in_path_order() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("first");
        let last = root.path().join("last");
        fs::create_dir(&first)?;
        fs::create_dir(&last)?;
        let path = env::join_paths([&first, &last])?;
        let preferred = stub(&first, Agent::Codex)?;
        let other = stub(&last, Agent::Codex)?;
        #[cfg(windows)]
        {
            let bat = last.join("codex.bat");
            fs::rename(&other, &bat)?;
            let state = snapshot_in(&Value::Null, last.as_os_str());
            assert_eq!(state["codex"]["installed"], true);
            assert_eq!(state["codex"]["can_launch"], false);
            let script = last.join("codex.ps1");
            fs::write(&script, "")?;
            assert_eq!(Agent::Codex.find_in(&path), Some(preferred));
            assert_eq!(Agent::Codex.launcher_in(&path), Some(script));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(Agent::Codex.find_in(&path), Some(preferred.clone()));
            fs::set_permissions(&preferred, fs::Permissions::from_mode(0o600))?;
            let state = snapshot_in(&Value::Null, first.as_os_str());
            assert_eq!(state["codex"]["installed"], false);
            assert_eq!(state["codex"]["can_launch"], false);
            assert_eq!(Agent::Codex.launcher_in(&path), Some(other));
        }
        PATH_PROBES.set(0);
        let state = snapshot_in(&Value::Null, &path);
        assert_eq!(state["codex"]["installed"], true);
        assert_eq!(state["codex"]["can_launch"], true);
        // Windows skips remaining batch wrappers after finding the first one.
        assert_eq!(PATH_PROBES.get(), if cfg!(windows) { 5 + 8 } else { 2 + 2 });
        Ok(())
    }

    #[test]
    fn detects_only_executable_files_on_the_search_path() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("agent bin");
        fs::create_dir_all(root.path().join(".claude"))?;
        fs::create_dir(&bin)?;
        let path = env::join_paths([root.path(), &bin])?;
        let claude = bin.join(format!("claude{}", env::consts::EXE_SUFFIX));
        fs::create_dir(&claude)?;
        assert_eq!(Agent::Claude.find_in(&path), None);
        let codex = bin.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        fs::write(&codex, "")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::set_permissions(&codex, fs::Permissions::from_mode(0o600))?;
            assert_eq!(Agent::Codex.find_in(&path), None);
            fs::set_permissions(&codex, fs::Permissions::from_mode(0o700))?;
            fs::remove_dir(&claude)?;
            symlink(&codex, &claude)?;
            assert_eq!(Agent::Claude.find_in(&path), Some(claude));
        }
        assert_eq!(Agent::Codex.find_in(&path), Some(codex.clone()));
        fs::remove_file(codex)?;
        assert_eq!(Agent::Codex.find_in(&path), None);
        assert_eq!(Agent::Claude.find_in(&path), None);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn batch_wrappers_support_setup_and_powershell_scripts_support_launch() -> Result<()> {
        let bin = tempfile::tempdir()?;
        let path = bin.path().as_os_str();
        let wrapper = stub(bin.path(), Agent::Codex)?;
        let state = snapshot_in(&Value::Null, path);
        assert_eq!(state["codex"]["installed"], true);
        assert_eq!(state["codex"]["can_launch"], false);
        fs::remove_file(wrapper)?;
        fs::write(bin.path().join("codex.ps1"), "")?;
        let state = snapshot_in(&Value::Null, path);
        assert_eq!(state["codex"]["installed"], true);
        assert_eq!(state["codex"]["can_launch"], true);
        Ok(())
    }
}
