//! The desktop requests a launch explicitly. Card text never becomes a script.
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

pub(crate) fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut git = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        git.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let output = git
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())?
        .map(|s| s.trim().to_owned())
}

fn valid_slug(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_repo(repo: &str) -> bool {
    repo.split_once('/')
        .is_some_and(|(owner, name)| valid_slug(owner) && valid_slug(name))
}

fn github_slug(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/').to_ascii_lowercase();
    let path = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "https" | "ssh" | "git" | "http") {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?;
        if !matches!(
            host,
            "github.com" | "github.com:443" | "github.com:22" | "ssh.github.com:443"
        ) {
            return None;
        }
        path
    } else {
        url.strip_prefix("git@github.com:")?
    };
    let repo = path.strip_suffix(".git").unwrap_or(path);
    valid_repo(repo).then(|| repo.to_string())
}

pub(crate) fn origin(cwd: &Path) -> Option<String> {
    github_slug(&git(
        cwd,
        &["config", "--local", "--get", "remote.origin.url"],
    )?)
}

pub fn clone_path(settings: &Value, card: &Value) -> Result<PathBuf> {
    let roots = settings["roots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(Path::new)
        .filter(|p| p.is_absolute() && p.is_dir());
    let repo = card["repo"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if repo.is_empty() {
        ensure!(card["kind"] == "request", "Missing repository");
        if let Some(root) = roots.clone().next() {
            return Ok(root.to_path_buf());
        }
        // A request id is remote input. Never treat it as a path component.
        let id = card["id"].as_str().context("Missing request id")?;
        let cwd = crate::home()?
            .join("work")
            .join(blake3::hash(id.as_bytes()).to_hex().as_str());
        fs::create_dir_all(&cwd)?;
        return Ok(cwd);
    }
    ensure!(valid_repo(&repo), "Expected owner/repo");
    find_clone(roots, &repo, |root| fs::read_dir(root), origin)
}

fn find_clone<'a>(
    roots: impl Iterator<Item = &'a Path>,
    repo: &str,
    mut read_dir: impl FnMut(&Path) -> std::io::Result<fs::ReadDir>,
    mut resolve: impl FnMut(&Path) -> Option<String>,
) -> Result<PathBuf> {
    // Keep a bounded hint across launches, never a cached Git result. No
    // filesystem access or child process runs while holding this lock.
    static RENAMED: Mutex<VecDeque<(String, PathBuf)>> = Mutex::new(VecDeque::new());
    let hint = RENAMED
        .lock()
        .unwrap()
        .iter()
        .find(|(key, _)| key == repo)
        .map(|(_, path)| path.clone());
    let mut matches = |path: &Path| -> Result<bool> {
        Ok(path.is_dir()
            && path.join(".git").try_exists()?
            && resolve(path).as_deref() == Some(repo))
    };
    let name = repo.split_once('/').unwrap().1;
    let mut candidates = Vec::new();
    for root in roots {
        let direct = root.join(name);
        // Windows can strip trailing periods when resolving a path component.
        if !(cfg!(windows) && name.ends_with('.')) && matches(&direct)? {
            return Ok(direct);
        }
        // Check alternate case in this root before trying the next one.
        // A hint only changes the order among renamed siblings, and only
        // if it is still listed as a direct child of a configured root.
        let first = candidates.len();
        for entry in read_dir(root)? {
            let entry = entry?;
            let dir = entry.path();
            if dir == direct {
                continue;
            }
            if entry.file_name().eq_ignore_ascii_case(OsStr::new(name)) {
                if matches(&dir)? {
                    return Ok(dir);
                }
            } else if hint.as_ref() == Some(&dir) {
                candidates.insert(first, dir);
            } else {
                candidates.push(dir);
            }
        }
    }
    for dir in candidates {
        if matches(&dir)? {
            let mut hints = RENAMED.lock().unwrap();
            hints.retain(|(key, _)| key != repo);
            hints.push_front((repo.to_owned(), dir.clone()));
            hints.truncate(64);
            return Ok(dir);
        }
    }
    bail!("No clone of {repo} in configured roots")
}

fn expand(template: &str, values: &[(&str, &str)]) -> Result<String> {
    let mut text = String::new();
    let mut rest = template;
    while let Some((before, tail)) = rest.split_once('{') {
        text.push_str(before);
        let (key, after) = tail
            .split_once('}')
            .context("Incomplete launch placeholder")?;
        let value = values
            .iter()
            .find(|(k, _)| *k == key)
            .with_context(|| format!("Unknown launch placeholder {{{key}}}"))?
            .1;
        text.push_str(value);
        rest = after;
    }
    text.push_str(rest);
    ensure!(
        !text.chars().any(char::is_control),
        "Control character in launch argument"
    );
    Ok(text)
}

fn arguments(settings: &Value, card: &Value, holder: &Value) -> Result<Vec<String>> {
    let provider = holder["provider"].as_str().context("Missing provider")?;
    let id = card["id"].as_str().context("Missing card id")?;
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:/#".contains(&b)),
        "Invalid card id"
    );
    let repo = card["repo"].as_str().unwrap_or_default();
    let request = card["kind"] == "request";
    ensure!(
        (request && repo.is_empty()) || valid_repo(repo),
        "Invalid repository"
    );
    let number = card["number"].as_u64().unwrap_or_default();
    ensure!(request || number > 0, "Missing issue or PR number");
    let number = number.to_string();
    let templates = &settings["templates"];
    let (prompt_key, default_prompt) = if request {
        (
            "request_prompt",
            "peglane の依頼 {id} に着手してください。内容は MCP の task_get で読めます。",
        )
    } else if card["kind"] == "pr" {
        ("pr_prompt", "{repo} の PR {number} に対応して")
    } else {
        ("issue_prompt", "{repo} の Issue {number} に対応して")
    };
    // Prompt substitutions deliberately exclude titles, bodies and comments.
    let prompt = expand(
        templates[prompt_key].as_str().unwrap_or(default_prompt),
        &[("id", id), ("repo", repo), ("number", &number)],
    )?;
    let default: &[&str] = match provider {
        "claude-code" => &[
            "claude",
            "--session-id",
            "{session_id}",
            "-n",
            "{title}",
            "{prompt}",
        ],
        "codex" => &["codex", "{prompt}"],
        _ => bail!("Unsupported AI provider"),
    };
    let template = if templates[provider].is_null() {
        default.to_vec()
    } else {
        templates[provider]
            .as_array()
            .context("Launch template must be an argv array")?
            .iter()
            .map(|v| v.as_str().context("Expected string argument"))
            .collect::<Result<Vec<_>>>()?
    };
    ensure!(
        template
            .first()
            .is_some_and(|s| !s.is_empty() && !s.contains('{')),
        "Invalid executable"
    );
    let mut title: String = card["title"]
        .as_str()
        .unwrap_or(id)
        .chars()
        .filter(|c| !c.is_control())
        // Legacy Windows PowerShell reparses native arguments containing
        // embedded double quotes or a backslash before the closing quote.
        .map(|c| match c {
            '"' if cfg!(windows) => '”',
            '\\' if cfg!(windows) => '＼',
            _ => c,
        })
        .take(160)
        .collect();
    if title.starts_with('-') || title.is_empty() {
        title = format!("{id} {title}");
    }
    let values = [
        ("prompt", prompt.as_str()),
        ("id", id),
        ("repo", repo),
        ("number", &number),
        ("title", title.as_str()),
        (
            "session_id",
            holder["session"].as_str().context("Missing session")?,
        ),
    ];
    template.into_iter().map(|s| expand(s, &values)).collect()
}

pub fn start(settings: &Value, card: &Value, holder: &Value) -> Result<()> {
    let args = arguments(settings, card, holder)?;
    let run = holder["run_id"].as_str().context("Missing run id")?;
    let id = card["id"].as_str().context("Missing card id")?;
    let cwd = Path::new(holder["cwd"].as_str().context("Missing clone path")?);
    ensure!(cwd.is_absolute() && cwd.is_dir(), "Invalid clone path");
    terminal(cwd, run, id, &args)
}

#[cfg(windows)]
fn encoded_launch(cwd: &Path, run: &str, id: &str, args: &[String]) -> Result<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // Only a Base64 data literal is inserted in the fixed script. The second
    // encoding is PowerShell's UTF-16LE wire format and avoids wt's separator
    // parsing, even when the path or the title contains semicolons.
    const SCRIPT: &str = r#"
        $ErrorActionPreference = 'Stop'
        $data = [Convert]::FromBase64String('PAYLOAD')
        $job = ConvertFrom-Json -InputObject ([Text.Encoding]::UTF8.GetString($data))
        Set-Location -LiteralPath $job.cwd
        $env:PEGLANE_RUN = $job.run
        $env:PEGLANE_CARD = $job.card
        if ($job.home) { $env:PEGLANE_HOME = $job.home }
        $program = Get-Command -Name $job.program -CommandType Application,ExternalScript -All |
            Where-Object { $_.Extension -in '.exe','.ps1' -or $_.Path.EndsWith('.ps1') } |
            Select-Object -First 1
        if (-not $program) { throw 'Install an executable or PowerShell CLI for the selected agent.' }
        $argv = $job.argv
        & $program.Path @argv
    "#;
    let job = serde_json::json!({
        "program":args[0], "argv":args[1..], "cwd":cwd, "run":run, "card":id,
        "home":std::env::var("PEGLANE_HOME").ok()
    });
    let data = STANDARD.encode(serde_json::to_vec(&job)?);
    let script = SCRIPT.replace("PAYLOAD", &data);
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = STANDARD.encode(bytes);
    ensure!(
        encoded.len() < 30_000,
        "Launch command exceeds the Windows command line limit"
    );
    Ok(encoded)
}

#[cfg(windows)]
fn terminal(cwd: &Path, run: &str, id: &str, args: &[String]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
    let ps = PathBuf::from(std::env::var_os("SystemRoot").context("Missing SystemRoot")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let encoded = encoded_launch(cwd, run, id, args)?;
    let flags = [
        "-NoLogo",
        "-NoProfile",
        "-NoExit",
        "-EncodedCommand",
        &encoded,
    ];
    let alias = std::env::var_os("LOCALAPPDATA")
        .map(|path| PathBuf::from(path).join(r"Microsoft\WindowsApps\wt.exe"));
    let search = std::env::var_os("PATH").unwrap_or_default();
    let portable = std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("wt.exe"))
        .filter(|file| file.is_file());
    for wt in alias.into_iter().chain(portable) {
        if Command::new(wt)
            .creation_flags(CREATE_NO_WINDOW)
            .current_dir(cwd)
            .args(["-w", "new", "new-tab", "--inheritEnvironment", "-d", "."])
            .arg(&ps)
            .args(flags)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Command::new(ps)
        .creation_flags(CREATE_NEW_CONSOLE)
        .current_dir(cwd)
        .args(flags)
        .spawn()
        .context("Could not launch PowerShell")?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn shell_quote(text: &str) -> Result<String> {
    ensure!(
        !text.chars().any(char::is_control),
        "Control character in terminal command"
    );
    Ok(format!("'{}'", text.replace('\'', "'\\''")))
}

#[cfg(target_os = "macos")]
fn terminal(cwd: &Path, run: &str, id: &str, args: &[String]) -> Result<()> {
    // Terminal may already be running. Pass the environment in the new
    // session explicitly instead of relying on LaunchServices inheritance.
    let argv = args
        .iter()
        .map(|s| shell_quote(s))
        .collect::<Result<Vec<_>>>()?;
    let mut env = format!(
        "PEGLANE_RUN={} PEGLANE_CARD={}",
        shell_quote(run)?,
        shell_quote(id)?
    );
    if let Ok(home) = std::env::var("PEGLANE_HOME") {
        env.push_str(&format!(" PEGLANE_HOME={}", shell_quote(&home)?));
    }
    let script = format!(
        "cd {} && /usr/bin/env {} {}",
        shell_quote(cwd.to_str().context("Non-UTF8 path")?)?,
        env,
        argv.join(" ")
    );
    const OPEN: &str = r#"on run argv
        set cmd to item 1 of argv
        tell application "Terminal"
            activate
            do script cmd
        end tell
    end run"#;
    let result = Command::new("/usr/bin/osascript")
        .args(["-e", OPEN, &script])
        .output()?;
    ensure!(
        result.status.success(),
        "Terminal launch failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn terminal(_: &Path, _: &str, _: &str, _: &[String]) -> Result<()> {
    bail!("The desktop launcher supports Windows and macOS")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    #[test]
    fn powershell_receives_title_as_a_single_literal_argument() -> Result<()> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().join("仕事; workspace");
        fs::create_dir(&cwd)?;
        let title = "it's literal; $(throw 'unsafe') & more";
        let args = [
            "git".into(),
            "-c".into(),
            format!("test.title={title}"),
            "config".into(),
            "--get".into(),
            "test.title".into(),
        ];
        let encoded = encoded_launch(&cwd, "run", "R123", &args)?;
        assert!(!encoded.contains(';'));
        // Exercise the real argument transport with a read-only Git query.
        let result = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8(result.stdout)?.trim(), title);
        Ok(())
    }

    #[test]
    fn origin_must_be_github_and_exactly_owner_repo() {
        for url in [
            "git@github.com:Org/Repo.git",
            "https://user@github.com/Org/Repo/",
            "ssh://git@github.com/Org/Repo.git",
        ] {
            assert_eq!(github_slug(url).as_deref(), Some("org/repo"));
        }
        for url in [
            "git@github.com.example:org/repo",
            "https://github.com@evil.test/org/repo",
            "https://github.com/org/repo/sub",
            "git@github.com:org/..",
        ] {
            assert!(github_slug(url).is_none());
        }
    }

    #[test]
    fn selects_renamed_clone_by_origin_and_ignores_fork() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("README.md"), "ignored")?;
        for (dir, owner) in [("repo", "fork"), ("別の場所", "org")] {
            let path = root.path().join(dir);
            fs::create_dir(&path)?;
            git(&path, &["init", "-q"]).context("Git init failed")?;
            git(
                &path,
                &[
                    "remote",
                    "add",
                    "origin",
                    &format!("git@github.com:{owner}/repo.git"),
                ],
            )
            .context("Git remote failed")?;
        }
        let settings = json!({"roots":[root.path()]});
        let card = json!({"repo":"ORG/Repo"});
        assert_eq!(clone_path(&settings, &card)?, root.path().join("別の場所"));
        assert!(clone_path(&settings, &json!({"repo":"missing/repo"})).is_err());
        Ok(())
    }

    #[test]
    fn conventional_worktree_skips_directory_enumeration() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("project");
        fs::create_dir(&dir)?;
        fs::write(dir.join(".git"), "gitdir: ../worktrees/project")?;
        let mut probes = Vec::new();
        let found = find_clone(
            [root.path()].into_iter(),
            "org/project",
            |_| panic!("a direct match should not read the directory"),
            |path| {
                probes.push(path.to_owned());
                Some("org/project".to_owned())
            },
        )?;
        assert_eq!(found, dir);
        assert_eq!(probes, [dir]);
        assert_eq!(
            clone_path(&json!({"roots":[root.path()]}), &json!({"kind":"request"}))?,
            root.path()
        );
        Ok(())
    }

    #[test]
    fn renamed_hint_rechecks_origin_and_respects_current_roots() -> Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let roots = [first.path(), second.path()];
        let fork = first.path().join("widget");
        fs::create_dir_all(fork.join(".git"))?;
        for n in 0..50 {
            fs::create_dir_all(first.path().join(format!("copy-{n}")).join(".git"))?;
        }
        // Pick the last candidate on the first pass without depending on
        // read_dir returning the same order twice.
        let search = |roots: &[&Path], target: Option<&Path>| {
            let mut probes = Vec::new();
            let found = find_clone(
                roots.iter().copied(),
                "org/widget",
                |root| fs::read_dir(root),
                |path| {
                    probes.push(path.to_owned());
                    let hit = target.map_or(probes.len() == 51, |p| p == path);
                    let repo = if hit { "org/widget" } else { "other/widget" };
                    Some(repo.to_owned())
                },
            );
            (found, probes)
        };
        let (initial, probes) = search(&roots, None);
        let renamed = initial?;
        assert_eq!(probes.len(), 51);
        let (found, next) = search(&roots, Some(&renamed));
        assert_eq!(found?, renamed);
        assert_eq!(next, [fork, renamed.clone()]);
        assert!(search(&roots[1..], Some(&renamed)).0.is_err());
        assert!(search(&roots, Some(Path::new("no match"))).0.is_err());
        assert_eq!(search(&roots, Some(&renamed)).0?, renamed);
        fs::rename(renamed.join(".git"), renamed.join("old-git"))?;
        let (found, probes) = search(&roots, Some(&renamed));
        assert!(found.is_err());
        assert!(!probes.contains(&renamed));
        Ok(())
    }

    #[test]
    fn case_insensitive_name_precedes_renamed_hint_in_root_order() -> Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let roots = [first.path(), second.path()];
        let search = || {
            find_clone(
                roots.into_iter(),
                "org/example",
                |root| fs::read_dir(root),
                |_| Some("org/example".into()),
            )
        };
        let renamed = first.path().join("renamed");
        fs::create_dir_all(renamed.join(".git"))?;
        assert_eq!(search()?, renamed);
        let direct = second.path().join("example");
        fs::create_dir_all(direct.join(".git"))?;
        assert_eq!(search()?, direct);
        fs::create_dir_all(first.path().join("Example/.git"))?;
        let found = search()?;
        assert_eq!(found.parent(), Some(first.path()));
        assert!(
            found
                .file_name()
                .unwrap()
                .eq_ignore_ascii_case(OsStr::new("example"))
        );
        Ok(())
    }

    #[test]
    fn prompts_exclude_untrusted_text_and_do_not_reexpand_placeholders() -> Result<()> {
        let card =
            json!({"kind":"request","id":"R123","title":"{prompt} ' $(bad)","body":"secret"});
        let holder = json!({"provider":"claude-code","session":"abc"});
        let args = arguments(&Value::Null, &card, &holder)?;
        assert_eq!(args[4], "{prompt} ' $(bad)");
        assert!(args[5].contains("R123"));
        assert!(!args[5].contains("bad"));
        assert!(!args.join(" ").contains("secret"));
        let config =
            json!({"templates":{"request_prompt":"Read {id}","codex":["codex","{prompt}"]}});
        let codex = json!({"provider":"codex","session":"123"});
        assert_eq!(arguments(&config, &card, &codex)?, ["codex", "Read R123"]);
        assert!(
            arguments(
                &json!({"templates":{"request_prompt":"{body}"}}),
                &card,
                &codex
            )
            .is_err()
        );
        assert_eq!(shell_quote("it's $(bad)")?, "'it'\\''s $(bad)'");
        assert!(shell_quote("bad\ncommand").is_err());
        Ok(())
    }
}
