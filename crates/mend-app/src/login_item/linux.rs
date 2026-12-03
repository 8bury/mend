use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const APP_ID: &str = "app.mend";
const MANAGED_MARK: &str = "X-Mend-Managed=true";

pub fn supported() -> bool {
    autostart_dir().is_some()
}

pub fn enabled() -> Result<bool, String> {
    enabled_in(&autostart_dir().ok_or_else(config_dir_unavailable)?)
}

pub fn set(on: bool) -> Result<(), String> {
    let directory = autostart_dir().ok_or_else(config_dir_unavailable)?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("could not locate the Mend executable: {error}"))?;
    set_in(&directory, on, &executable)
}

fn config_dir_unavailable() -> String {
    "the config directory is unavailable".into()
}

fn autostart_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|config| config.join("autostart"))
}

fn entry_path(directory: &Path) -> PathBuf {
    directory.join(format!("{APP_ID}.desktop"))
}

fn enabled_in(directory: &Path) -> Result<bool, String> {
    let path = entry_path(directory);
    match fs::read_to_string(&path) {
        Ok(entry) => Ok(starts(&entry)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

fn set_in(directory: &Path, on: bool, executable: &Path) -> Result<(), String> {
    let path = entry_path(directory);
    let existing = read(&path)?;
    if let Some(entry) = &existing
        && !ours(entry)
    {
        return Err(format!(
            "{} is not Mend's; edit or remove it yourself",
            path.display()
        ));
    }
    if on {
        write_atomically(&path, &entry(executable))
    } else if existing.is_some() {
        fs::remove_file(&path)
            .map_err(|error| format!("could not remove {}: {error}", path.display()))
    } else {
        Ok(())
    }
}

fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => return Ok(Some(String::new())),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", path.display())),
    }
    match fs::read_to_string(path) {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

fn ours(entry: &str) -> bool {
    entry
        .lines()
        .map(str::trim)
        .any(|line| line == MANAGED_MARK)
}

fn starts(entry: &str) -> bool {
    !entry.lines().map(str::trim).any(|line| {
        line.eq_ignore_ascii_case("Hidden=true")
            || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

fn entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Mend\nComment=Local English spelling and grammar checking\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n{MANAGED_MARK}\n",
        exec_argument(&executable.to_string_lossy())
    )
}

fn exec_argument(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn write_atomically(path: &Path, contents: &str) -> Result<(), String> {
    let directory = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let staged = directory.join(format!(".{APP_ID}.desktop.{}.next", std::process::id()));
    let written = fs::File::create(&staged).and_then(|mut file| {
        file.write_all(contents.as_bytes())
            .and_then(|()| file.sync_all())
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&staged);
        return Err(format!("could not write {}: {error}", staged.display()));
    }
    if let Err(error) = fs::rename(&staged, path) {
        let _ = fs::remove_file(&staged);
        return Err(format!("could not write {}: {error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "mend-autostart-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("creates the temp directory");
        dir
    }

    fn listing(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .expect("reads the directory")
            .map(|entry| {
                entry
                    .expect("reads an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_the_managed_entry() {
        let dir = temp_dir("write");
        let executable = Path::new("/home/a b/100%/mend");
        assert!(!enabled_in(&dir).expect("reads an absent entry"));
        set_in(&dir, true, executable).expect("writes the entry");
        let entry = fs::read_to_string(dir.join("app.mend.desktop")).expect("reads the entry");
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(
            entry.contains("\nExec=\"/home/a b/100%%/mend\"\n"),
            "{entry}"
        );
        assert!(entry.contains("\nX-Mend-Managed=true\n"), "{entry}");
        assert_eq!(listing(&dir), vec!["app.mend.desktop".to_string()]);
        assert!(enabled_in(&dir).expect("reads the entry"));
        set_in(&dir, true, executable).expect("rewrites the entry");
        assert_eq!(listing(&dir), vec!["app.mend.desktop".to_string()]);
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn reads_the_entry_the_desktop_would_start() {
        let dir = temp_dir("read");
        assert!(!enabled_in(&dir).expect("reads an absent entry"));
        fs::write(
            dir.join("app.mend.desktop"),
            format!("[Desktop Entry]\nExec=\"x\"\n{MANAGED_MARK}\n"),
        )
        .expect("writes a managed entry");
        assert!(enabled_in(&dir).expect("reads the entry"));
        fs::write(
            dir.join("app.mend.desktop"),
            format!("[Desktop Entry]\nExec=\"x\"\nHidden=true\n{MANAGED_MARK}\n"),
        )
        .expect("writes a hidden entry");
        assert!(!enabled_in(&dir).expect("reads the entry"));
        fs::write(
            dir.join("app.mend.desktop"),
            format!(
                "[Desktop Entry]\nExec=\"x\"\nX-GNOME-Autostart-enabled=false\n{MANAGED_MARK}\n"
            ),
        )
        .expect("writes a disabled entry");
        assert!(!enabled_in(&dir).expect("reads the entry"));
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn leaves_a_foreign_entry_alone() {
        let dir = temp_dir("foreign");
        let path = dir.join("app.mend.desktop");
        let theirs = "[Desktop Entry]\nType=Application\nName=Mend\nExec=\"/usr/bin/mend\"\n";
        fs::write(&path, theirs).expect("writes someone else's entry");
        assert!(set_in(&dir, true, Path::new("/opt/mend")).is_err());
        assert_eq!(fs::read_to_string(&path).expect("reads the entry"), theirs);
        assert!(set_in(&dir, false, Path::new("/opt/mend")).is_err());
        assert_eq!(fs::read_to_string(&path).expect("reads the entry"), theirs);
        assert!(
            enabled_in(&dir).expect("reads the entry"),
            "someone else's entry still starts Mend"
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn removes_only_its_own_entry() {
        let dir = temp_dir("remove");
        let executable = Path::new("/opt/mend");
        set_in(&dir, false, executable).expect("removing an absent entry is fine");
        set_in(&dir, true, executable).expect("writes the entry");
        set_in(&dir, false, executable).expect("removes the entry");
        assert!(!dir.join("app.mend.desktop").exists());
        assert!(!enabled_in(&dir).expect("reads an absent entry"));
        assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn an_absent_directory_is_created() {
        let dir = temp_dir("create");
        let nested = dir.join("autostart");
        set_in(&nested, true, Path::new("/opt/mend")).expect("creates the directory");
        assert!(nested.join("app.mend.desktop").is_file());
        assert_eq!(listing(&nested), vec!["app.mend.desktop".to_string()]);
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn exec_arguments_are_quoted_for_the_desktop_entry() {
        assert_eq!(exec_argument("/opt/mend"), "\"/opt/mend\"");
        assert_eq!(
            exec_argument("/a b/$me/`x`/\"y\"/100%"),
            "\"/a b/\\$me/\\`x\\`/\\\"y\\\"/100%%\""
        );
        assert_eq!(exec_argument("/a\\b"), "\"/a\\\\b\"");
    }
}
