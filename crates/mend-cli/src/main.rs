use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use mend_core::model::{ModelId, ModelSpec};
use mend_core::settings::{self, Settings};
use mend_core::user_words;
use mend_core::{Checker, Dialect, FixMode, Format, Issue, Options, Tone};

#[derive(Parser)]
#[command(
    name = "mend",
    version,
    about = "Local English spelling and grammar checking"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help = "Word list to read and write instead of the default one"
    )]
    words_file: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help = "Settings file to read and write instead of the default one"
    )]
    settings_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "List the issues in a file (or stdin); exits 1 when there are any")]
    Check {
        #[command(flatten)]
        common: Common,
        #[arg(long, help = "Print how long loading and checking took, on stderr")]
        timings: bool,
    },
    #[command(about = "Print the text with fixes applied; what was left goes to stderr")]
    Fix {
        #[command(flatten)]
        common: Common,
        #[arg(
            long,
            help = "Also take the first suggestion where there are several (never style issues)"
        )]
        all: bool,
    },
    #[command(about = "Manage the words Mend accepts without question")]
    Words {
        #[command(subcommand)]
        command: WordsCommand,
    },
    #[command(about = "Show or change the saved settings the other commands start from")]
    Settings {
        #[command(subcommand)]
        command: SettingsCommand,
    },
}

#[derive(Args)]
struct Common {
    #[arg(help = "File to read; stdin when omitted")]
    file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = FormatArg::Plain)]
    format: FormatArg,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Words to accept, comma-separated (names, jargon)"
    )]
    accept: Vec<String>,
    #[arg(
        long,
        help = "Keep capitalization and style warnings, whatever the settings say"
    )]
    formal: bool,
    #[arg(
        long,
        conflicts_with = "formal",
        help = "Drop capitalization and style warnings, whatever the settings say"
    )]
    casual: bool,
    #[arg(
        long,
        help = "Keep the Brazilian English rule pack, whatever the settings say"
    )]
    brazilian: bool,
    #[arg(
        long,
        conflicts_with = "brazilian",
        help = "Skip the Brazilian English rule pack, whatever the settings say"
    )]
    no_brazilian: bool,
    #[arg(
        long,
        value_enum,
        help = "English variant to follow, whatever the settings say"
    )]
    dialect: Option<DialectArg>,
    #[arg(
        long,
        help = "Skip the local ONNX grammar model, even when it is installed"
    )]
    no_model: bool,
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with = "no_model",
        help = "Directory holding the local ONNX grammar model"
    )]
    model_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum WordsCommand {
    #[command(about = "Print the words in the list")]
    List,
    #[command(about = "Add words to the list")]
    Add {
        #[arg(required = true, help = "Words to add")]
        words: Vec<String>,
    },
    #[command(about = "Remove words from the list")]
    Remove {
        #[arg(required = true, help = "Words to remove")]
        words: Vec<String>,
    },
    #[command(about = "Print the path of the list")]
    Path,
}

#[derive(Subcommand)]
enum SettingsCommand {
    #[command(about = "Print the settings in effect and the file they come from")]
    Show,
    #[command(
        about = "Set tone (casual or formal), dialect (us, uk, ca, au, in) or brazilian_rules (true or false)"
    )]
    Set {
        #[arg(help = "Setting to change: tone, dialect or brazilian_rules")]
        key: String,
        #[arg(help = "New value")]
        value: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Plain,
    Markdown,
}

impl From<FormatArg> for Format {
    fn from(f: FormatArg) -> Self {
        match f {
            FormatArg::Plain => Format::Plain,
            FormatArg::Markdown => Format::Markdown,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum DialectArg {
    Us,
    Uk,
}

impl From<DialectArg> for Dialect {
    fn from(d: DialectArg) -> Self {
        match d {
            DialectArg::Us => Dialect::American,
            DialectArg::Uk => Dialect::British,
        }
    }
}

impl Common {
    fn options(&self, saved: &Settings, words: Vec<String>) -> Options {
        let tone = if self.formal {
            Tone::Formal
        } else if self.casual {
            Tone::Casual
        } else {
            saved.tone
        };
        let brazilian_rules = if self.no_brazilian {
            false
        } else if self.brazilian {
            true
        } else {
            saved.brazilian_rules
        };
        let words = self
            .accept
            .iter()
            .filter(|word| !word.trim().is_empty())
            .cloned()
            .chain(words)
            .collect();
        Options {
            tone,
            dialect: self.dialect.map(Dialect::from).unwrap_or(saved.dialect),
            brazilian_rules,
            words,
            model: self.model(saved),
        }
    }

    fn model(&self, saved: &Settings) -> Option<ModelSpec> {
        if self.no_model {
            return None;
        }
        if let Some(dir) = &self.model_dir {
            return Some(ModelSpec {
                dir: dir.clone(),
                prefix: ModelId::GecT5Small.info().prefix.into(),
            });
        }
        saved.model_spec()
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("mend: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> io::Result<ExitCode> {
    let path = words_path(&cli);
    let settings_file = cli.settings_file.clone();
    match cli.command {
        Command::Check { common, timings } => {
            let text = read(common.file.clone())?;
            let words = load_words(path.as_deref())?;
            let saved = settings::load(&settings_path(&settings_file)?)?;
            let started = Instant::now();
            let mut checker = Checker::with_options(common.options(&saved, words));
            let loaded = started.elapsed();
            let issues = checker.check(&text, common.format.into());
            if timings {
                eprintln!(
                    "loaded in {loaded:?}, checked in {:?}",
                    started.elapsed() - loaded
                );
            }
            let color = io::stdout().is_terminal();
            let mut out = io::stdout().lock();
            for issue in &issues {
                writeln!(out, "{}", describe(&text, issue, color))?;
            }
            Ok(if issues.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::Fix { common, all } => {
            let text = read(common.file.clone())?;
            let mode = if all {
                FixMode::FirstSuggestion
            } else {
                FixMode::Safe
            };
            let words = load_words(path.as_deref())?;
            let saved = settings::load(&settings_path(&settings_file)?)?;
            let fixed = Checker::with_options(common.options(&saved, words)).fix(
                &text,
                common.format.into(),
                mode,
            );
            io::stdout().lock().write_all(fixed.text.as_bytes())?;
            let color = io::stderr().is_terminal();
            for issue in &fixed.remaining {
                eprintln!("{}", describe(&text, issue, color));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Words { command } => words(command, path),
        Command::Settings { command } => settings(command, &settings_path(&settings_file)?),
    }
}

fn words_path(cli: &Cli) -> Option<PathBuf> {
    cli.words_file.clone().or_else(user_words::default_path)
}

fn settings_path(explicit: &Option<PathBuf>) -> io::Result<PathBuf> {
    explicit
        .clone()
        .or_else(settings::default_path)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no settings location; pass --settings-file <PATH>",
            )
        })
}

fn load_words(path: Option<&Path>) -> io::Result<Vec<String>> {
    match path {
        Some(path) => user_words::load(path),
        None => Ok(Vec::new()),
    }
}

fn words(command: WordsCommand, path: Option<PathBuf>) -> io::Result<ExitCode> {
    match command {
        WordsCommand::Path => {
            let path = path.ok_or_else(no_path)?;
            writeln!(io::stdout().lock(), "{}", path.display())?;
        }
        WordsCommand::List => {
            let mut out = io::stdout().lock();
            for word in load_words(path.as_deref())? {
                writeln!(out, "{word}")?;
            }
        }
        WordsCommand::Add { words } => {
            let path = path.ok_or_else(no_path)?;
            let mut out = io::stdout().lock();
            for word in words {
                if user_words::add(&path, &word)? {
                    writeln!(out, "added {word}")?;
                } else {
                    writeln!(out, "{word} was already there")?;
                }
            }
        }
        WordsCommand::Remove { words } => {
            let path = path.ok_or_else(no_path)?;
            let mut out = io::stdout().lock();
            for word in words {
                if user_words::remove(&path, &word)? {
                    writeln!(out, "removed {word}")?;
                } else {
                    writeln!(out, "{word} was not there")?;
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn settings(command: SettingsCommand, path: &Path) -> io::Result<ExitCode> {
    let mut out = io::stdout().lock();
    match command {
        SettingsCommand::Show => {
            let saved = settings::load(path)?;
            writeln!(out, "file: {}", path.display())?;
            for line in describe_settings(&saved) {
                writeln!(out, "{line}")?;
            }
        }
        SettingsCommand::Set { key, value } => {
            let mut saved = settings::load(path)?;
            saved
                .set(&key, &value)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            settings::save(path, &saved)?;
            for line in describe_settings(&saved) {
                writeln!(out, "{line}")?;
            }
            writeln!(out, "saved {}", path.display())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn describe_settings(saved: &Settings) -> Vec<String> {
    let shortcut = saved.shortcut.clone().unwrap_or_else(|| "(none)".into());
    vec![
        format!("tone = {}", settings::tone_name(saved.tone)),
        format!("dialect = {}", settings::dialect_name(saved.dialect)),
        format!("brazilian_rules = {}", saved.brazilian_rules),
        format!("model = {}", saved.model.info().key),
        format!("shortcut = {shortcut}"),
    ]
}

fn no_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no word list location; pass --words-file <PATH>",
    )
}

fn read(file: Option<PathBuf>) -> io::Result<String> {
    match file {
        Some(path) => std::fs::read_to_string(path),
        None => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
    }
}

fn describe(text: &str, issue: &Issue, color: bool) -> String {
    let before = &text[..issue.range.start];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    let (bold, dim, reset) = if color {
        ("\x1b[1m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "")
    };
    let fixes = if issue.replacements.is_empty() {
        String::new()
    } else {
        let shown: Vec<String> = issue
            .replacements
            .iter()
            .take(3)
            .map(|r| {
                if r.is_empty() {
                    "(remove)".into()
                } else {
                    r.clone()
                }
            })
            .collect();
        format!(" -> {}", shown.join(", "))
    };
    format!(
        "{line}:{col} {bold}{}{reset} {:?}{fixes}  {dim}({}){reset}",
        issue.kind.name(),
        issue.original,
        issue.message.replace('\n', " "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Cli {
        Cli::parse_from(std::iter::once("mend").chain(args.iter().copied()))
    }

    fn common(args: &[&str]) -> Common {
        match parsed(args).command {
            Command::Check { common, .. } | Command::Fix { common, .. } => common,
            _ => panic!("expected check or fix"),
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        std::env::temp_dir()
            .join(format!("mend-cli-{name}-{}-{unique}", std::process::id()))
            .join("settings.toml")
    }

    #[test]
    fn the_saved_settings_are_the_defaults_for_check_and_fix() {
        let saved = Settings {
            tone: Tone::Formal,
            dialect: Dialect::British,
            brazilian_rules: false,
            ..Settings::default()
        };
        for args in [vec!["check"], vec!["fix"]] {
            let options = common(&args).options(&saved, Vec::new());
            assert_eq!(options.tone, Tone::Formal);
            assert_eq!(options.dialect, Dialect::British);
            assert!(!options.brazilian_rules);
        }
        let options = common(&["check"]).options(&Settings::default(), Vec::new());
        assert_eq!(options.tone, Tone::Casual);
        assert_eq!(options.dialect, Dialect::American);
        assert!(options.brazilian_rules);
    }

    #[test]
    fn explicit_flags_win_over_the_saved_settings() {
        let saved = Settings {
            tone: Tone::Casual,
            dialect: Dialect::American,
            brazilian_rules: true,
            ..Settings::default()
        };
        let options = common(&["check", "--formal", "--dialect", "uk", "--no-brazilian"])
            .options(&saved, Vec::new());
        assert_eq!(options.tone, Tone::Formal);
        assert_eq!(options.dialect, Dialect::British);
        assert!(!options.brazilian_rules);
        let saved = Settings {
            tone: Tone::Formal,
            dialect: Dialect::British,
            brazilian_rules: false,
            ..Settings::default()
        };
        let options = common(&["fix", "--casual", "--brazilian"]).options(&saved, Vec::new());
        assert_eq!(options.tone, Tone::Casual);
        assert_eq!(options.dialect, Dialect::British);
        assert!(options.brazilian_rules);
        let options = common(&["check", "--accept", "Pedrinho,,Ana"])
            .options(&Settings::default(), vec!["Zé".into()]);
        assert_eq!(
            options.words,
            vec!["Pedrinho".to_string(), "Ana".to_string(), "Zé".to_string()]
        );
    }

    #[test]
    fn the_model_is_used_unless_it_is_turned_off() {
        let options = common(&["check", "--no-model"]).options(&Settings::default(), Vec::new());
        assert_eq!(options.model, None);
        let rules = Settings {
            model: ModelId::RulesOnly,
            ..Settings::default()
        };
        assert_eq!(common(&["fix"]).options(&rules, Vec::new()).model, None);
        let gec = Settings {
            model: ModelId::GecT5Small,
            ..Settings::default()
        };
        let expected = ModelId::GecT5Small
            .is_installed()
            .then(|| ModelId::GecT5Small.spec())
            .flatten();
        assert_eq!(common(&["fix"]).options(&gec, Vec::new()).model, expected);
        let options =
            common(&["check", "--model-dir", "/nowhere/here"]).options(&rules, Vec::new());
        assert_eq!(
            options.model,
            Some(ModelSpec {
                dir: PathBuf::from("/nowhere/here"),
                prefix: "gec: ".into()
            })
        );
    }

    #[test]
    fn the_model_flags_conflict() {
        assert!(
            Cli::try_parse_from(["mend", "check", "--no-model", "--model-dir", "/nowhere"])
                .is_err()
        );
    }

    #[test]
    fn opposite_flags_are_rejected() {
        assert!(Cli::try_parse_from(["mend", "check", "--formal", "--casual"]).is_err());
        assert!(Cli::try_parse_from(["mend", "check", "--brazilian", "--no-brazilian"]).is_err());
    }

    #[test]
    fn settings_set_writes_what_show_and_check_read() {
        let file = temp_path("set");
        let dir = file
            .parent()
            .expect("the temp settings path has a directory")
            .to_path_buf();
        let name = file.to_str().expect("the temp settings path is text");
        let show = parsed(&["--settings-file", name, "settings", "show"]);
        let shown = settings_path(&show.settings_file).expect("the settings path");
        assert_eq!(
            settings::load(&shown).expect("a missing file is the defaults"),
            Settings::default()
        );
        assert_eq!(
            describe_settings(&Settings::default()),
            vec![
                "tone = casual",
                "dialect = us",
                "brazilian_rules = true",
                "model = gec-t5-small",
                "shortcut = (none)",
            ]
        );
        for (key, value) in [
            ("tone", "formal"),
            ("dialect", "uk"),
            ("brazilian_rules", "false"),
            ("model", "rules-only"),
        ] {
            let cli = parsed(&["--settings-file", name, "settings", "set", key, value]);
            run(cli).expect("sets the setting");
        }
        let saved = settings::load(&file).expect("reloads the settings");
        assert_eq!(saved.tone, Tone::Formal);
        assert_eq!(saved.dialect, Dialect::British);
        assert!(!saved.brazilian_rules);
        assert_eq!(saved.model, ModelId::RulesOnly);
        let cli = parsed(&["--settings-file", name, "check", "/dev/null"]);
        let options = match &cli.command {
            Command::Check { common, .. } => common.options(&saved, Vec::new()),
            _ => panic!("expected check"),
        };
        assert_eq!(options.tone, Tone::Formal);
        assert_eq!(options.dialect, Dialect::British);
        assert!(!options.brazilian_rules);
        std::fs::remove_dir_all(dir).expect("cleans up the temp settings file");
    }

    #[test]
    fn an_unknown_setting_names_the_ones_there_are() {
        let mut saved = Settings::default();
        let error = saved
            .set("shortcut", "ctrl+m")
            .expect_err("shortcut is not settable here");
        assert!(
            error.contains("tone, dialect, brazilian_rules, model"),
            "{error}"
        );
        let error = saved.set("dialect", "br").expect_err("br is not a dialect");
        assert!(error.contains("us, uk"), "{error}");
    }
}
