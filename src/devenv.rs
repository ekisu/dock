use crate::{Workspace, ssh::Connection, transfer};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

// Stage only configuration, never the caller's .env, state or home directory.
pub fn stage(root: &Path, home: &Path, machine: Option<&str>) -> Result<tempfile::TempDir> {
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
    Ok(dir)
}

pub fn install(conn: &Connection, w: &Workspace, dir: tempfile::TempDir) -> Result<()> {
    transfer::copy(
        conn,
        w,
        true,
        false,
        dir.path().to_str().context("non-UTF8 staging path")?,
        ".",
    )?;
    ensure!(
        conn.session(w, Some(&["sh".into(), ".dock/bootstrap".into()]))?
            .status()?
            .success(),
        "devenv bootstrap failed"
    );
    Ok(())
}

pub fn auto_start(conn: &Connection, w: &Workspace) -> Result<Vec<String>> {
    let out = conn
        .session(
            w,
            Some(&["./dv".into(), "eval".into(), "dock.autoStart".into()]),
        )?
        .stderr(std::process::Stdio::inherit())
        .output()?;
    ensure!(out.status.success(), "cannot evaluate dock.autoStart");
    #[derive(serde::Deserialize)]
    struct Selection {
        #[serde(rename = "dock.autoStart")]
        names: Vec<String>,
    }
    let selection: Selection =
        serde_json::from_slice(&out.stdout).context("invalid devenv eval output")?;
    ensure!(
        selection.names.iter().all(|name| crate::id(name).is_ok()),
        "invalid process name in dock.autoStart"
    );
    Ok(selection.names)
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
            let root = staged.path();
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
}
