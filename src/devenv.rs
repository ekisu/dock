use crate::{Workspace, run, ssh::Connection, transfer};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Stdio};

pub struct Staged {
    dir: tempfile::TempDir,
    /// Identifies everything that gets installed: the project's files, the
    /// personal profile and Dock's own bootstrap.
    pub hash: String,
}

// Stage only configuration, never the caller's .env, state or home directory.
pub fn stage(root: &Path, home: &Path, machine: Option<&str>) -> Result<Staged> {
    let dir = tempfile::tempdir()?;
    for name in ["devenv.nix", "devenv.yaml", "devenv.lock"] {
        let src = root.join(name);
        if name != "devenv.nix" && !src.try_exists()? {
            continue;
        }
        ensure!(
            src.symlink_metadata().is_ok_and(|m| m.is_file()),
            "expected regular file {}",
            src.display()
        );
        fs::copy(src, dir.path().join(name))?;
    }
    fs::create_dir(dir.path().join(".dock"))?;
    let profile = home
        .join("profiles")
        .join(format!("{}.nix", machine.unwrap_or("default")));
    let dest = dir.path().join(".dock/machine.nix");
    if machine == Some("none") || (machine.is_none() && !profile.try_exists()?) {
        fs::write(dest, "{}")?;
    } else {
        ensure!(
            profile.is_file(),
            "missing machine profile {}",
            profile.display()
        );
        fs::copy(&profile, dest)?;
        eprintln!("dock: applying {}", profile.display());
    }
    // devenv automatically merges this remote-only module. The empty profile
    // lets the launcher always select remote, even for unmodified projects.
    fs::write(
        dir.path().join("devenv.local.nix"),
        r#"{
  imports = [ ./.dock/module.nix /nix/machine.nix ];
  profiles.remote.module = {};
}
"#,
    )?;
    for (name, data) in [
        ("dv", include_str!("devenv/dv")),
        (".dock/bootstrap", include_str!("devenv/bootstrap")),
        (".dock/module.nix", include_str!("devenv/module.nix")),
        (".dock/consumer.py", include_str!("devenv/consumer.py")),
        (".dock/opencode.py", include_str!("devenv/opencode.py")),
    ] {
        fs::write(dir.path().join(name), data)?;
    }
    let hash = fingerprint(dir.path())?;
    fs::write(dir.path().join(".dock/hash"), format!("{hash}\n"))?;
    Ok(Staged { dir, hash })
}

fn fingerprint(root: &Path) -> Result<String> {
    let mut files = vec![];
    for dir in [root.to_owned(), root.join(".dock")] {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut all = Sha256::new();
    for path in files {
        // Hash each file first, so content cannot move between files unseen.
        all.update(Sha256::digest(
            path.strip_prefix(root)?.as_os_str().as_encoded_bytes(),
        ));
        all.update(Sha256::digest(fs::read(&path)?));
    }
    Ok(hex::encode(all.finalize())[..8].to_owned())
}

/// Leaves the workspace directory with ./dv ready and dock.images pulled.
pub fn install(conn: &Connection, w: &Workspace, staged: Staged) -> Result<()> {
    let dir = staged.dir;
    transfer::copy(
        conn,
        w,
        true,
        false,
        dir.path().to_str().context("non-UTF8 staging path")?,
        ".",
    )?;
    run::setup(conn, w, &["sh", ".dock/bootstrap"])?;
    for image in list(conn, w, "dock.images")? {
        eprintln!("dock: pulling {image}");
        run::setup(conn, w, &["docker", "pull", "-q", &image])?;
    }
    Ok(())
}

fn list(conn: &Connection, w: &Workspace, option: &str) -> Result<Vec<String>> {
    let out = conn
        .session(w, Some(&["./dv".into(), "eval".into(), option.into()]))?
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()?;
    ensure!(out.status.success(), "cannot evaluate {option}");
    let mut value: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("invalid devenv eval output")?;
    serde_json::from_value(value[option].take()).with_context(|| format!("invalid {option}"))
}

/// Names and versions, to describe a template.
pub fn packages(conn: &Connection, w: &Workspace) -> Result<String> {
    let mut all = list(conn, w, "dock.contents")?;
    all.extend(list(conn, w, "dock.images")?);
    Ok(all.join(", "))
}

pub fn auto_start(conn: &Connection, w: &Workspace) -> Result<Vec<String>> {
    let names = list(conn, w, "dock.autoStart")?;
    ensure!(
        names.iter().all(|name| crate::id(name).is_ok()),
        "invalid process name in dock.autoStart"
    );
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_only_the_selected_profile_without_touching_the_project() -> Result<()> {
        let project = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let profiles = home.path().join("profiles");
        fs::create_dir(&profiles)?;
        fs::write(project.path().join("devenv.nix"), "{}")?;
        fs::write(project.path().join("devenv.local.nix"), "private-local")?;
        fs::write(project.path().join(".env"), "private")?;
        fs::write(profiles.join("default.nix"), "base")?;
        fs::write(profiles.join("other.nix"), "other")?;
        for (name, expected) in [
            (None, "base"),
            (Some("other"), "other"),
            (Some("none"), "{}"),
        ] {
            let staged = stage(project.path(), home.path(), name)?;
            let root = staged.dir.path();
            assert_eq!(
                fs::read_to_string(root.join(".dock/machine.nix"))?,
                expected
            );
            assert_eq!(fs::read_to_string(root.join("devenv.nix"))?, "{}");
            assert!(!root.join(".env").exists());
            assert!(!fs::read_to_string(root.join("devenv.local.nix"))?.contains("private-local"));
        }
        assert!(stage(project.path(), home.path(), Some("missing")).is_err());
        assert_eq!(
            fs::read_to_string(project.path().join("devenv.local.nix"))?,
            "private-local"
        );
        assert!(!project.path().join(".dock").exists());
        Ok(())
    }

    #[test]
    fn hash_follows_content_and_profile_but_not_location() -> Result<()> {
        let home = tempfile::tempdir()?;
        let hash = |files: &[(&str, &str)], machine| -> Result<String> {
            let project = tempfile::tempdir()?;
            for (name, data) in files {
                fs::write(project.path().join(name), data)?;
            }
            Ok(stage(project.path(), home.path(), machine)?.hash)
        };
        let base = [("devenv.nix", "{}"), ("devenv.lock", "1")];
        let first = hash(&base, None)?;
        assert_eq!(first.len(), 8);
        assert_eq!(first, hash(&base, None)?);
        assert_eq!(first, hash(&base, Some("none"))?);
        assert_ne!(first, hash(&[base[0], ("devenv.lock", "2")], None)?);
        assert_ne!(first, hash(&[("devenv.nix", "{ }"), base[1]], None)?);
        assert_ne!(first, hash(&[base[0]], None)?);
        fs::create_dir(home.path().join("profiles"))?;
        fs::write(home.path().join("profiles/default.nix"), "{ a = 1; }")?;
        assert_ne!(first, hash(&base, None)?);
        assert_eq!(first, hash(&base, Some("none"))?);
        Ok(())
    }
}
