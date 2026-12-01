use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand, ValueEnum};
use mend_core::{Checker, Dialect, FixMode, Format, Issue};

#[derive(Parser)]
#[command(name = "mend", version, about = "Local English spelling and grammar checking")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "List the issues in a file (or stdin); exits 1 when there are any")]
    Check {
        #[arg(help = "File to read; stdin when omitted")]
        file: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = FormatArg::Plain)]
        format: FormatArg,
        #[arg(long, value_delimiter = ',', help = "Words to accept, comma-separated (names, jargon)")]
        accept: Vec<String>,
        #[arg(long, help = "Print how long loading and checking took, on stderr")]
        timings: bool,
    },
    #[command(about = "Print the text with fixes applied; what was left goes to stderr")]
    Fix {
        #[arg(help = "File to read; stdin when omitted")]
        file: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = FormatArg::Plain)]
        format: FormatArg,
        #[arg(long, value_delimiter = ',', help = "Words to accept, comma-separated (names, jargon)")]
        accept: Vec<String>,
        #[arg(long, help = "Also take the first suggestion where there are several (never style issues)")]
        all: bool,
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
    match cli.command {
        Command::Check { file, format, accept, timings } => {
            let text = read(file)?;
            let started = Instant::now();
            let mut checker = checker(&accept);
            let loaded = started.elapsed();
            let issues = checker.check(&text, format.into());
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
        Command::Fix { file, format, accept, all } => {
            let text = read(file)?;
            let mode = if all { FixMode::FirstSuggestion } else { FixMode::Safe };
            let fixed = checker(&accept).fix(&text, format.into(), mode);
            io::stdout().lock().write_all(fixed.text.as_bytes())?;
            let color = io::stderr().is_terminal();
            for issue in &fixed.remaining {
                eprintln!("{}", describe(&text, issue, color));
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn checker(accept: &[String]) -> Checker {
    let words: Vec<&str> = accept.iter().map(String::as_str).filter(|w| !w.is_empty()).collect();
    Checker::with_vocabulary(Dialect::American, &words)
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
