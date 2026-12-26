//! ユーザー単位で連携を設定する。フックの信頼設定は各クライアントに委ねる。
use crate::agents::{self, Agent, Target};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, value};

const EVENTS: [&str; 4] = ["SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"];

pub fn run(target: Option<&str>) -> Result<Value> {
    let only = match target {
        Some("claude") => Some(Agent::Claude),
        Some("codex") => Some(Agent::Codex),
        None => None,
        _ => bail!("Expected claude or codex"),
    };
    let mut folders = crate::daemon::saved_agent_folders()?;
    // 端末からの一時的な指定は保存済みの選択より優先する。
    for (var, agent) in [
        ("CLAUDE_CONFIG_DIR", Agent::Claude),
        ("CODEX_HOME", Agent::Codex),
    ] {
        if std::env::var_os(var).is_some() {
            folders[agent.provider()] = Value::Null;
        }
    }
    register(&agents::targets(only, &folders, None)?)
}

pub fn register(targets: &[Target]) -> Result<Value> {
    let mut result = json!({"ok": true});
    for target in targets {
        let message = match target.agent {
            Agent::Codex => codex(&target.folder)
                .map(|()| "Restart Codex and review the Peglane commands in /hooks."),
            Agent::Claude => claude(target),
        }
        .with_context(|| {
            format!(
                "Could not register MCP and hooks in {}",
                target.folder.display()
            )
        })?;
        result[target.agent.command()] = json!(message);
    }
    Ok(result)
}

fn claude(target: &Target) -> Result<&'static str> {
    let home = &target.folder;
    let path = home.join("settings.json");
    let settings = Config::read(&path)?;
    let hooks =
        json_hooks(&settings.text, "claude-code").context("Invalid Claude settings.json")?;
    // アカウントファイルを開かず、Claude 自身のユーザー単位の登録を使う。
    #[cfg(not(windows))]
    let mut claude = Command::new(&target.executable);
    #[cfg(windows)]
    let mut claude = if target
        .executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::ffi::OsStr::new("ps1")))
    {
        let ps = PathBuf::from(std::env::var_os("SystemRoot").context("Missing SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = Command::new(ps);
        command
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(&target.executable);
        command
    } else {
        Command::new(&target.executable)
    };
    if target.custom {
        claude.env("CLAUDE_CONFIG_DIR", home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        claude.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let output = claude
        .args([
            "mcp", "add", "--scope", "user", "peglane", "--", "peglane", "mcp",
        ])
        .stdin(Stdio::null())
        .output()
        .context("Could not run claude mcp add. Check that Claude Code is on PATH")?;
    let message = if output.status.success() {
        "Restart Claude Code to load the MCP server and hooks."
    } else if [&output.stdout, &output.stderr].iter().any(|bytes| {
        String::from_utf8_lossy(bytes)
            .to_ascii_lowercase()
            .contains("peglane already exists")
    }) {
        "Kept the existing peglane server. Verify it with claude mcp get peglane and restart Claude Code."
    } else {
        bail!(
            "claude mcp add failed ({}). Check claude mcp get peglane.",
            output.status
        );
    };
    settings.save(&hooks)?;
    Ok(message)
}

fn codex(home: &Path) -> Result<()> {
    let config = Config::read(&home.join("config.toml"))?;
    let mut doc = config
        .text
        .parse::<DocumentMut>()
        // The parse error can quote credentials from a nearby line.
        .map_err(|_| anyhow::anyhow!("Invalid Codex config.toml"))?;
    let servers = section(&mut doc, "mcp_servers")?;
    if let Some(existing) = servers.get("peglane") {
        let args = existing.get("args").and_then(Item::as_array);
        ensure!(
            existing.get("command").and_then(Item::as_str) == Some("peglane")
                && args.is_some_and(|a| {
                    a.len() == 1 && a.get(0).and_then(|arg| arg.as_str()) == Some("mcp")
                }),
            "A different server already uses mcp_servers.peglane"
        );
    } else {
        let mut server = Table::new();
        server["command"] = value("peglane");
        server["args"] = value(Array::from_iter(["mcp"]));
        servers.insert("peglane", Item::Table(server));
    }
    let hook_path = home.join("hooks.json");
    if hook_path.try_exists()? {
        let hooks = Config::read(&hook_path)?;
        let updated = json_hooks(&hooks.text, "codex").context("Invalid Codex hooks.json")?;
        hooks.save(&updated)?;
    } else {
        let hooks = section(&mut doc, "hooks")?;
        for event in EVENTS {
            let command = format!("peglane hook {event} --provider codex");
            let groups = hooks.entry(event).or_insert(value(Array::new()));
            // Codex accepts both [[hooks.Event]] and arrays of inline tables.
            if items(groups)
                .filter_map(|g| g.get("hooks"))
                .flat_map(items)
                .any(|h| h.get("command").and_then(Item::as_str) == Some(&command))
            {
                continue;
            }
            let mut handler = Table::new();
            handler["type"] = value("command");
            handler["command"] = value(command);
            let mut group = Table::new();
            group["hooks"] = value(Array::from_iter([handler.into_inline_table()]));
            if let Some(tables) = groups.as_array_of_tables_mut() {
                tables.push(group);
            } else {
                groups
                    .as_array_mut()
                    .context("Expected an array in Codex hooks")?
                    .push(group.into_inline_table());
            }
        }
    }
    config.save(&doc.to_string())
}

fn section<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut dyn TableLike> {
    doc.entry(name)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .with_context(|| format!("Expected a table for {name}"))
}

fn items(item: &Item) -> impl Iterator<Item = &Item> {
    (0..).map_while(|index| item.get(index))
}

fn json_hooks(text: &str, provider: &str) -> Result<String> {
    let mut doc: Value = if text.is_empty() {
        json!({})
    } else {
        serde_json::from_str(text)?
    };
    let hooks = doc
        .as_object_mut()
        .context("Expected an object")?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("Expected a hooks object")?;
    for event in EVENTS {
        let command = format!("peglane hook {event} --provider {provider}");
        let groups = hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .context("Expected a hook array")?;
        if !groups
            .iter()
            .filter_map(|g| g["hooks"].as_array())
            .flatten()
            .any(|h| h["command"] == command)
        {
            groups.push(json!({"hooks": [{"type":"command","command":command}]}));
        }
    }
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}

struct Config {
    path: PathBuf,
    text: String,
    exists: bool,
}

impl Config {
    fn read(path: &Path) -> Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(Self {
                path: path.canonicalize()?,
                text: fs::read_to_string(path)?,
                exists: true,
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self {
                path: path.to_owned(),
                text: String::new(),
                exists: false,
            }),
            Err(e) => Err(e.into()),
        }
    }

    fn save(self, updated: &str) -> Result<()> {
        if updated == self.text {
            return Ok(());
        }
        let dir = self
            .path
            .parent()
            .context("Missing configuration directory")?;
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        tmp.write_all(updated.as_bytes())?;
        tmp.as_file().sync_all()?;
        if self.exists {
            ensure!(
                fs::read_to_string(&self.path)? == self.text,
                "{} changed during setup. Please retry.",
                self.path.display()
            );
            tmp.persist(&self.path)?;
        } else {
            tmp.persist_noclobber(&self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_other_toml_entries_and_runs_once() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("config.toml");
        fs::write(
            &path,
            "# comment\n[mcp_servers.another]\ncommand = 'keep'\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = 'command'\ncommand = 'keep'\n",
        )?;
        codex(home.path())?;
        let first = fs::read_to_string(&path)?;
        assert!(first.contains("# comment"));
        let doc: DocumentMut = first.parse()?;
        assert_eq!(
            doc["mcp_servers"]["another"]["command"].as_str(),
            Some("keep")
        );
        assert_eq!(
            doc["mcp_servers"]["peglane"]["args"][0].as_str(),
            Some("mcp")
        );
        assert_eq!(
            doc["hooks"]["Stop"][0]["hooks"][0]["command"].as_str(),
            Some("keep")
        );
        assert_eq!(first.matches("peglane hook").count(), EVENTS.len());
        codex(home.path())?;
        assert_eq!(first, fs::read_to_string(path)?);
        Ok(())
    }

    #[test]
    fn merges_standalone_hooks_without_duplicates() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("hooks.json");
        fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"keep"}]}]}}"#,
        )?;
        codex(home.path())?;
        codex(home.path())?;
        let doc: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
        assert_eq!(doc["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(doc["hooks"]["Stop"][0]["hooks"][0]["command"], "keep");
        assert!(!fs::read_to_string(home.path().join("config.toml"))?.contains("peglane hook"));
        let claude = json_hooks(r#"{"model":"keep"}"#, "claude-code")?;
        assert_eq!(json_hooks(&claude, "claude-code")?, claude);
        assert!(claude.contains("peglane hook Stop --provider claude-code"));
        assert!(json_hooks(r#"{"hooks":false}"#, "claude-code").is_err());
        Ok(())
    }

    #[test]
    fn rejects_conflicts_and_concurrent_edits() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("config.toml");
        let other = "[mcp_servers.peglane]\ncommand='other'\n";
        fs::write(&path, other)?;
        assert!(codex(home.path()).is_err());
        assert_eq!(fs::read_to_string(&path)?, other);
        let previous = Config::read(&path)?;
        fs::write(&path, "broken = [")?;
        assert!(previous.save("new = true").is_err());
        assert!(codex(home.path()).is_err());
        assert_eq!(fs::read_to_string(path)?, "broken = [");
        Ok(())
    }
}
