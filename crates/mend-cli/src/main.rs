use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use mend_core::user_words;
use mend_core::{Checker, Dialect, FixMode, Format, Issue, Options, Tone};

#[derive(Parser)]
#[command(name = "mend", version, about = "Local English spelling and grammar checking")]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help = "Word list to read and write instead of the default one"
    )]
    words_file: Option<PathBuf>,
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
        #[arg(long, help = "Also take the first suggestion where there are several (never style issues)")]
        all: bool,
    },
    #[command(about = "Manage the words Mend accepts without question")]
    Words {
        #[command(subcommand)]
        command: WordsCommand,
    },
}

#[derive(Args)]
struct Common {
    #[arg(help = "File to read; stdin when omitted")]
    file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = FormatArg::Plain)]
    format: FormatArg,
    #[arg(long, value_delimiter = ',', help = "Words to accept, comma-separated (names, jargon)")]
    accept: Vec<String>,
    #[arg(long, help = "Keep capitalization and style warnings; casual tone is the default")]
    formal: bool,
    #[arg(long, help = "Skip the Brazilian English rule pack")]
    no_brazilian: bool,
    #[arg(long, value_enum, default_value_t = DialectArg::Us)]
    dialect: DialectArg,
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
    Ca,
    Au,
    In,
}

impl From<DialectArg> for Dialect {
    fn from(d: DialectArg) -> Self {
        match d {
            DialectArg::Us => Dialect::American,
            DialectArg::Uk => Dialect::British,
            DialectArg::Ca => Dialect::Canadian,
            DialectArg::Au => Dialect::Australian,
            DialectArg::In => Dialect::Indian,
        }
    }
}

impl Common {
    fn options(&self, words: Vec<String>) -> Options {
        let tone = if self.formal { Tone::Formal } else { Tone::Casual };
        let words = self
            .accept
            .iter()
            .filter(|word| !word.trim().is_empty())
            .cloned()
            .chain(words)
            .collect();
        Options { tone, dialect: self.dialect.into(), brazilian_rules: !self.no_brazilian, words }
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
    match cli.command {
        Command::Check { common, timings } => {
            let text = read(common.file.clone())?;
            let words = load_words(path.as_deref())?;
            let started = Instant::now();
            let mut checker = Checker::with_options(common.options(words));
            let loaded = started.elapsed();
            let issues = checker.check(&text, common.format.into());
            if timings {
                eprintln!("loaded in {loaded:?}, checked in {:?}", started.elapsed() - loaded);
            }
            let color = io::stdout().is_terminal();
            let mut out = io::stdout().lock();
            for issue in &issues {
                writeln!(out, "{}", describe(&text, issue, color))?;
            }
            Ok(if issues.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Command::Fix { common, all } => {
            let text = read(common.file.clone())?;
            let mode = if all { FixMode::FirstSuggestion } else { FixMode::Safe };
            let words = load_words(path.as_deref())?;
            let fixed = Checker::with_options(common.options(words)).fix(&text, common.format.into(), mode);
            io::stdout().lock().write_all(fixed.text.as_bytes())?;
            let color = io::stderr().is_terminal();
            for issue in &fixed.remaining {
                eprintln!("{}", describe(&text, issue, color));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Words { command } => words(command, path),
    }
}

fn words_path(cli: &Cli) -> Option<PathBuf> {
    cli.words_file.clone().or_else(user_words::default_path)
}

fn load_words(path: Option<&std::path::Path>) -> io::Result<Vec<String>> {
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
    let (bold, dim, reset) = if color { ("\x1b[1m", "\x1b[2m", "\x1b[0m") } else { ("", "", "") };
    let fixes = if issue.replacements.is_empty() {
        String::new()
    } else {
        let shown: Vec<String> = issue
            .replacements
            .iter()
            .take(3)
            .map(|r| if r.is_empty() { "(remove)".into() } else { r.clone() })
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
