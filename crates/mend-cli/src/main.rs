use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use mend_core::history;
use mend_core::model::{ModelId, ModelSpec, Sensitivity, load_config};
use mend_core::settings::{self, Settings};
use mend_core::user_words;
use mend_core::{Checker, Dialect, FixMode, Fixed, Format, Issue, Options, Tone};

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
    #[arg(help = "File to read, or - for stdin; stdin when omitted")]
    file: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        value_name = "FORMAT",
        default_value_t = FormatArg::Plain,
        help = "How to read the text: plain, or markdown (skips code fences and inline code)"
    )]
    format: FormatArg,
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "WORDS",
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
    #[arg(
        long,
        value_name = "PREFIX",
        requires = "model_dir",
        help = "Prefix for a --model-dir model's input, over mend_config.json and the default"
    )]
    model_prefix: Option<String>,
    #[arg(
        long,
        value_name = "MODEL",
        conflicts_with_all = ["no_model", "model_dir"],
        help = "Grammar model key to run for this check (e.g. mend-v1-base, mend-v1-small, gec-t5-small, local-llm)"
    )]
    model: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Model sensitivity: relaxed, balanced, or careful"
    )]
    sensitivity: Option<SensitivityArg>,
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
    #[command(about = set_about())]
    Set {
        #[arg(help = set_key_help())]
        key: String,
        #[arg(help = "New value")]
        value: String,
    },
}

fn list(names: impl IntoIterator<Item = &'static str>) -> String {
    names.into_iter().collect::<Vec<_>>().join(", ")
}

fn set_about() -> String {
    format!(
        "Set tone ({}), dialect ({}), brazilian_rules (true or false), model ({}), sensitivity ({}), llm_url (local URL) or llm_model (model name)",
        list(settings::TONES.into_iter().map(settings::tone_name)),
        list(settings::DIALECTS.into_iter().map(settings::dialect_name)),
        list(ModelId::ALL.into_iter().map(|id| id.info().key)),
        list(
            settings::SENSITIVITIES
                .into_iter()
                .map(settings::sensitivity_name)
        ),
    )
}

fn set_key_help() -> String {
    format!("Setting to change: {}", list(settings::KEYS))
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

#[derive(Clone, Copy, ValueEnum)]
enum SensitivityArg {
    Relaxed,
    Balanced,
    Careful,
}

impl From<SensitivityArg> for Sensitivity {
    fn from(s: SensitivityArg) -> Self {
        match s {
            SensitivityArg::Relaxed => Sensitivity::Relaxed,
            SensitivityArg::Balanced => Sensitivity::Balanced,
            SensitivityArg::Careful => Sensitivity::Careful,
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
        let sensitivity = self
            .sensitivity
            .map(Sensitivity::from)
            .unwrap_or(saved.sensitivity);
        if let Some(dir) = &self.model_dir {
            let prefix = self
                .model_prefix
                .clone()
                .or_else(|| load_config(dir).and_then(|config| config.prefix))
                .unwrap_or_else(|| ModelId::GecT5Small.info().prefix.to_string());
            return Some(ModelSpec::seq2seq(dir.clone(), prefix).with_sensitivity(sensitivity));
        }
        if let Some(name) = &self.model
            && let Some(id) = ModelId::parse(name)
        {
            let mut overridden = saved.clone();
            overridden.model = id;
            overridden.sensitivity = sensitivity;
            return overridden.model_spec();
        }
        saved
            .model_spec()
            .map(|spec| spec.with_sensitivity(sensitivity))
    }
}

fn main() -> ExitCode {
    ExitCode::from(exit_code(run(Cli::parse())))
}

fn exit_code(result: io::Result<u8>) -> u8 {
    match result {
        Ok(code) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(error) => {
            let _ = writeln!(io::stderr(), "mend: {error}");
            2
        }
    }
}

fn run(cli: Cli) -> io::Result<u8> {
    let path = words_path(&cli);
    let settings_file = cli.settings_file.clone();
    match cli.command {
        Command::Check { common, timings } => {
            let text = read(common.file.clone())?;
            let words = load_words(path.as_deref())?;
            let saved = load_settings(&settings_path(&settings_file)?)?;
            let started = Instant::now();
            let options = common.options(&saved, words);
            let model = options.model.clone();
            let mut checker = Checker::with_options(options);
            let loaded = started.elapsed();
            let issues = checker.check(&text, common.format.into());
            if let Some(line) = model_warning(model.as_ref()) {
                note(&line)?;
            }
            if timings {
                let checked = started.elapsed() - loaded;
                note(&format!("loaded in {loaded:?}, checked in {checked:?}"))?;
            }
            let color = terminal_color(io::stdout().is_terminal());
            let mut out = io::stdout().lock();
            for issue in &issues {
                writeln!(out, "{}", describe(&text, issue, color))?;
            }
            Ok(if issues.is_empty() { 0 } else { 1 })
        }
        Command::Fix { common, all } => {
            let text = read(common.file.clone())?;
            let mode = if all {
                FixMode::FirstSuggestion
            } else {
                FixMode::Safe
            };
            let words = load_words(path.as_deref())?;
            let saved = load_settings(&settings_path(&settings_file)?)?;
            let options = common.options(&saved, words);
            let snapshot = snapshot(&options);
            let model = options.model.clone();
            let fixed = Checker::with_options(options).fix(&text, common.format.into(), mode);
            if let Some(line) = model_warning(model.as_ref()) {
                note(&line)?;
            }
            io::stdout().lock().write_all(fixed.text.as_bytes())?;
            if saved.keep_history {
                let _ = history::append(&recorded(&text, &fixed, mode, &snapshot));
            }
            let color = terminal_color(io::stderr().is_terminal());
            for issue in shifted_remaining(&fixed, mode) {
                note(&describe(&fixed.text, &issue, color))?;
            }
            Ok(0)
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
        Some(path) => user_words::load(path).map_err(|error| named(path, error)),
        None => Ok(Vec::new()),
    }
}

fn words(command: WordsCommand, path: Option<PathBuf>) -> io::Result<u8> {
    match command {
        WordsCommand::Path => {
            let path = path.ok_or_else(no_path)?;
            writeln!(io::stdout().lock(), "{}", path.display())?;
        }
        WordsCommand::List => {
            let path = path.ok_or_else(no_path)?;
            let mut out = io::stdout().lock();
            for word in load_words(Some(&path))? {
                writeln!(out, "{word}")?;
            }
        }
        WordsCommand::Add { words } => {
            let path = path.ok_or_else(no_path)?;
            let mut out = io::stdout().lock();
            for word in words {
                if user_words::add(&path, &word).map_err(|error| named(&path, error))? {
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
                if user_words::remove(&path, &word).map_err(|error| named(&path, error))? {
                    writeln!(out, "removed {word}")?;
                } else {
                    writeln!(out, "{word} was not there")?;
                }
            }
        }
    }
    Ok(0)
}

fn settings(command: SettingsCommand, path: &Path) -> io::Result<u8> {
    let mut out = io::stdout().lock();
    match command {
        SettingsCommand::Show => {
            let saved = load_settings(path)?;
            writeln!(out, "file: {}", path.display())?;
            for line in describe_settings(&saved) {
                writeln!(out, "{line}")?;
            }
        }
        SettingsCommand::Set { key, value } => {
            let loaded = settings::load_report(path)?;
            if let Some(error) = &loaded.error {
                return Err(broken_settings(path, error));
            }
            for line in settings_notes(&loaded) {
                note(&line)?;
            }
            let mut saved = loaded.settings;
            saved
                .set(&key, &value)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            for line in settings::save_report(path, &saved)? {
                note(&warning(&line))?;
            }
            for line in describe_settings(&saved) {
                writeln!(out, "{line}")?;
            }
            writeln!(out, "saved {}", path.display())?;
        }
    }
    Ok(0)
}

fn warning(note: &str) -> String {
    format!("mend: warning: {note}")
}

fn note(line: &str) -> io::Result<()> {
    writeln!(io::stderr().lock(), "{line}")
}

fn settings_notes(loaded: &settings::Loaded) -> Vec<String> {
    loaded.notes().iter().map(|note| warning(note)).collect()
}

fn load_settings(path: &Path) -> io::Result<Settings> {
    let loaded = settings::load_report(path)?;
    for line in settings_notes(&loaded) {
        note(&line)?;
    }
    Ok(loaded.settings)
}

fn broken_settings(path: &Path, error: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{} has a syntax error: {error}; fix it or delete it",
            path.display()
        ),
    )
}

fn model_warning(model: Option<&ModelSpec>) -> Option<String> {
    model?;
    let error = mend_core::model::load_error()?;
    Some(warning(&format!(
        "the GEC-T5 model could not load ({error}); using rules only"
    )))
}

fn describe_settings(saved: &Settings) -> Vec<String> {
    let model = if saved.model == ModelId::RulesOnly || saved.model.is_installed() {
        saved.model.info().key.to_string()
    } else {
        format!(
            "{} (not installed, using rules only)",
            saved.model.info().key
        )
    };
    let shortcut = match &saved.shortcut {
        Some(chord) => chord.clone(),
        None => format!("{} (default)", settings::DEFAULT_SHORTCUT),
    };
    let llm_url = match &saved.llm_url {
        Some(url) => url.clone(),
        None => format!("{} (default)", mend_core::llm::DEFAULT_URL),
    };
    let llm_model = match &saved.llm_model {
        Some(name) => name.clone(),
        None => format!("{} (default)", mend_core::llm::DEFAULT_MODEL),
    };
    let mut lines = vec![
        format!("tone = {}", settings::tone_name(saved.tone)),
        format!("dialect = {}", settings::dialect_name(saved.dialect)),
        format!("brazilian_rules = {}", saved.brazilian_rules),
        format!("model = {model}"),
        format!(
            "sensitivity = {}",
            settings::sensitivity_name(saved.sensitivity)
        ),
        format!("llm_url = {llm_url}"),
        format!("llm_model = {llm_model}"),
        format!("shortcut = {shortcut}"),
    ];
    if saved.keep_history {
        lines.push(format!("{} = true", settings::KEEP_HISTORY));
    }
    lines
}

fn no_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no word list location; pass --words-file <PATH>",
    )
}

fn named(path: &Path, error: io::Error) -> io::Error {
    let kind = error.kind();
    let reason = if kind == io::ErrorKind::InvalidData {
        "not valid UTF-8".to_string()
    } else {
        error.to_string()
    };
    io::Error::new(kind, format!("{}: {reason}", path.display()))
}

fn is_stdin(path: &Path) -> bool {
    path.as_os_str() == "-"
}

fn read(file: Option<PathBuf>) -> io::Result<String> {
    match file {
        Some(path) if is_stdin(&path) => read_stdin(),
        Some(path) => std::fs::read_to_string(&path).map_err(|error| named(&path, error)),
        None => read_stdin(),
    }
}

fn read_stdin() -> io::Result<String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| named(Path::new("stdin"), error))?;
    Ok(text)
}

fn use_color(terminal: bool, no_color: bool, dumb_terminal: bool) -> bool {
    terminal && !no_color && !dumb_terminal
}

fn terminal_color(terminal: bool) -> bool {
    use_color(
        terminal,
        std::env::var_os("NO_COLOR").is_some(),
        std::env::var_os("TERM").is_some_and(|term| term == "dumb"),
    )
}

fn snapshot(options: &Options) -> history::Snapshot {
    history::Snapshot {
        tone: settings::tone_name(options.tone).to_string(),
        dialect: settings::dialect_name(options.dialect).to_string(),
        brazilian_rules: options.brazilian_rules,
        model: model_name(options.model.as_ref()),
    }
}

fn model_name(spec: Option<&ModelSpec>) -> String {
    let Some(spec) = spec else {
        return ModelId::RulesOnly.info().key.to_string();
    };
    if spec.kind == mend_core::ModelKind::LocalLlm {
        return ModelId::LocalLlm.info().key.to_string();
    }
    ModelId::ALL
        .into_iter()
        .filter(|id| *id != ModelId::RulesOnly && *id != ModelId::LocalLlm)
        .find(|id| id.spec().is_some_and(|known| known.dir == spec.dir))
        .unwrap_or(ModelId::GecT5Small)
        .info()
        .key
        .to_string()
}

fn recorded(
    input: &str,
    fixed: &Fixed,
    mode: FixMode,
    snapshot: &history::Snapshot,
) -> history::Entry {
    let outcome = if fixed.applied.is_empty() {
        history::NO_ISSUES
    } else {
        history::APPLIED
    };
    let mut entry = history::Entry::new(history::CLI, input, outcome);
    entry.settings = snapshot.clone();
    entry.output = Some(fixed.text.clone());
    entry.issues = fixed
        .applied
        .iter()
        .map(|issue| history::Issue::applied(issue, replacement(issue, mode).unwrap_or_default()))
        .chain(
            fixed
                .remaining
                .iter()
                .map(|issue| history::Issue::of(issue, history::KEPT)),
        )
        .collect();
    entry.issues.sort_by_key(|issue| issue.start);
    entry
}

fn shifted_remaining(fixed: &Fixed, mode: FixMode) -> Vec<Issue> {
    let mut shifts: Vec<(usize, isize)> = fixed
        .applied
        .iter()
        .filter_map(|issue| {
            let with = replacement(issue, mode)?;
            Some((
                issue.range.start,
                with.len() as isize - issue.range.len() as isize,
            ))
        })
        .collect();
    shifts.sort_by_key(|(start, _)| *start);
    fixed
        .remaining
        .iter()
        .map(|issue| {
            let delta: isize = shifts
                .iter()
                .filter(|(start, _)| *start < issue.range.start)
                .map(|(_, delta)| *delta)
                .sum();
            let start = issue.range.start.saturating_add_signed(delta);
            let mut moved = issue.clone();
            moved.range = start..start + issue.range.len();
            moved
        })
        .collect()
}

fn replacement(issue: &Issue, mode: FixMode) -> Option<&str> {
    match mode {
        FixMode::Safe => issue.preselected(),
        FixMode::FirstSuggestion if !issue.kind.is_style() => {
            issue.replacements.first().map(String::as_str)
        }
        FixMode::FirstSuggestion => None,
    }
}

fn position(text: &str, at: usize) -> (usize, usize) {
    let before = text.get(..at).unwrap_or(text);
    (
        before.matches('\n').count() + 1,
        before.rsplit('\n').next().unwrap_or("").chars().count() + 1,
    )
}

fn describe(text: &str, issue: &Issue, color: bool) -> String {
    let (line, col) = position(text, issue.range.start);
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
        "{line}:{col} {bold}{}[{}]{reset} {:?}{fixes}  {dim}({}){reset}",
        issue.kind.name(),
        issue.rule,
        issue.original,
        issue.message.replace('\n', " "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = temp_path(name)
            .parent()
            .expect("the temp settings path has a directory")
            .to_path_buf();
        std::fs::create_dir_all(&dir).expect("creates the temp directory");
        dir
    }

    fn temp_file(name: &str, text: &str) -> PathBuf {
        let file = temp_dir(name).join("settings.toml");
        std::fs::write(&file, text).expect("writes the settings file");
        file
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
            Some(ModelSpec::seq2seq(PathBuf::from("/nowhere/here"), "gec: "))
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
    fn a_model_directory_takes_its_prefix_from_the_flag_the_config_or_the_default() {
        let dir = temp_dir("model-prefix").join("model");
        std::fs::create_dir_all(&dir).expect("creates the model directory");
        let path = dir.to_str().expect("the temp model path is text");
        let settings = Settings::default();
        let default = ModelId::GecT5Small.info().prefix;
        let options = common(&["check", "--model-dir", path]).options(&settings, Vec::new());
        assert_eq!(options.model.expect("a model").prefix, default);
        std::fs::write(dir.join("mend_config.json"), r#"{"prefix":"fix this: "}"#)
            .expect("writes the model config");
        let options = common(&["check", "--model-dir", path]).options(&settings, Vec::new());
        assert_eq!(options.model.expect("a model").prefix, "fix this: ");
        let options = common(&["check", "--model-dir", path, "--model-prefix", "custom: "])
            .options(&settings, Vec::new());
        assert_eq!(options.model.expect("a model").prefix, "custom: ");
        std::fs::write(dir.join("mend_config.json"), "not json").expect("writes a broken config");
        let options = common(&["check", "--model-dir", path]).options(&settings, Vec::new());
        assert_eq!(
            options.model.expect("a model").prefix,
            default,
            "a config that does not parse falls back to the default prefix"
        );
        std::fs::remove_dir_all(dir.parent().expect("has a directory")).expect("cleans up");
    }

    #[test]
    fn the_model_prefix_needs_a_model_directory() {
        assert!(Cli::try_parse_from(["mend", "check", "--model-prefix", "gec: "]).is_err());
        assert!(
            Cli::try_parse_from([
                "mend",
                "check",
                "--no-model",
                "--model-dir",
                "/nowhere",
                "--model-prefix",
                "gec: ",
            ])
            .is_err()
        );
        let help = command_help("check");
        assert!(help.contains("--model-prefix <PREFIX>"), "{help}");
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
        let described = describe_settings(&Settings::default());
        assert_eq!(described[0], "tone = casual");
        assert_eq!(described[1], "dialect = us");
        assert_eq!(described[2], "brazilian_rules = true");
        assert_eq!(described[4], "sensitivity = balanced");
        assert_eq!(described[7], "shortcut = ctrl+alt+m (default)");
        assert!(
            described[3].starts_with("model = mend-v1-base"),
            "{}",
            described[3]
        );
        for (key, value) in [
            ("tone", "formal"),
            ("dialect", "uk"),
            ("brazilian_rules", "false"),
            ("model", "rules-only"),
            ("sensitivity", "relaxed"),
        ] {
            let cli = parsed(&["--settings-file", name, "settings", "set", key, value]);
            run(cli).expect("sets the setting");
        }
        let saved = settings::load(&file).expect("reloads the settings");
        assert_eq!(saved.tone, Tone::Formal);
        assert_eq!(saved.dialect, Dialect::British);
        assert!(!saved.brazilian_rules);
        assert_eq!(saved.model, ModelId::RulesOnly);
        assert_eq!(saved.sensitivity, Sensitivity::Relaxed);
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

    #[test]
    fn a_wrong_setting_value_is_warned_about_and_the_rest_still_works() {
        let file = temp_file("warn", "tone = \"Shouty\"\nbrazilian_rules = \"maybe\"\n");
        let loaded = settings::load_report(&file).expect("reads the file");
        let notes = settings_notes(&loaded);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].starts_with("mend: warning: tone must be "),
            "{notes:?}"
        );
        assert!(
            notes[1].starts_with("mend: warning: brazilian_rules must be "),
            "{notes:?}"
        );
        assert_eq!(loaded.settings.tone, Tone::Casual);
        assert!(loaded.settings.brazilian_rules);
        let name = file.to_str().expect("the temp settings path is text");
        assert_eq!(
            run(parsed(&["--settings-file", name, "settings", "show"]))
                .expect("shows the settings"),
            0
        );
        let saved = settings::load(&file).expect("still reads the file");
        assert_eq!(saved.tone, Tone::Casual);
        std::fs::remove_dir_all(file.parent().expect("has a directory")).expect("cleans up");
    }

    #[test]
    fn settings_set_refuses_a_file_it_cannot_parse() {
        let raw = "tone = \"formal\"\nmodel = gec-t5-small\n";
        let file = temp_file("broken", raw);
        let name = file.to_str().expect("the temp settings path is text");
        let loaded = settings::load_report(&file).expect("reads the broken file");
        assert_eq!(
            settings_notes(&loaded),
            vec![warning("settings could not be read; using the defaults")]
        );
        let error = run(parsed(&[
            "--settings-file",
            name,
            "settings",
            "set",
            "tone",
            "casual",
        ]))
        .expect_err("a broken file is not overwritten");
        let message = error.to_string();
        assert!(
            message.contains("settings.toml has a syntax error"),
            "{message}"
        );
        assert!(message.contains("fix it or delete it"), "{message}");
        assert_eq!(
            std::fs::read_to_string(&file).expect("the file is untouched"),
            raw
        );
        assert_eq!(
            run(parsed(&["--settings-file", name, "settings", "show"]))
                .expect("shows the defaults"),
            0
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("the file is still untouched"),
            raw
        );
        std::fs::remove_dir_all(file.parent().expect("has a directory")).expect("cleans up");
    }

    #[test]
    fn a_model_that_will_not_load_is_reported_once() {
        assert_eq!(
            model_warning(None),
            None,
            "a rules-only run is not a failure"
        );
        let dir = temp_dir("model").join("empty-model");
        std::fs::create_dir_all(&dir).expect("creates the model directory");
        let spec = ModelSpec::seq2seq(dir.clone(), "gec: ");
        let options = Options {
            model: Some(spec.clone()),
            ..Options::default()
        };
        let mut checker = Checker::with_options(options);
        let _ = checker.check(
            "This is an test and I think that it is really very good.",
            Format::Plain,
        );
        let line = model_warning(Some(&spec)).expect("the failed load is reported");
        assert!(
            line.starts_with("mend: warning: the GEC-T5 model could not load ("),
            "{line}"
        );
        assert!(line.ends_with("; using rules only"), "{line}");
        assert_eq!(model_warning(None), None);
        std::fs::remove_dir_all(dir.parent().expect("has a directory")).expect("cleans up");
    }

    fn command_help(name: &str) -> String {
        let mut command = Cli::command();
        let found = if name == "settings set" {
            command
                .find_subcommand_mut("settings")
                .expect("settings is a subcommand")
                .find_subcommand_mut("set")
                .expect("set is a subcommand")
        } else {
            command
                .find_subcommand_mut(name)
                .expect("the subcommand exists")
        };
        let mut found = found.clone().term_width(200);
        found.render_long_help().to_string()
    }

    #[test]
    fn the_settings_set_help_names_exactly_what_it_accepts() {
        let about = set_about();
        for key in settings::KEYS {
            assert!(about.contains(key), "{about}");
        }
        assert!(about.contains("dialect (us, uk)"), "{about}");
        for id in ModelId::ALL {
            assert!(about.contains(id.info().key), "{about}");
        }
        assert!(!about.contains("ca, au, in"), "{about}");
        assert_eq!(
            set_key_help(),
            format!("Setting to change: {}", settings::KEYS.join(", "))
        );
        assert!(
            !about.contains(settings::KEEP_HISTORY),
            "the hidden key stays out of the help: {about}"
        );
        let help = command_help("settings set");
        assert!(help.contains(&about), "{help}");
        assert!(help.contains(&set_key_help()), "{help}");
    }

    #[test]
    fn show_reports_the_model_and_the_shortcut_in_effect() {
        let described = describe_settings(&Settings::default());
        assert_eq!(described[7], "shortcut = ctrl+alt+m (default)");
        let chosen = Settings {
            shortcut: Some("CTRL+ALT+K".into()),
            ..Settings::default()
        };
        assert_eq!(describe_settings(&chosen)[7], "shortcut = CTRL+ALT+K");
        for id in ModelId::ALL {
            let line = describe_settings(&Settings {
                model: id,
                ..Settings::default()
            })[3]
                .clone();
            let key = id.info().key;
            if id == ModelId::RulesOnly || id.is_installed() {
                assert_eq!(line, format!("model = {key}"));
            } else {
                assert_eq!(
                    line,
                    format!("model = {key} (not installed, using rules only)")
                );
            }
        }
        let rules = Settings {
            model: ModelId::RulesOnly,
            ..Settings::default()
        };
        assert_eq!(describe_settings(&rules)[3], "model = rules-only");
    }

    #[test]
    fn an_issue_is_reported_with_the_rule_that_caught_it() {
        let text = "This is an test.\n";
        let mut checker = Checker::with_options(Options::default());
        let issues = checker.check(text, Format::Plain);
        let an = issues
            .iter()
            .find(|issue| issue.original == "an")
            .expect("an is flagged");
        let line = describe(text, an, false);
        assert!(line.starts_with("1:9 Miscellaneous[AnA] \"an\""), "{line}");
        assert!(line.contains(" -> a"), "{line}");
        assert!(line.ends_with(&format!("({})", an.message)), "{line}");
        let colored = describe(text, an, true);
        assert!(
            colored.contains("\x1b[1mMiscellaneous[AnA]\x1b[0m"),
            "{colored}"
        );
    }

    #[test]
    fn leftovers_are_reported_where_they_are_in_the_fixed_text() {
        let text = "This is an test. I think that it is really very good.\n";
        let options = Options {
            tone: Tone::Formal,
            brazilian_rules: false,
            ..Options::default()
        };
        let mut checker = Checker::with_options(options);
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "This is a test. I think that it is really very good.\n"
        );
        assert!(!fixed.remaining.is_empty(), "{:#?}", fixed.remaining);
        let moved = shifted_remaining(&fixed, FixMode::Safe);
        assert_eq!(moved.len(), fixed.remaining.len());
        for (issue, moved) in fixed.remaining.iter().zip(&moved) {
            assert_eq!(
                &fixed.text[moved.range.clone()],
                issue.original,
                "{issue:#?}"
            );
        }
        assert!(
            fixed
                .remaining
                .iter()
                .zip(&moved)
                .any(|(issue, moved)| issue.range != moved.range),
            "a fix before an issue moves it: {:#?}",
            fixed.remaining
        );
        let heading = &moved[0];
        assert_eq!(&fixed.text[heading.range.clone()], "very good");
        assert_eq!(&text[fixed.remaining[0].range.clone()], "very good");
        let before = position(text, fixed.remaining[0].range.start);
        let after = position(&fixed.text, heading.range.start);
        assert_eq!(
            (after.0, after.1 + 1),
            (before.0, before.1),
            "{}",
            describe(&fixed.text, heading, false)
        );
    }

    #[test]
    fn fix_records_what_the_safe_mode_applied() {
        let text = "I apreciate your patience.";
        let options = Options::default();
        let mut checker = Checker::with_options(options.clone());
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        let entry = recorded(text, &fixed, FixMode::Safe, &snapshot(&options));
        assert_eq!(entry.source, "cli");
        assert_eq!(entry.outcome, "applied");
        assert_eq!(entry.input, text);
        assert_eq!(entry.output.as_deref(), Some(fixed.text.as_str()));
        assert_eq!(entry.ts.len(), 20, "{}", entry.ts);
        assert_eq!(entry.settings.tone, "casual");
        assert_eq!(entry.settings.dialect, "us");
        assert!(entry.settings.brazilian_rules);
        let applied = entry
            .issues
            .iter()
            .find(|issue| issue.choice.starts_with("applied:"))
            .expect("the spelling is applied");
        assert_eq!(applied.choice, "applied:appreciate");
        assert_eq!(applied.preselected.as_deref(), Some("appreciate"));
        assert_eq!(&text[applied.start..applied.end], applied.original);
    }

    #[test]
    fn fix_records_a_clean_run_and_the_issues_it_leaves_alone() {
        let text = "All good here.";
        let options = Options::default();
        let mut checker = Checker::with_options(options.clone());
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        let entry = recorded(text, &fixed, FixMode::Safe, &snapshot(&options));
        assert_eq!(entry.outcome, "no_issues");
        assert!(entry.issues.is_empty(), "{:#?}", entry.issues);
        assert_eq!(entry.output.as_deref(), Some(text));
        let text = "i love radiohead and the brazillian funk";
        let mut checker = Checker::with_options(options.clone());
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        let entry = recorded(text, &fixed, FixMode::Safe, &snapshot(&options));
        assert!(
            entry.issues.iter().any(|issue| issue.original == "brazillian" && issue.choice.starts_with("applied:")),
            "{:#?}",
            entry.issues
        );
        assert!(
            entry.issues.iter().any(|issue| issue.choice == "kept"),
            "a name the user kept is recorded: {:#?}",
            entry.issues
        );
        let starts: Vec<usize> = entry.issues.iter().map(|issue| issue.start).collect();
        let mut sorted = starts.clone();
        sorted.sort_unstable();
        assert_eq!(starts, sorted, "the issues are recorded in reading order");
    }

    #[test]
    fn history_records_the_settings_the_run_used() {
        let saved = Settings {
            keep_history: true,
            ..Settings::default()
        };
        let options = common(&[
            "fix",
            "--formal",
            "--dialect",
            "uk",
            "--no-brazilian",
            "--no-model",
        ])
        .options(&saved, Vec::new());
        let recorded_settings = snapshot(&options);
        assert_eq!(recorded_settings.tone, "formal");
        assert_eq!(recorded_settings.dialect, "uk");
        assert!(!recorded_settings.brazilian_rules);
        assert_eq!(recorded_settings.model, "rules-only");
        let text = "This is an test.";
        let mut checker = Checker::with_options(options);
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        let entry = recorded(text, &fixed, FixMode::Safe, &recorded_settings);
        assert_eq!(entry.settings.tone, "formal");
        assert_eq!(entry.settings.model, "rules-only");
    }

    #[test]
    fn the_snapshot_names_the_model_that_ran() {
        assert_eq!(model_name(None), "rules-only");
        for id in [ModelId::GecT5Small, ModelId::GecT5SmallFull] {
            let Some(spec) = id.spec() else {
                continue;
            };
            assert_eq!(model_name(Some(&spec)), id.info().key);
        }
        let custom = ModelSpec::seq2seq(PathBuf::from("/nowhere/here"), "gec: ");
        if ModelId::GecT5Small
            .spec()
            .is_none_or(|known| known.dir != custom.dir)
        {
            assert_eq!(model_name(Some(&custom)), "gec-t5-small");
        }
    }

    #[test]
    fn a_stdin_error_names_stdin() {
        let error = named(
            Path::new("stdin"),
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream did not contain valid UTF-8",
            ),
        );
        assert_eq!(error.to_string(), "stdin: not valid UTF-8");
        let error = named(Path::new("stdin"), io::Error::from(io::ErrorKind::Other));
        assert!(error.to_string().starts_with("stdin: "), "{error}");
    }

    #[test]
    fn the_words_list_needs_a_list_location() {
        let message = words(WordsCommand::List, None)
            .expect_err("no word list location")
            .to_string();
        assert_eq!(
            message, "no word list location; pass --words-file <PATH>",
            "{message}"
        );
    }

    #[test]
    fn show_lists_the_hidden_history_flag_only_when_it_is_on() {
        let described = describe_settings(&Settings::default());
        assert_eq!(described.len(), 8, "{described:?}");
        assert!(
            !described
                .iter()
                .any(|line| line.contains(settings::KEEP_HISTORY))
        );
        let described = describe_settings(&Settings {
            keep_history: true,
            ..Settings::default()
        });
        assert_eq!(described.len(), 9, "{described:?}");
        assert_eq!(described[8], "keep_history = true");
        assert!(
            settings::KEYS
                .iter()
                .all(|key| described.iter().any(|line| line.starts_with(key)))
        );
    }

    #[test]
    fn a_broken_pipe_is_quiet_and_successful() {
        assert_eq!(exit_code(Ok(0)), 0);
        assert_eq!(exit_code(Ok(1)), 1);
        assert_eq!(
            exit_code(Err(io::Error::from(io::ErrorKind::BrokenPipe))),
            0
        );
        assert_eq!(exit_code(Err(io::Error::from(io::ErrorKind::NotFound))), 2);
    }

    #[test]
    fn no_color_and_a_dumb_terminal_turn_the_color_off() {
        assert!(use_color(true, false, false));
        assert!(
            !use_color(false, false, false),
            "piped output is never colored"
        );
        assert!(
            !use_color(true, true, false),
            "NO_COLOR wins over a terminal"
        );
        assert!(
            !use_color(true, false, true),
            "TERM=dumb wins over a terminal"
        );
    }

    #[test]
    fn a_file_error_names_the_file() {
        let missing = std::env::temp_dir()
            .join("mend-cli-absent-4c1")
            .join("nope.md");
        let error = read(Some(missing.clone())).expect_err("the file is not there");
        assert!(
            error
                .to_string()
                .starts_with(&format!("{}: ", missing.display())),
            "{error}"
        );
        let file = temp_path("utf8");
        let dir = file
            .parent()
            .expect("the temp path has a directory")
            .to_path_buf();
        std::fs::create_dir_all(&dir).expect("creates the temp directory");
        std::fs::write(&file, [0x63, 0x69, 0xff, 0xfe, 0x0a]).expect("writes invalid UTF-8");
        let error = read(Some(file.clone())).expect_err("invalid UTF-8 is not text");
        let message = error.to_string();
        assert!(
            message.starts_with(&format!("{}: ", file.display())),
            "{message}"
        );
        assert!(message.contains("not valid UTF-8"), "{message}");
        std::fs::remove_dir_all(dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_dash_means_stdin() {
        assert!(is_stdin(Path::new("-")));
        assert!(!is_stdin(Path::new("./-")));
        assert!(!is_stdin(Path::new("notes.md")));
        let help = command_help("check");
        assert!(help.contains("or - for stdin"), "{help}");
    }

    #[test]
    fn the_format_and_accept_help_say_what_they_do() {
        let help = command_help("check");
        assert!(
            help.contains("How to read the text: plain, or markdown"),
            "{help}"
        );
        assert!(help.contains("skips code fences and inline code"), "{help}");
        assert!(help.contains("--accept <WORDS>"), "{help}");
        assert!(help.contains("--format <FORMAT>"), "{help}");
    }
}
