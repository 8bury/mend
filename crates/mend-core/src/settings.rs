use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::llm;
use crate::model::{ModelId, ModelSpec, Sensitivity};
use crate::{Dialect, Options, Tone};

pub const KEYS: [&str; 7] = [
    "tone",
    "dialect",
    "brazilian_rules",
    "model",
    "sensitivity",
    "llm_url",
    "llm_model",
];

pub const TONES: [Tone; 2] = [Tone::Casual, Tone::Formal];

pub const DIALECTS: [Dialect; 2] = [Dialect::American, Dialect::British];

pub const SENSITIVITIES: [Sensitivity; 3] = [
    Sensitivity::Relaxed,
    Sensitivity::Balanced,
    Sensitivity::Careful,
];

pub const DEFAULT_SHORTCUT: &str = "ctrl+alt+m";

pub const KEEP_HISTORY: &str = "keep_history";

const BRITISH_SPELLING: [&str; 3] = ["ca", "au", "in"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub tone: Tone,
    pub dialect: Dialect,
    pub brazilian_rules: bool,
    pub model: ModelId,
    pub sensitivity: Sensitivity,
    pub shortcut: Option<String>,
    pub keep_history: bool,
    pub llm_url: Option<String>,
    pub llm_model: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tone: Tone::Casual,
            dialect: Dialect::American,
            brazilian_rules: true,
            model: ModelId::default(),
            sensitivity: Sensitivity::default(),
            shortcut: None,
            keep_history: false,
            llm_url: None,
            llm_model: None,
        }
    }
}

impl Settings {
    pub fn options(&self, words: Vec<String>) -> Options {
        Options {
            tone: self.tone,
            dialect: self.dialect,
            brazilian_rules: self.brazilian_rules,
            words,
            model: self.model_spec(),
        }
    }

    pub fn model_spec(&self) -> Option<ModelSpec> {
        if self.model == ModelId::RulesOnly || !self.model.is_installed() {
            return None;
        }
        if self.model == ModelId::LocalLlm {
            let url = self.llm_url.as_deref().unwrap_or(llm::DEFAULT_URL);
            let name = self.llm_model.as_deref().unwrap_or(llm::DEFAULT_MODEL);
            return Some(ModelSpec::local_llm(url, name));
        }
        self.model
            .spec()
            .map(|spec| spec.with_sensitivity(self.sensitivity))
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "tone" => {
                self.tone = parse_tone(value)
                    .ok_or_else(|| format!("tone must be casual or formal, not {value:?}"))?
            }
            "dialect" => {
                self.dialect = parse_dialect(value).ok_or_else(|| {
                    format!("dialect must be one of {}, not {value:?}", dialect_names())
                })?
            }
            "brazilian_rules" => {
                self.brazilian_rules = parse_flag(value).ok_or_else(|| {
                    format!("brazilian_rules must be true or false, not {value:?}")
                })?
            }
            "model" => {
                self.model = ModelId::parse(value).ok_or_else(|| {
                    format!("model must be one of {}, not {value:?}", model_names())
                })?
            }
            "sensitivity" => {
                self.sensitivity = parse_sensitivity(value).ok_or_else(|| {
                    format!(
                        "sensitivity must be one of {}, not {value:?}",
                        sensitivity_names()
                    )
                })?
            }
            "llm_url" => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.llm_url = None;
                } else if llm::is_loopback_url(trimmed) {
                    self.llm_url = Some(trimmed.to_string());
                } else {
                    return Err(format!(
                        "llm_url must be a local http://127.0.0.1, localhost or [::1] URL, not {value:?}"
                    ));
                }
            }
            "llm_model" => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.llm_model = None;
                } else {
                    self.llm_model = Some(trimmed.to_string());
                }
            }
            other => {
                return Err(format!(
                    "unknown setting {other:?}; try one of {}",
                    KEYS.join(", ")
                ));
            }
        }
        Ok(())
    }
}

pub fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Casual => "casual",
        Tone::Formal => "formal",
    }
}

pub fn parse_tone(value: &str) -> Option<Tone> {
    let value = value.trim();
    TONES
        .into_iter()
        .find(|tone| tone_name(*tone).eq_ignore_ascii_case(value))
}

pub fn dialect_name(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::American => "us",
        _ => "uk",
    }
}

pub fn parse_dialect(value: &str) -> Option<Dialect> {
    let value = value.trim();
    DIALECTS
        .into_iter()
        .find(|dialect| dialect_name(*dialect).eq_ignore_ascii_case(value))
}

fn parse_saved_dialect(value: &str) -> Option<Dialect> {
    let value = value.trim();
    let british = BRITISH_SPELLING
        .iter()
        .any(|name| name.eq_ignore_ascii_case(value));
    if british {
        Some(Dialect::British)
    } else {
        parse_dialect(value)
    }
}

pub fn parse_flag(value: &str) -> Option<bool> {
    match value.trim().to_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn dialect_names() -> String {
    DIALECTS
        .into_iter()
        .map(dialect_name)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn sensitivity_name(sensitivity: Sensitivity) -> &'static str {
    match sensitivity {
        Sensitivity::Relaxed => "relaxed",
        Sensitivity::Balanced => "balanced",
        Sensitivity::Careful => "careful",
    }
}

pub fn parse_sensitivity(value: &str) -> Option<Sensitivity> {
    let value = value.trim();
    SENSITIVITIES
        .into_iter()
        .find(|sensitivity| sensitivity_name(*sensitivity).eq_ignore_ascii_case(value))
}

fn sensitivity_names() -> String {
    SENSITIVITIES
        .into_iter()
        .map(sensitivity_name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn model_names() -> String {
    ModelId::ALL
        .into_iter()
        .map(|id| id.info().key)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("mend").join("settings.toml"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub settings: Settings,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl Loaded {
    pub fn notes(&self) -> Vec<String> {
        let mut notes: Vec<String> = self.warnings.clone();
        if self.error.is_some() {
            notes.push("settings could not be read; using the defaults".to_string());
        }
        notes
    }
}

pub fn load(path: &Path) -> io::Result<Settings> {
    load_report(path).map(|loaded| loaded.settings)
}

pub fn load_report(path: &Path) -> io::Result<Loaded> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Loaded {
                settings: Settings::default(),
                warnings: Vec::new(),
                error: None,
            });
        }
        Err(error) => return Err(error),
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return Ok(Loaded {
                settings: Settings::default(),
                warnings: Vec::new(),
                error: Some("the file is not valid UTF-8".to_string()),
            });
        }
    };
    Ok(parse_report(&text))
}

pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    save_report(path, settings).map(|_notes| ())
}

pub fn save_report(path: &Path, settings: &Settings) -> io::Result<Vec<String>> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent directory", path.display()),
        )
    })?;
    fs::create_dir_all(parent)?;
    let mut notes = Vec::new();
    let mut table = base_table(path, &mut notes)?;
    table.insert(
        "tone".to_string(),
        toml::Value::String(tone_name(settings.tone).to_string()),
    );
    table.insert(
        "dialect".to_string(),
        toml::Value::String(dialect_name(settings.dialect).to_string()),
    );
    table.insert(
        "brazilian_rules".to_string(),
        toml::Value::Boolean(settings.brazilian_rules),
    );
    table.insert(
        "model".to_string(),
        toml::Value::String(settings.model.info().key.to_string()),
    );
    table.insert(
        "sensitivity".to_string(),
        toml::Value::String(sensitivity_name(settings.sensitivity).to_string()),
    );
    match settings.shortcut.as_deref() {
        Some(chord) => {
            table.insert(
                "shortcut".to_string(),
                toml::Value::String(chord.to_string()),
            );
        }
        None => {
            table.remove("shortcut");
        }
    }
    if settings.keep_history {
        table.insert(KEEP_HISTORY.to_string(), toml::Value::Boolean(true));
    } else {
        table.remove(KEEP_HISTORY);
    }
    match settings.llm_url.as_deref() {
        Some(url) => {
            table.insert("llm_url".to_string(), toml::Value::String(url.to_string()));
        }
        None => {
            table.remove("llm_url");
        }
    }
    match settings.llm_model.as_deref() {
        Some(name) => {
            table.insert(
                "llm_model".to_string(),
                toml::Value::String(name.to_string()),
            );
        }
        None => {
            table.remove("llm_model");
        }
    }
    let text = render(&table);
    let staged = parent.join(format!(".{}.{}.next", file_name(path), std::process::id()));
    let written = fs::File::create(&staged).and_then(|mut file| {
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
    });
    if let Err(error) = written {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    if let Err(error) = fs::rename(&staged, path) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    Ok(notes)
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

fn base_table(path: &Path, notes: &mut Vec<String>) -> io::Result<toml::Table> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(error) => return Err(error),
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) => {
            back_up(path, &bytes, "it is not valid UTF-8", notes)?;
            return Ok(toml::Table::new());
        }
    };
    match toml::from_str::<toml::Table>(text) {
        Ok(table) => Ok(table),
        Err(error) => {
            back_up(path, &bytes, &one_line(&error.to_string()), notes)?;
            Ok(toml::Table::new())
        }
    }
}

fn back_up(path: &Path, bytes: &[u8], reason: &str, notes: &mut Vec<String>) -> io::Result<()> {
    let backup = backup_path(path);
    fs::write(&backup, bytes)?;
    notes.push(format!(
        "{} could not be read ({reason}); kept a copy in {}",
        file_name(path),
        backup.display()
    ));
    Ok(())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "settings".into())
}

fn render(table: &toml::Table) -> String {
    let mut values = toml::Table::new();
    let mut sections = toml::Table::new();
    for (key, value) in table {
        let target = if matches!(value, toml::Value::Table(_)) {
            &mut sections
        } else {
            &mut values
        };
        target.insert(key.clone(), value.clone());
    }
    let mut text = toml::to_string(&values).expect("a table of settings values always serializes");
    if !sections.is_empty() {
        text.push_str(
            &toml::to_string(&sections).expect("a table of settings sections always serializes"),
        );
    }
    text
}

fn describe(value: &toml::Value) -> String {
    match value {
        toml::Value::String(text) => format!("{text:?}"),
        other => one_line(&other.to_string()),
    }
}

fn rejected(key: &str, expected: &str, value: &toml::Value, used: &str) -> String {
    format!(
        "{key} must be {expected}, not {} (using {used})",
        describe(value)
    )
}

fn saved_flag(value: &toml::Value) -> Option<bool> {
    match value {
        toml::Value::Boolean(flag) => Some(*flag),
        toml::Value::String(text) => parse_flag(text),
        toml::Value::Integer(number) => match number {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        _ => None,
    }
}

pub fn parse_report(text: &str) -> Loaded {
    let defaults = Settings::default();
    let table = match toml::from_str::<toml::Table>(text) {
        Ok(table) => table,
        Err(error) => {
            return Loaded {
                settings: defaults,
                warnings: Vec::new(),
                error: Some(one_line(&error.to_string())),
            };
        }
    };
    let mut warnings = Vec::new();
    let mut tone = defaults.tone;
    if let Some(value) = table.get("tone") {
        match value.as_str().and_then(parse_tone) {
            Some(parsed) => tone = parsed,
            None => warnings.push(rejected("tone", "casual or formal", value, tone_name(tone))),
        }
    }
    let mut dialect = defaults.dialect;
    if let Some(value) = table.get("dialect") {
        match value.as_str().and_then(parse_saved_dialect) {
            Some(parsed) => dialect = parsed,
            None => warnings.push(rejected(
                "dialect",
                "us or uk",
                value,
                dialect_name(dialect),
            )),
        }
    }
    let mut brazilian_rules = defaults.brazilian_rules;
    if let Some(value) = table.get("brazilian_rules") {
        match saved_flag(value) {
            Some(parsed) => brazilian_rules = parsed,
            None => {
                let used = if brazilian_rules { "true" } else { "false" };
                warnings.push(rejected("brazilian_rules", "true or false", value, used));
            }
        }
    }
    let mut model = defaults.model;
    if let Some(value) = table.get("model") {
        match value.as_str().and_then(ModelId::parse) {
            Some(parsed) => model = parsed,
            None => {
                let expected = format!("one of {}", model_names());
                warnings.push(rejected(
                    "model",
                    &expected,
                    value,
                    defaults.model.info().key,
                ));
            }
        }
    }
    let mut sensitivity = defaults.sensitivity;
    if let Some(value) = table.get("sensitivity") {
        match value.as_str().and_then(parse_sensitivity) {
            Some(parsed) => sensitivity = parsed,
            None => {
                let expected = format!("one of {}", sensitivity_names());
                warnings.push(rejected(
                    "sensitivity",
                    &expected,
                    value,
                    sensitivity_name(sensitivity),
                ));
            }
        }
    }
    let mut shortcut = None;
    if let Some(value) = table.get("shortcut") {
        match value.as_str() {
            Some(chord) if !chord.trim().is_empty() => shortcut = Some(chord.trim().to_string()),
            Some(_) => {}
            None => warnings.push(rejected(
                "shortcut",
                "a key chord like ctrl+alt+m",
                value,
                "the default",
            )),
        }
    }
    let mut keep_history = defaults.keep_history;
    if let Some(value) = table.get(KEEP_HISTORY) {
        match saved_flag(value) {
            Some(parsed) => keep_history = parsed,
            None => {
                let used = if keep_history { "true" } else { "false" };
                warnings.push(rejected(KEEP_HISTORY, "true or false", value, used));
            }
        }
    }
    let mut llm_url = None;
    if let Some(value) = table.get("llm_url") {
        match value.as_str() {
            Some(url) if url.trim().is_empty() => {}
            Some(url) if llm::is_loopback_url(url) => llm_url = Some(url.trim().to_string()),
            _ => warnings.push(rejected(
                "llm_url",
                "a local http://127.0.0.1, localhost or [::1] URL",
                value,
                "the default",
            )),
        }
    }
    let mut llm_model = None;
    if let Some(value) = table.get("llm_model") {
        match value.as_str() {
            Some(name) if !name.trim().is_empty() => llm_model = Some(name.trim().to_string()),
            Some(_) => {}
            None => warnings.push(rejected(
                "llm_model",
                "a model name like qwen3:0.6b",
                value,
                "the default",
            )),
        }
    }
    Loaded {
        settings: Settings {
            tone,
            dialect,
            brazilian_rules,
            model,
            sensitivity,
            shortcut,
            keep_history,
            llm_url,
            llm_model,
        },
        warnings,
        error: None,
    }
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
            "mend-settings-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("creates the temp directory");
        dir
    }

    #[test]
    fn round_trip_writes_and_reads_every_key() {
        let dir = temp_dir("round-trip");
        let path = dir.join("mend").join("settings.toml");
        let settings = Settings {
            tone: Tone::Formal,
            dialect: Dialect::British,
            brazilian_rules: false,
            model: ModelId::RulesOnly,
            sensitivity: Sensitivity::Careful,
            shortcut: Some("CTRL+ALT+M".into()),
            keep_history: true,
            llm_url: None,
            llm_model: None,
        };
        save(&path, &settings).expect("saves the settings");
        assert_eq!(load(&path).expect("loads the settings"), settings);
        let text = fs::read_to_string(&path).expect("reads the settings file");
        assert_eq!(
            text,
            "brazilian_rules = false\ndialect = \"uk\"\nkeep_history = true\nmodel = \"rules-only\"\nsensitivity = \"careful\"\nshortcut = \"CTRL+ALT+M\"\ntone = \"formal\"\n"
        );
        save(&path, &Settings::default()).expect("saves the defaults");
        assert_eq!(
            load(&path).expect("loads the settings"),
            Settings::default()
        );
        assert!(
            !fs::read_to_string(&path)
                .expect("reads the settings file")
                .contains("shortcut")
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_missing_file_loads_the_defaults() {
        let dir = temp_dir("missing");
        let path = dir.join("settings.toml");
        assert_eq!(
            load(&path).expect("a missing file is the defaults"),
            Settings::default()
        );
        assert!(!path.exists(), "loading never creates the file");
        assert!(!dir.join(".settings.toml").exists());
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("settings.toml");
        fs::write(&path, "dialect = \"uk\"\n").expect("writes a partial file");
        let settings = load(&path).expect("loads the partial file");
        assert_eq!(settings.dialect, Dialect::British);
        assert_eq!(settings.tone, Tone::Casual);
        assert!(settings.brazilian_rules);
        assert_eq!(settings.shortcut, None);
        fs::write(&path, "tone = \"formal\"\nbrazilian_rules = false\n")
            .expect("writes a partial file");
        let settings = load(&path).expect("loads the partial file");
        assert_eq!(settings.tone, Tone::Formal);
        assert!(!settings.brazilian_rules);
        assert_eq!(settings.dialect, Dialect::American);
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn dropped_variants_load_as_british_spelling() {
        let dir = temp_dir("dropped");
        let path = dir.join("settings.toml");
        for name in ["ca", "AU", "in"] {
            fs::write(&path, format!("dialect = \"{name}\"\n")).expect("writes an old variant");
            assert_eq!(
                load(&path).expect("loads the old variant").dialect,
                Dialect::British
            );
        }
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn invalid_values_fall_back_one_key_at_a_time() {
        let dir = temp_dir("invalid");
        let path = dir.join("settings.toml");
        fs::write(
            &path,
            "tone = \"shouty\"\ndialect = \"xx\"\nbrazilian_rules = \"maybe\"\nshortcut = 4\n",
        )
        .expect("writes an invalid file");
        assert_eq!(
            load(&path).expect("invalid values do not fail the load"),
            Settings::default()
        );
        fs::write(
            &path,
            "tone = \"formal\"\ndialect = \"nope\"\nbrazilian_rules = false\n",
        )
        .expect("writes a partly invalid file");
        let settings = load(&path).expect("invalid values do not fail the load");
        assert_eq!(settings.tone, Tone::Formal);
        assert_eq!(settings.dialect, Dialect::American);
        assert!(!settings.brazilian_rules);
        fs::write(&path, "tone = [\n").expect("writes a broken file");
        assert_eq!(
            load(&path).expect("a broken file does not fail the load"),
            Settings::default()
        );
        fs::write(&path, "tone = \"formal\"\nunknown = 1\n").expect("writes an unknown key");
        assert_eq!(
            load(&path).expect("unknown keys do not fail the load").tone,
            Tone::Formal
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn save_is_atomic_and_leaves_no_staging_file() {
        let dir = temp_dir("atomic");
        let path = dir.join("nested").join("settings.toml");
        let first = Settings {
            tone: Tone::Formal,
            ..Settings::default()
        };
        save(&path, &first).expect("saves into a directory it creates");
        assert!(dir.join("nested").is_dir());
        let mut listing: Vec<String> = fs::read_dir(dir.join("nested"))
            .expect("reads the staged directory")
            .map(|entry| {
                entry
                    .expect("reads an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        listing.sort();
        assert_eq!(listing, vec!["settings.toml".to_string()]);
        let second = Settings {
            dialect: Dialect::British,
            ..Settings::default()
        };
        save(&path, &second).expect("replaces the existing file");
        assert_eq!(load(&path).expect("loads the replaced file"), second);
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_broken_file_reports_the_error_and_keeps_the_file() {
        let dir = temp_dir("broken");
        let path = dir.join("settings.toml");
        let text =
            "tone = \"formal\"\ndialect = \"uk\"\nbrazilian_rules = false\nmodel = gec-t5-small\n";
        fs::write(&path, text).expect("writes a broken file");
        let loaded = load_report(&path).expect("a broken file does not fail the load");
        assert_eq!(
            loaded.settings,
            Settings::default(),
            "the defaults stay in memory"
        );
        assert!(loaded.error.is_some(), "the parse error is exposed");
        assert!(loaded.warnings.is_empty());
        assert!(!loaded.notes().is_empty());
        assert_eq!(
            fs::read_to_string(&path).expect("reads the broken file"),
            text,
            "loading never rewrites it"
        );
        assert_eq!(
            load(&path).expect("the plain loader stays lenient"),
            Settings::default()
        );
        assert!(
            !backup_path(&path).exists(),
            "loading never writes a backup"
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_file_that_is_not_utf8_loads_the_defaults_and_keeps_the_file() {
        let dir = temp_dir("not-utf8");
        let path = dir.join("settings.toml");
        let broken = b"\xff\xfe tone = \"formal\"\n".to_vec();
        fs::write(&path, &broken).expect("writes latin-1 bytes");
        let loaded = load_report(&path).expect("a file it cannot decode is not an io error");
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.error.is_some(), "the reason is exposed");
        assert!(loaded.notes().iter().any(|note| note.contains("defaults")));
        assert_eq!(
            load(&path).expect("the plain loader stays lenient"),
            Settings::default()
        );
        assert_eq!(
            fs::read(&path).expect("reads the file back"),
            broken,
            "loading never rewrites it"
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn save_keeps_a_backup_of_a_file_it_cannot_read() {
        let dir = temp_dir("backup");
        let path = dir.join("settings.toml");
        let broken = "tone = [\n";
        fs::write(&path, broken).expect("writes a broken file");
        let wanted = Settings {
            tone: Tone::Formal,
            ..Settings::default()
        };
        let notes = save_report(&path, &wanted).expect("saves over the broken file");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("settings.toml.bak"), "{notes:?}");
        assert_eq!(
            fs::read_to_string(backup_path(&path)).expect("reads the backup"),
            broken
        );
        assert_eq!(load(&path).expect("loads the new file"), wanted);
        save(&path, &Settings::default()).expect("saves over a readable file");
        assert_eq!(
            fs::read_to_string(backup_path(&path)).expect("the backup is not rewritten"),
            broken
        );
        let mut listing: Vec<String> = fs::read_dir(&dir)
            .expect("reads the directory")
            .map(|entry| {
                entry
                    .expect("reads an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        listing.sort();
        assert_eq!(
            listing,
            vec!["settings.toml".to_string(), "settings.toml.bak".to_string()]
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn quoted_and_numeric_flags_are_read_without_a_warning() {
        for (text, expected) in [
            ("brazilian_rules = \"false\"\n", false),
            ("brazilian_rules = \"TRUE\"\n", true),
            ("brazilian_rules = 0\n", false),
            ("brazilian_rules = 1\n", true),
            ("brazilian_rules = false\n", false),
        ] {
            let loaded = parse_report(text);
            assert_eq!(loaded.settings.brazilian_rules, expected, "{text}");
            assert!(loaded.warnings.is_empty(), "{text}");
            assert!(loaded.error.is_none(), "{text}");
        }
    }

    #[test]
    fn invalid_values_are_reported_as_warnings() {
        let loaded = parse_report(
            "tone = \"Shouty\"\ndialect = \"xx\"\nbrazilian_rules = \"maybe\"\nmodel = \"gpt\"\nshortcut = 4\n",
        );
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.error.is_none(), "a bad value is not a broken file");
        assert_eq!(loaded.warnings.len(), 5, "{:?}", loaded.warnings);
        for (index, key) in ["tone", "dialect", "brazilian_rules", "model", "shortcut"]
            .into_iter()
            .enumerate()
        {
            assert!(
                loaded.warnings[index].starts_with(key),
                "{:?}",
                loaded.warnings
            );
        }
        assert!(
            loaded.warnings[0].contains("\"Shouty\""),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings[2].contains("using true"),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings[3].contains("rules-only"),
            "{:?}",
            loaded.warnings
        );
        assert_eq!(loaded.notes(), loaded.warnings);
    }

    #[test]
    fn save_keeps_unknown_keys() {
        let dir = temp_dir("unknown");
        let path = dir.join("settings.toml");
        fs::write(
            &path,
            "tone = \"formal\"\nbackup_note = \"keep me\"\n[extra]\nflag = 1\n",
        )
        .expect("writes an extra key");
        save(&path, &Settings::default()).expect("saves the settings");
        assert_eq!(
            load(&path).expect("loads the saved file"),
            Settings::default()
        );
        let text = fs::read_to_string(&path).expect("reads the saved file");
        let table: toml::Table = toml::from_str(&text).expect("the saved file stays valid TOML");
        assert_eq!(
            table.get("backup_note").and_then(toml::Value::as_str),
            Some("keep me")
        );
        let extra = table.get("extra").and_then(toml::Value::as_table);
        assert_eq!(
            extra
                .and_then(|table| table.get("flag"))
                .and_then(toml::Value::as_integer),
            Some(1)
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn keys_parse_both_ways() {
        for tone in TONES {
            assert_eq!(parse_tone(tone_name(tone)), Some(tone));
        }
        for dialect in DIALECTS {
            assert_eq!(parse_dialect(dialect_name(dialect)), Some(dialect));
        }
        let names: Vec<&str> = DIALECTS.into_iter().map(dialect_name).collect();
        assert_eq!(names, vec!["us", "uk"]);
        assert_eq!(parse_dialect("au"), None);
        assert_eq!(parse_tone(" Casual "), Some(Tone::Casual));
        assert_eq!(parse_dialect("UK"), Some(Dialect::British));
        assert_eq!(parse_flag("on"), Some(true));
        assert_eq!(parse_flag("Off"), Some(false));
        assert_eq!(parse_flag("perhaps"), None);
    }

    #[test]
    fn set_reports_unknown_keys_and_bad_values() {
        let mut settings = Settings::default();
        settings.set("tone", "formal").expect("sets the tone");
        settings.set("dialect", "uk").expect("sets the dialect");
        settings
            .set("brazilian_rules", "off")
            .expect("sets the rules");
        settings.set("model", "NONE").expect("sets the model");
        settings
            .set("sensitivity", "careful")
            .expect("sets the sensitivity");
        assert_eq!(
            settings,
            Settings {
                tone: Tone::Formal,
                dialect: Dialect::British,
                brazilian_rules: false,
                model: ModelId::RulesOnly,
                sensitivity: Sensitivity::Careful,
                shortcut: None,
                keep_history: false,
                llm_url: None,
                llm_model: None,
            }
        );
        assert!(settings.set("tone", "shouty").is_err());
        assert!(settings.set("dialect", "xx").is_err());
        assert!(settings.set("dialect", "ca").is_err());
        assert!(settings.set("brazilian_rules", "maybe").is_err());
        assert!(settings.set("model", "gpt-4").is_err());
        assert!(settings.set("sensitivity", "max").is_err());
        assert!(settings.set("shortcut", "ctrl+m").is_err());
        assert!(
            settings.set(KEEP_HISTORY, "true").is_err(),
            "the hidden key is not settable"
        );
        assert_eq!(settings.tone, Tone::Formal, "a failed set changes nothing");
    }

    #[test]
    fn the_hidden_history_flag_round_trips_and_stays_out_of_the_keys() {
        assert!(!Settings::default().keep_history);
        assert!(!KEYS.contains(&KEEP_HISTORY), "the key is not listed");
        let dir = temp_dir("history");
        let path = dir.join("settings.toml");
        let wanted = Settings {
            keep_history: true,
            ..Settings::default()
        };
        save(&path, &wanted).expect("saves the flag");
        assert_eq!(load(&path).expect("loads the flag"), wanted);
        let text = fs::read_to_string(&path).expect("reads the settings file");
        assert!(text.contains("keep_history = true"), "{text}");
        save(&path, &Settings::default()).expect("saves the defaults");
        let text = fs::read_to_string(&path).expect("reads the settings file");
        assert!(
            !text.contains(KEEP_HISTORY),
            "a false flag is not written: {text}"
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn the_hidden_history_flag_survives_a_save_it_did_not_ask_for() {
        let dir = temp_dir("history-kept");
        let path = dir.join("settings.toml");
        fs::write(
            &path,
            "tone = \"formal\"\nkeep_history = true\nnote = \"mine\"\n",
        )
        .expect("writes a hand-made file");
        let mut saved = load(&path).expect("loads the hand-made file");
        assert!(saved.keep_history);
        saved.set("dialect", "uk").expect("sets the dialect");
        save(&path, &saved).expect("saves the file again");
        let text = fs::read_to_string(&path).expect("reads the settings file");
        assert!(text.contains("keep_history = true"), "{text}");
        assert!(text.contains("note = \"mine\""), "{text}");
        let reloaded = load(&path).expect("reloads the settings");
        assert!(reloaded.keep_history);
        assert_eq!(reloaded.dialect, Dialect::British);
        fs::write(&path, "keep_history = \"maybe\"\n").expect("writes a bad flag");
        let loaded = parse_report("keep_history = \"maybe\"\n");
        assert!(!loaded.settings.keep_history);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(
            loaded.warnings[0].starts_with(KEEP_HISTORY),
            "{:?}",
            loaded.warnings
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn options_carry_the_settings() {
        let settings = Settings {
            dialect: Dialect::British,
            brazilian_rules: false,
            ..Settings::default()
        };
        let options = settings.options(vec!["Pedrinho".into()]);
        assert_eq!(options.tone, Tone::Casual);
        assert_eq!(options.dialect, Dialect::British);
        assert!(!options.brazilian_rules);
        assert_eq!(options.words, vec!["Pedrinho".to_string()]);
        assert_eq!(
            options.model,
            ModelId::default()
                .spec()
                .filter(|_| ModelId::default().is_installed())
        );
    }

    #[test]
    fn the_rules_only_model_never_loads_files() {
        let settings = Settings {
            model: ModelId::RulesOnly,
            ..Settings::default()
        };
        assert_eq!(settings.model_spec(), None);
        assert_eq!(settings.options(Vec::new()).model, None);
    }

    #[test]
    fn a_saved_model_key_round_trips_and_falls_back() {
        let dir = temp_dir("model");
        let path = dir.join("settings.toml");
        fs::write(&path, "model = \"gec-t5-small-fp32\"\n").expect("writes a model");
        assert_eq!(
            load(&path).expect("loads the model").model,
            ModelId::GecT5SmallFull
        );
        fs::write(&path, "model = \"off\"\n").expect("writes an alias");
        assert_eq!(
            load(&path).expect("loads the alias").model,
            ModelId::RulesOnly
        );
        fs::write(&path, "model = \"gpt\"\n").expect("writes a bad model");
        assert_eq!(
            load(&path).expect("falls back on a bad model").model,
            Settings::default().model
        );
        fs::write(&path, "model = 3\n").expect("writes a bad type");
        assert_eq!(
            load(&path).expect("falls back on a bad type").model,
            Settings::default().model
        );
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }
}
