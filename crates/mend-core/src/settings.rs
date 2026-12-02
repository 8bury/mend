use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::model::{ModelId, ModelSpec};
use crate::{Dialect, Options, Tone};

pub const KEYS: [&str; 4] = ["tone", "dialect", "brazilian_rules", "model"];

pub const TONES: [Tone; 2] = [Tone::Casual, Tone::Formal];

pub const DIALECTS: [Dialect; 2] = [Dialect::American, Dialect::British];

const BRITISH_SPELLING: [&str; 3] = ["ca", "au", "in"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub tone: Tone,
    pub dialect: Dialect,
    pub brazilian_rules: bool,
    pub model: ModelId,
    pub shortcut: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tone: Tone::Casual,
            dialect: Dialect::American,
            brazilian_rules: true,
            model: ModelId::default(),
            shortcut: None,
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
        self.model.spec()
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

pub fn load(path: &Path) -> io::Result<Settings> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(error) => return Err(error),
    };
    Ok(parse(&text))
}

pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no parent directory", path.display()),
        )
    })?;
    fs::create_dir_all(parent)?;
    let staged = parent.join(format!(".{}.{}.next", file_name(path), std::process::id()));
    let written = fs::File::create(&staged).and_then(|mut file| {
        file.write_all(render(settings).as_bytes())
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
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "settings".into())
}

#[derive(Serialize)]
struct Stored<'a> {
    tone: &'a str,
    dialect: &'a str,
    brazilian_rules: bool,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    shortcut: Option<&'a str>,
}

fn render(settings: &Settings) -> String {
    let stored = Stored {
        tone: tone_name(settings.tone),
        dialect: dialect_name(settings.dialect),
        brazilian_rules: settings.brazilian_rules,
        model: settings.model.info().key,
        shortcut: settings.shortcut.as_deref(),
    };
    toml::to_string(&stored).expect("the settings table always serializes")
}

fn parse(text: &str) -> Settings {
    let defaults = Settings::default();
    let Ok(table) = toml::from_str::<toml::Table>(text) else {
        return defaults;
    };
    let text_of = |key: &str| table.get(key).and_then(toml::Value::as_str);
    let shortcut = text_of("shortcut")
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    Settings {
        tone: text_of("tone")
            .and_then(parse_tone)
            .unwrap_or(defaults.tone),
        dialect: text_of("dialect")
            .and_then(parse_saved_dialect)
            .unwrap_or(defaults.dialect),
        brazilian_rules: table
            .get("brazilian_rules")
            .and_then(toml::Value::as_bool)
            .unwrap_or(defaults.brazilian_rules),
        model: text_of("model")
            .and_then(ModelId::parse)
            .unwrap_or(defaults.model),
        shortcut,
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
            shortcut: Some("CTRL+ALT+M".into()),
        };
        save(&path, &settings).expect("saves the settings");
        assert_eq!(load(&path).expect("loads the settings"), settings);
        let text = fs::read_to_string(&path).expect("reads the settings file");
        assert_eq!(
            text,
            "tone = \"formal\"\ndialect = \"uk\"\nbrazilian_rules = false\nmodel = \"rules-only\"\nshortcut = \"CTRL+ALT+M\"\n"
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
        assert_eq!(
            settings,
            Settings {
                tone: Tone::Formal,
                dialect: Dialect::British,
                brazilian_rules: false,
                model: ModelId::RulesOnly,
                shortcut: None,
            }
        );
        assert!(settings.set("tone", "shouty").is_err());
        assert!(settings.set("dialect", "xx").is_err());
        assert!(settings.set("dialect", "ca").is_err());
        assert!(settings.set("brazilian_rules", "maybe").is_err());
        assert!(settings.set("model", "gpt-4").is_err());
        assert!(settings.set("shortcut", "ctrl+m").is_err());
        assert_eq!(settings.tone, Tone::Formal, "a failed set changes nothing");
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
            ModelId::GecT5Small
                .spec()
                .filter(|_| ModelId::GecT5Small.is_installed())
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
