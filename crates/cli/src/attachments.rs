//! Content-addressed files and explicit, commit-only Git transfers.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    process::Command,
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

fn open_regular(source: &Path) -> io::Result<File> {
    if !source.symlink_metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    File::open(source)
}

// None means the source exceeded the limit, possibly by growing mid-copy.
fn copy(mut file: File, target: &mut File, limit: u64) -> Result<Option<(String, u64)>> {
    if file.metadata()?.len() > limit {
        return Ok(None);
    }
    let mut digest = blake3::Hasher::new();
    let mut size = 0;
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > limit {
            return Ok(None);
        }
        digest.update(&buf[..n]);
        target.write_all(&buf[..n])?;
    }
    target.sync_all()?;
    Ok(Some((digest.finalize().to_hex().to_string(), size)))
}

pub fn add(home: &Path, path: &Path, limit: u64) -> Result<Value> {
    let name = path
        .file_name()
        .context("missing file name")?
        .to_string_lossy();
    let dir = home.join("objects");
    fs::create_dir_all(&dir)?;
    let mut temp = NamedTempFile::new_in(&dir)?;
    let (hash, size) = copy(open_regular(path)?, temp.as_file_mut(), limit)?
        .with_context(|| format!("attachment exceeds {limit} bytes"))?;
    temp.persist(dir.join(&hash))?;
    Ok(json!({ "name": name, "size": size, "hash": hash, "kind": "file" }))
}

pub fn save(home: &Path, attachment: &Value, destination: &Path, limit: u64) -> Result<()> {
    save_with_fetch(home, attachment, destination, limit, || {
        anyhow::bail!("attachment size or hash mismatch")
    })
}

pub fn save_with_fetch(
    home: &Path,
    attachment: &Value,
    destination: &Path,
    limit: u64,
    fetch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let hash = attachment["hash"].as_str().context("missing hash")?;
    ensure!(
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid hash"
    );
    let size = attachment["size"].as_u64().context("missing file size")?;
    ensure!(size <= limit, "attachment exceeds {limit} bytes");
    let dir = destination.parent().context("invalid destination")?;
    let source = home.join("objects").join(hash);
    let verified_copy = || -> Result<Option<NamedTempFile>> {
        let mut temp = NamedTempFile::new_in(dir)?;
        let file = match open_regular(&source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let verified = copy(file, temp.as_file_mut(), size)?
            .is_some_and(|(actual, length)| length == size && actual == hash);
        Ok(verified.then_some(temp))
    };
    // A failed copy is discarded before fetching. Never retry destination I/O errors.
    let temp = match verified_copy()? {
        Some(temp) => temp,
        None => {
            fetch()?;
            verified_copy()?.context("attachment size or hash mismatch")?
        }
    };
    // Never use the sender's file name as a path or overwrite an existing local file.
    temp.persist_noclobber(destination)?;
    Ok(())
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-optional-locks",
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .output()
        .context("cannot run git")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

fn commit(cwd: &Path, rev: &str) -> Result<String> {
    ensure!(
        !rev.is_empty() && !rev.starts_with('-'),
        "expected a revision"
    );
    git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

pub fn attach_git(home: &Path, cwd: &Path, range: Option<&str>, limit: u64) -> Result<Value> {
    let (base, tip) = if let Some(range) = range {
        let (a, b) = range.split_once("..").context("expected --range A..B")?;
        ensure!(
            !b.starts_with('.') && !b.contains(".."),
            "expected --range A..B"
        );
        (commit(cwd, a)?, commit(cwd, b)?)
    } else {
        let base = [
            "@{upstream}",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
            "refs/remotes/origin/master",
        ]
        .into_iter()
        .find_map(|rev| commit(cwd, rev).ok())
        .context("no upstream found, specify --range A..B")?;
        (base, commit(cwd, "HEAD")?)
    };
    let dirty = !git(cwd, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty();

    // Git advertises named refs only. Give even a raw B commit a temporary HEAD
    // without creating or deleting any refs in the user's repository.
    let dir = tempfile::tempdir()?;
    let repo = dir.path();
    let format = git(cwd, &["rev-parse", "--show-object-format"])?;
    let objects = git(
        cwd,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    )?;
    ensure!(
        !objects.contains(['\r', '\n']),
        "unsupported Git object directory"
    );
    git(
        repo,
        &[
            "init",
            "--bare",
            "--quiet",
            "--initial-branch=handoff",
            &format!("--object-format={format}"),
        ],
    )?;
    fs::write(repo.join("objects/info/alternates"), format!("{objects}\n"))?;
    git(repo, &["update-ref", "HEAD", &tip])?;
    git(
        repo,
        &[
            "bundle",
            "create",
            "handoff.bundle",
            "HEAD",
            &format!("^{base}"),
        ],
    )?;
    let mut result = add(home, &repo.join("handoff.bundle"), limit)?;
    result["kind"] = json!("git");
    result["tip"] = json!(tip);
    if dirty {
        result["warning"] = json!("Uncommitted changes are not included in the bundle.");
    }
    Ok(result)
}

pub fn fetch_git(
    home: &Path,
    cwd: &Path,
    card: &str,
    attachment: &Value,
    limit: u64,
) -> Result<String> {
    ensure!(attachment["kind"] == "git", "not a Git bundle");
    let tip = attachment["tip"]
        .as_str()
        .context("missing approved commit")?;
    ensure!(
        matches!(tip.len(), 40 | 64) && tip.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid commit ID"
    );
    let mut reference = format!("refs/peglane/{}/{tip}", card.replace(':', "-"));
    if git(cwd, &["check-ref-format", &reference]).is_err() {
        // Git rejects leading dots and "..". Canonical card IDs never contain '+',
        // so escaping each dot keeps the ref distinct without lengthening it.
        let id = peglane_core::canonical(card)?
            .replace(':', "-")
            .replace('.', "+");
        reference = format!("refs/peglane/{id}/{tip}");
        git(cwd, &["check-ref-format", &reference])?;
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("handoff.bundle");
    save(home, attachment, &path, limit)?;
    let bundle = path.to_str().context("invalid temporary path")?;
    git(cwd, &["bundle", "verify", "--quiet", bundle])?;
    let heads = git(cwd, &["bundle", "list-heads", bundle])?;
    ensure!(
        heads == format!("{tip} HEAD"),
        "bundle tip does not match approved commit"
    );
    // unbundle imports objects only. No FETCH_HEAD, branches, index, or worktree changes.
    git(cwd, &["bundle", "unbundle", bundle])?;
    ensure!(
        git(cwd, &["cat-file", "-t", tip])? == "commit",
        "bundle head is not a commit"
    );
    git(cwd, &["update-ref", "--no-deref", &reference, tip])?;
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_local_files_without_fetching_and_repairs_only_invalid_objects() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let objects = home.join("objects");
        fs::create_dir(&objects)?;
        let hash = blake3::hash(b"abc").to_hex().to_string();
        let meta = json!({"size":3,"hash":hash});
        let object = objects.join(&hash);
        for (name, content) in [
            ("missing", None),
            ("short", Some("ab")),
            ("long", Some("abcd")),
            ("corrupt", Some("xyz")),
            ("valid", Some("abc")),
        ] {
            if let Some(content) = content {
                fs::write(&object, content)?;
            }
            let out = home.join(name);
            let mut fetched = false;
            save_with_fetch(home, &meta, &out, 3, || {
                assert!(!out.try_exists()?);
                fetched = true;
                fs::write(&object, "abc")?;
                Ok(())
            })?;
            assert_eq!(fetched, name != "valid");
            assert_eq!(fs::read(out)?, b"abc");
        }
        let never = || -> Result<()> { panic!("unexpected fetch") };
        assert!(save_with_fetch(home, &meta, &home.join("valid"), 3, never).is_err());
        assert!(save_with_fetch(home, &meta, &home.join("absent/out"), 3, never).is_err());
        let out = home.join("failed");
        fs::write(&object, "xyz")?;
        assert!(save_with_fetch(home, &meta, &out, 2, never).is_err());
        assert!(save_with_fetch(home, &meta, &out, 3, || anyhow::bail!("offline")).is_err());
        assert!(save_with_fetch(home, &meta, &out, 3, || Ok(())).is_err());
        assert!(!out.try_exists()?);
        Ok(())
    }

    #[test]
    fn verifies_files_before_publication_and_never_clobbers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let source = home.join("日本語.txt");
        fs::write(&source, "abc")?;
        assert!(add(home, &source, 2).is_err());
        let mut meta = add(home, &source, 3)?;
        let out = home.join("out");
        save(home, &meta, &out, 3)?;
        assert_eq!(fs::read(&out)?, b"abc");
        assert!(save(home, &meta, &source, 3).is_err());
        let bad = home.join("bad");
        meta["size"] = json!(4);
        assert!(save(home, &meta, &bad, 4).is_err());
        meta["size"] = json!(3);
        fs::write(
            home.join("objects").join(meta["hash"].as_str().unwrap()),
            "xyz",
        )?;
        assert!(save(home, &meta, &bad, 3).is_err());
        meta["hash"] = json!("../日本語.txt");
        assert!(save(home, &meta, &bad, 3).is_err());
        assert!(!bad.try_exists()?);
        Ok(())
    }

    fn make_commit(cwd: &Path, text: &str) -> Result<String> {
        fs::write(cwd.join("file"), text)?;
        git(cwd, &["add", "file"])?;
        git(
            cwd,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--no-gpg-sign",
                "-m",
                text,
            ],
        )?;
        commit(cwd, "HEAD")
    }

    #[test]
    fn transfers_only_approved_commits_to_a_private_ref() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let src = home.join("source repo");
        let dst = home.join("target");
        git(home, &["init", "--initial-branch=main", "source repo"])?;
        let base = make_commit(&src, "base")?;
        git(home, &["clone", "--no-local", "source repo", "target"])?;
        let tip = make_commit(&src, "new")?;
        fs::write(src.join("file"), "dirty")?;
        let data = attach_git(home, &src, Some(&format!("{base}..{tip}")), 1024 * 1024)?;
        assert_eq!(data["tip"], tip);
        assert!(data["warning"].is_string());
        let mut mismatch = data.clone();
        mismatch["tip"] = json!(base);
        assert!(fetch_git(home, &dst, "R1", &mismatch, 1024 * 1024).is_err());
        let empty = home.join("empty");
        git(home, &["init", "empty"])?;
        assert!(fetch_git(home, &empty, "R1", &data, 1024 * 1024).is_err());
        assert_eq!(git(&empty, &["for-each-ref", "refs/peglane"])?, "");
        let reference = fetch_git(home, &dst, "gh:org/repo#8", &data, 1024 * 1024)?;
        assert_eq!(reference, format!("refs/peglane/gh-org/repo#8/{tip}"));
        let dotted = fetch_git(home, &dst, "gh:org/repo.name#8", &data, 1024 * 1024)?;
        assert_eq!(dotted, format!("refs/peglane/gh-org/repo.name#8/{tip}"));
        let dot = fetch_git(home, &dst, "gh:org/.github#8", &data, 1024 * 1024)?;
        let dots = fetch_git(home, &dst, "gh:org/..github#8", &data, 1024 * 1024)?;
        assert_ne!(reference, dot);
        assert_ne!(dot, dots);
        for name in [&reference, &dotted, &dot, &dots] {
            assert!(name.starts_with("refs/peglane/"));
            assert_eq!(commit(&dst, name)?, tip);
        }
        assert_eq!(commit(&dst, "HEAD")?, base);
        assert_eq!(fs::read_to_string(dst.join("file"))?, "base");
        assert_eq!(git(&dst, &["status", "--porcelain"])?, "");
        Ok(())
    }
}
