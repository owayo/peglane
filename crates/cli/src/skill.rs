//! Explicit, non-destructive installation from the desktop settings page.
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

const SKILL: &str = include_str!("../../../integrations/peglane/SKILL.md");

pub fn install(targets: &[crate::agents::Target]) -> Result<Value> {
    install_at(targets.iter().map(|t| t.folder.as_path()))
}

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            ensure!(
                meta.is_file() && !redirected(&meta),
                "Unsafe skill file: {}",
                path.display()
            );
            ensure!(
                meta.len() <= (SKILL.len() * 2) as u64
                    && fs::read_to_string(path)?.replace("\r\n", "\n")
                        == SKILL.replace("\r\n", "\n"),
                "Existing skill differs, kept {}",
                path.display()
            );
            Ok(false)
        }
    }
}

fn install_at<'a>(folders: impl IntoIterator<Item = &'a Path>) -> Result<Value> {
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    let mut staged = Vec::new();
    for folder in folders {
        let root = folder.join("skills");
        paths.push(root.join("peglane").join("SKILL.md"));
        // The two skill roots may be the same directory via a junction.
        fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        if !seen.insert(root.clone()) {
            continue;
        }
        let dir = root.join("peglane");
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let meta = dir.symlink_metadata()?;
                ensure!(
                    meta.is_dir() && !redirected(&meta),
                    "Unsafe skill directory: {}",
                    dir.display()
                );
            }
            Err(e) => return Err(e.into()),
        }
        let path = dir.join("SKILL.md");
        if absent(&path)? {
            let mut temp = NamedTempFile::new_in(&dir)?;
            temp.write_all(SKILL.as_bytes())?;
            temp.as_file().sync_all()?;
            staged.push((temp, path));
        }
    }
    ensure!(!paths.is_empty(), "No installed agent selected");
    // Check all roots for conflicts before installing any copy.
    for (temp, path) in staged {
        if let Err(e) = temp.persist_noclobber(&path)
            && (e.error.kind() != ErrorKind::AlreadyExists || absent(&path)?)
        {
            return Err(e.error.into());
        }
    }
    Ok(json!({"ok":true, "paths":paths}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_both(home: &Path) -> Result<Value> {
        install_at([
            home.join(".claude").as_path(),
            home.join(".codex").as_path(),
        ])
    }

    #[test]
    fn installs_both_copies_and_preserves_edits() -> Result<()> {
        let home = tempfile::tempdir()?;
        let first = install_both(home.path())?;
        assert_eq!(first, install_both(home.path())?);
        assert_eq!(first["paths"].as_array().unwrap().len(), 2);
        let claude = home.path().join(".claude/skills/peglane/SKILL.md");
        let codex = home.path().join(".codex/skills/peglane/SKILL.md");
        assert_eq!(fs::read_to_string(&claude)?, SKILL);
        assert_eq!(fs::read_to_string(&codex)?, SKILL);
        fs::remove_file(&claude)?;
        fs::write(&codex, "custom")?;
        assert!(install_both(home.path()).is_err());
        assert!(!claude.try_exists()?);
        assert_eq!(fs::read_to_string(codex)?, "custom");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn shared_roots_are_supported_but_redirected_files_are_rejected() -> Result<()> {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir()?;
        let claude = home.path().join(".claude/skills");
        let codex = home.path().join(".codex/skills");
        fs::create_dir_all(&claude)?;
        fs::create_dir_all(codex.parent().unwrap())?;
        symlink(&claude, &codex)?;
        install_both(home.path())?;
        let path = codex.join("peglane/SKILL.md");
        assert_eq!(fs::read_to_string(&path)?, SKILL);
        fs::remove_file(&path)?;
        symlink(home.path().join("missing"), &path)?;
        assert!(install_both(home.path()).is_err());
        assert!(path.is_symlink());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_skills_junction_is_preserved() -> Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let home = tempfile::tempdir()?;
        let claude = home.path().join(".claude/skills");
        let codex = home.path().join(".codex/skills");
        fs::create_dir_all(&claude)?;
        fs::create_dir_all(codex.parent().unwrap())?;
        let result = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_ROOT -ErrorAction Stop"])
            .env("TEST_LINK", &codex)
            .env("TEST_ROOT", &claude)
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let first = install_both(home.path())?;
        assert_eq!(first, install_both(home.path())?);
        assert_eq!(fs::read_to_string(codex.join("peglane/SKILL.md"))?, SKILL);
        assert_eq!(claude.canonicalize()?, codex.canonicalize()?);
        assert!(redirected(&codex.symlink_metadata()?));
        Ok(())
    }
}
