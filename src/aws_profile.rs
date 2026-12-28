use crate::service::valid_name;
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn location(var: &str, file: &str) -> Result<PathBuf> {
    match std::env::var_os(var) {
        Some(p) => Ok(p.into()),
        None => {
            let home = std::env::var_os("HOME").context("HOME is not set")?;
            Ok(PathBuf::from(home).join(".aws").join(file))
        }
    }
}

fn files() -> Result<[PathBuf; 2]> {
    Ok([
        location("AWS_CONFIG_FILE", "config")?,
        location("AWS_SHARED_CREDENTIALS_FILE", "credentials")?,
    ])
}

fn header(line: &str) -> Option<&str> {
    let inner = line.trim_start().strip_prefix('[')?;
    Some(inner[..inner.find(']')?].trim())
}

fn profile(line: &str) -> Option<&str> {
    let inner = header(line)?;
    match inner.split_once(char::is_whitespace) {
        Some(("profile", name)) => Some(name.trim().trim_matches(['"', '\''])),
        Some(_) => None,
        None => Some(inner),
    }
}

fn source(line: &str) -> Option<&str> {
    let (key, value) = line.split_once('=')?;
    (key.trim() == "source_profile").then(|| value.trim())
}

fn has(text: &str, name: &str) -> bool {
    text.lines().any(|l| profile(l) == Some(name))
}

fn without(text: &str, name: &str) -> String {
    let mut inside = false;
    text.split_inclusive('\n')
        .filter(|line| {
            if header(line).is_some() {
                inside = profile(line) == Some(name);
            }
            !inside
        })
        .collect()
}

fn renamed(text: &str, from: &str, to: &str, config: bool) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let end = if line.ends_with('\n') { "\n" } else { "" };
            if profile(line) == Some(from) {
                let prefix = if config && to != "default" {
                    "profile "
                } else {
                    ""
                };
                format!("[{prefix}{to}]{end}")
            } else if source(line) == Some(from) {
                format!("source_profile = {to}{end}")
            } else {
                line.into()
            }
        })
        .collect()
}

fn users(text: &str, name: &str) -> Vec<String> {
    let mut current = None;
    let mut found = Vec::new();
    for line in text.lines() {
        if header(line).is_some() {
            current = profile(line);
        }
        if let (Some(p), true) = (current, source(line) == Some(name)) {
            found.push(p.to_string());
        }
    }
    found.retain(|p| p != name);
    found
}

fn write(path: &Path, text: &str, mode: u32) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn edit(paths: &[PathBuf; 2], change: impl Fn(&str, bool) -> String) -> Result<Vec<PathBuf>> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut backups = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let Some(old) = read(path)? else { continue };
        let new = change(&old, i == 0);
        if new == old {
            continue;
        }
        let real = fs::canonicalize(path)?;
        let mode = fs::metadata(&real)?.permissions().mode() & 0o777;
        let sibling = |suffix: &str| {
            let mut name = real.clone().into_os_string();
            name.push(suffix);
            PathBuf::from(name)
        };
        let backup = sibling(&format!(".acct-backup-{stamp}"));
        write(&backup, &old, 0o600)?;
        let tmp = sibling(&format!(".acct-tmp-{stamp}"));
        write(&tmp, &new, mode)?;
        fs::rename(&tmp, &real)?;
        backups.push(backup);
    }
    Ok(backups)
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow!(e).context(format!("cannot read {}", path.display()))),
    }
}

fn joined(paths: &[PathBuf; 2]) -> Result<String> {
    let mut all = String::new();
    for path in paths {
        all.push_str(&read(path)?.unwrap_or_default());
        all.push('\n');
    }
    Ok(all)
}

fn report(done: &str, backups: &[PathBuf]) {
    println!("{done}");
    for b in backups {
        println!("Backup: {}", b.display());
    }
}

pub fn rename(from: &str, to: &str) -> Result<()> {
    let backups = rename_in(&files()?, from, to)?;
    report(&format!("Renamed {from} to {to}"), &backups);
    Ok(())
}

pub fn remove(name: &str) -> Result<()> {
    let backups = remove_in(&files()?, name)?;
    report(&format!("Removed {name}"), &backups);
    Ok(())
}

fn rename_in(paths: &[PathBuf; 2], from: &str, to: &str) -> Result<Vec<PathBuf>> {
    valid_name(to).map_err(|e| anyhow!(e))?;
    let all = joined(paths)?;
    if !has(&all, from) {
        bail!("profile {from} not found");
    }
    if has(&all, to) {
        bail!("profile {to} already exists");
    }
    edit(paths, |text, config| renamed(text, from, to, config))
}

fn remove_in(paths: &[PathBuf; 2], name: &str) -> Result<Vec<PathBuf>> {
    let all = joined(paths)?;
    if !has(&all, name) {
        bail!("profile {name} not found");
    }
    let users = users(&all, name);
    if !users.is_empty() {
        bail!("profile {name} is used by {}", users.join(", "));
    }
    edit(paths, |text, _| without(text, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "[default]\nregion = a\n\n[profile one]\nregion = b\n\n\
        [profile child]\nsource_profile = one\n\n[sso-session one]\nsso_region = c\n";
    const CREDS: &str = "[one]\naws_access_key_id = K\n[two]\naws_access_key_id = L\n";

    fn setup(test: &str) -> (PathBuf, [PathBuf; 2]) {
        let dir = std::env::temp_dir().join(format!("acct-{test}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let paths = [dir.join("config"), dir.join("credentials")];
        write(&paths[0], CONFIG, 0o644).unwrap();
        write(&paths[1], CREDS, 0o600).unwrap();
        (dir, paths)
    }

    #[test]
    fn rename_changes_both_files_and_references_only() {
        let (dir, paths) = setup("rename");
        let backups = rename_in(&paths, "one", "new").unwrap();
        let config = fs::read_to_string(&paths[0]).unwrap();
        let creds = fs::read_to_string(&paths[1]).unwrap();
        assert_eq!(
            config,
            CONFIG
                .replace("[profile one]", "[profile new]")
                .replace("source_profile = one", "source_profile = new")
        );
        assert_eq!(creds, CREDS.replace("[one]", "[new]"));
        assert_eq!(fs::read_to_string(&backups[1]).unwrap(), CREDS);
        for p in [&paths[1], &backups[0], &backups[1]] {
            assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_has_no_profile_prefix() {
        let to_named = renamed("[default]\nregion = a\n", "default", "x", true);
        assert_eq!(to_named, "[profile x]\nregion = a\n");
        assert_eq!(
            renamed(&to_named, "x", "default", true),
            "[default]\nregion = a\n"
        );
    }

    #[test]
    fn remove_deletes_one_profile_and_keeps_the_rest() {
        let (dir, paths) = setup("remove");
        remove_in(&paths, "two").unwrap();
        assert_eq!(fs::read_to_string(&paths[0]).unwrap(), CONFIG);
        let creds = fs::read_to_string(&paths[1]).unwrap();
        assert_eq!(creds, "[one]\naws_access_key_id = K\n");
        remove_in(&paths, "child").unwrap();
        remove_in(&paths, "one").unwrap();
        assert_eq!(
            fs::read_to_string(&paths[0]).unwrap(),
            "[default]\nregion = a\n\n[sso-session one]\nsso_region = c\n"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refused_changes_leave_the_files_alone() {
        let (dir, paths) = setup("refuse");
        assert!(remove_in(&paths, "one").is_err());
        assert!(rename_in(&paths, "one", "two").is_err());
        assert!(rename_in(&paths, "none", "x").is_err());
        assert!(rename_in(&paths, "one", "a]b").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        assert_eq!(fs::read_to_string(&paths[0]).unwrap(), CONFIG);
        fs::remove_dir_all(dir).unwrap();
    }
}
