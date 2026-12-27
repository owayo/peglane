use anyhow::{Context, Result, ensure};
use peglane_net::{Config, PORT, new_key};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub fn read(home: &Path) -> Result<Value> {
    let path = home.join("settings.json");
    if !path.try_exists()? {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_slice(&fs::read(path)?).context("Invalid settings.json")?;
    ensure!(
        value["node_id"].is_string() && value["group_key"].is_string(),
        "Invalid node_id or group_key in settings.json"
    );
    ensure!(
        value["agent_folders"].is_null() || value["agent_folders"].is_object(),
        "Invalid agent_folders in settings.json"
    );
    Ok(value)
}

pub fn load(home: &Path) -> Result<Value> {
    let mut settings = json!({
        "node_id":Uuid::new_v4().to_string(),
        "os":std::env::consts::OS,
        "name":sysinfo::System::host_name().unwrap_or_else(|_|"Peglane".into()),
        "emoji":"",
        "language":"auto",
        "group_key":new_key()?,
        "manual_peers":[],"roots":[],"repos":[],
        "configured":false,"port":PORT,"discovery":true,"notify_waiting":false,
        "max_bytes":256*1024*1024u64,"templates":{},"accounts":{}
    });
    settings
        .as_object_mut()
        .unwrap()
        .extend(read(home)?.as_object().unwrap().clone());
    settings["os"] = json!(std::env::consts::OS);
    validate(&settings)?;
    save(home, &settings)?;
    Ok(settings)
}

pub fn save(home: &Path, s: &Value) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(home)?;
    serde_json::to_writer_pretty(&mut tmp, s)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(home.join("settings.json"))?;
    Ok(())
}

fn validate(s: &Value) -> Result<()> {
    ensure!(
        s["emoji"].as_str().is_some_and(peglane_net::valid_emoji),
        "Expected one emoji or an empty value"
    );
    for key in ["name", "node_id"] {
        ensure!(
            s[key].as_str().is_some_and(|s| !s.trim().is_empty()
                && s.len() <= 256
                && !s.chars().any(char::is_control)),
            "Invalid {key}"
        );
    }
    blake3::Hash::from_hex(s["group_key"].as_str().context("Missing group key")?)
        .context("Expected a 64-digit hex group key")?;
    for key in ["repos", "manual_peers", "roots"] {
        let _: Vec<String> = serde_json::from_value(s[key].clone())?;
    }
    for repo in s["repos"].as_array().unwrap() {
        peglane_core::validate_repo(repo.as_str().unwrap())?;
    }
    ensure!(
        matches!(s["language"].as_str(), Some("auto" | "ja" | "en")),
        "Invalid language"
    );
    ensure!(
        s["max_bytes"].as_u64().is_some_and(|x| x > 0),
        "Invalid attachment limit"
    );
    Ok(())
}

pub fn update(old: &Value, patch: &Value) -> Result<Value> {
    let mut next = old.clone();
    for key in [
        "name",
        "emoji",
        "language",
        "repos",
        "roots",
        "manual_peers",
        "group_key",
        "notify_waiting",
        "templates",
        "max_bytes",
        "accounts",
    ] {
        if let Some(v) = patch.get(key) {
            next[key] = v.clone();
        }
    }
    if next["group_key"] == "" {
        next["group_key"] = json!(new_key()?);
    }
    if patch.get("group_key").is_some() {
        next["configured"] = json!(true);
    }
    validate(&next)?;
    Ok(next)
}

pub fn network(home: &Path, s: &Value) -> Result<Config> {
    Ok(Config {
        node_id: s["node_id"].as_str().unwrap().into(),
        name: s["name"].as_str().unwrap().into(),
        emoji: s["emoji"].as_str().unwrap().into(),
        group_key: s["group_key"].as_str().unwrap().into(),
        port: serde_json::from_value(s["port"].clone())?,
        discovery: serde_json::from_value(s["discovery"].clone())?,
        manual_peers: serde_json::from_value(s["manual_peers"].clone())?,
        objects: home.join("objects"),
        max_bytes: s["max_bytes"].as_u64().unwrap(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_to_auto_and_preserves_saved_choices() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut settings = load(home.path())?;
        assert_eq!(settings["language"], "auto");
        for language in ["ja", "en", "auto"] {
            settings = update(&settings, &json!({"language":language}))?;
            save(home.path(), &settings)?;
            settings = load(home.path())?;
            assert_eq!(settings["language"], language);
        }
        assert!(update(&settings, &json!({"language":"fr"})).is_err());
        settings.as_object_mut().unwrap().remove("language");
        save(home.path(), &settings)?;
        assert_eq!(load(home.path())?["language"], "auto");
        Ok(())
    }

    #[test]
    fn emoji_is_optional_and_independent_of_identity_and_group_setup() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut old = load(home.path())?;
        old.as_object_mut().unwrap().remove("emoji");
        save(home.path(), &old)?;
        let settings = load(home.path())?;
        assert_eq!(settings["emoji"], "");
        let next = update(&settings, &json!({"emoji":"🐈‍⬛"}))?;
        save(home.path(), &next)?;
        let saved = load(home.path())?;
        assert_eq!(network(home.path(), &saved)?.emoji, "🐈‍⬛");
        for field in ["node_id", "name", "configured"] {
            assert_eq!(saved[field], old[field]);
        }
        assert!(update(&saved, &json!({"emoji":"🐱🐶"})).is_err());
        assert_eq!(update(&saved, &json!({"emoji":""}))?, settings);
        assert_eq!(
            update(&saved, &json!({"group_key":""}))?["configured"],
            true
        );
        Ok(())
    }
}
