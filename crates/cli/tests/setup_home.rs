//! Keep the process environment and all agent settings local to the test.
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

#[test]
fn setup_checks_environment_overrides_before_registering_any_agent() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("peglane");
    let bin = root.path().join("bin");
    let claude = root.path().join("claude");
    let codex = root.path().join("codex");
    let saved = root.path().join("saved");
    for dir in [&home, &bin, &claude, &codex, &saved] {
        fs::create_dir(dir)?;
    }
    for agent in ["claude", "codex"] {
        #[cfg(windows)]
        fs::write(
            bin.join(format!("{agent}.cmd")),
            "@echo off\r\n> \"%CLAUDE_CONFIG_DIR%\\invoked\" echo invoked\r\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join(agent);
            fs::write(&path, "#!/bin/sh\n: > \"$CLAUDE_CONFIG_DIR/invoked\"\n")?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    let setup = |folder: &Path, target: Option<&str>| {
        Command::new(env!("CARGO_BIN_EXE_peglane"))
            .current_dir(root.path())
            .env("PATH", &bin)
            .env("PEGLANE_HOME", &home)
            .env("CODEX_HOME", &codex)
            .env("CLAUDE_CONFIG_DIR", folder)
            .arg("setup")
            .args(target)
            .arg("--json")
            .output()
    };
    for target in [Some("claude"), None] {
        let output = setup(&home, target)?;
        let reply: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(output.status.code(), Some(1), "{reply}");
        assert_eq!(reply["ok"], false);
        assert!(reply["reason"].as_str().unwrap().contains("Peglane"));
        assert_eq!(fs::read_dir(&home)?.count(), 0);
        assert_eq!(fs::read_dir(&codex)?.count(), 0);
    }

    let settings = json!({
        "node_id":"test", "group_key":"test", "agent_folders":{"claude-code":saved}
    })
    .to_string();
    fs::write(home.join("settings.json"), &settings)?;
    for _ in 0..2 {
        let output = setup(&claude, Some("claude"))?;
        assert!(output.status.success(), "{output:?}");
    }
    assert!(claude.join("invoked").is_file());
    let hooks = fs::read_to_string(claude.join("settings.json"))?;
    assert_eq!(hooks.matches("peglane hook SessionStart").count(), 1);
    assert_eq!(fs::read_dir(&saved)?.count(), 0);
    assert_eq!(fs::read_to_string(home.join("settings.json"))?, settings);
    Ok(())
}
