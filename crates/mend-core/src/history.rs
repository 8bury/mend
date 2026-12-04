use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::model::ModelId;
use crate::settings::{self, Settings};

pub const APP: &str = "app";
pub const CLI: &str = "cli";

pub const APPLIED: &str = "applied";
pub const CANCELED: &str = "canceled";
pub const NO_ISSUES: &str = "no_issues";
pub const ERROR: &str = "error";

pub const KEPT: &str = "kept";
pub const ADDED_WORD: &str = "added_word";
pub const PENDING: &str = "pending";

const SECONDS_PER_DAY: u64 = 86_400;
const SECONDS_PER_HOUR: u64 = 3_600;
const SECONDS_PER_MINUTE: u64 = 60;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub tone: String,
    pub dialect: String,
    pub brazilian_rules: bool,
    pub model: String,
}

impl Snapshot {
    pub fn of(saved: &Settings) -> Snapshot {
        Snapshot {
            tone: settings::tone_name(saved.tone).to_string(),
            dialect: settings::dialect_name(saved.dialect).to_string(),
            brazilian_rules: saved.brazilian_rules,
            model: match saved.model_spec() {
                Some(_) => saved.model.info().key.to_string(),
                None => ModelId::RulesOnly.info().key.to_string(),
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Issue {
    pub rule: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub suggestions: Vec<String>,
    pub preselected: Option<String>,
    pub choice: String,
}

impl Issue {
    pub fn of(found: &crate::Issue, choice: impl Into<String>) -> Issue {
        Issue {
            rule: found.rule.clone(),
            kind: found.kind.name(),
            start: found.range.start,
            end: found.range.end,
            original: found.original.clone(),
            suggestions: found.replacements.clone(),
            preselected: found.preselected().map(str::to_string),
            choice: choice.into(),
        }
    }

    pub fn applied(found: &crate::Issue, with: &str) -> Issue {
        Issue::of(found, format!("{APPLIED}:{with}"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub ts: String,
    pub source: String,
    pub settings: Snapshot,
    pub input: String,
    pub output: Option<String>,
    pub outcome: String,
    pub issues: Vec<Issue>,
}

impl Entry {
    pub fn new(source: &str, input: &str, outcome: &str) -> Entry {
        Entry {
            ts: now(),
            source: source.to_string(),
            settings: Snapshot::default(),
            input: input.to_string(),
            output: None,
            outcome: outcome.to_string(),
            issues: Vec::new(),
        }
    }
}

pub fn path() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join("mend").join("history.jsonl"))
}

pub fn append(entry: &Entry) -> io::Result<()> {
    let path = path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not find a data directory for the history file; check that HOME is set",
        )
    })?;
    append_to(&path, entry)
}

pub fn append_to(path: &Path, entry: &Entry) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(entry)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(path)?;
    if !ends_with_newline(&mut file)? {
        file.write_all(b"\n")?;
    }
    file.write_all(line.as_bytes())
}

fn ends_with_newline(file: &mut fs::File) -> io::Result<bool> {
    let length = file.metadata()?.len();
    if length == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(length - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

pub fn now() -> String {
    stamp(SystemTime::now())
}

pub fn stamp(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or_default();
    let (year, month, day) = civil_date(seconds / SECONDS_PER_DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds % SECONDS_PER_DAY / SECONDS_PER_HOUR,
        seconds % SECONDS_PER_HOUR / SECONDS_PER_MINUTE,
        seconds % SECONDS_PER_MINUTE,
    )
}

fn civil_date(days: u64) -> (i64, i64, i64) {
    let shifted = i64::try_from(days).unwrap_or(i64::MAX) + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "mend-history-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("creates the temp directory");
        dir
    }

    fn at(seconds: u64) -> String {
        stamp(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    fn sample() -> Entry {
        let mut entry = Entry::new(APP, "I apreciate it", APPLIED);
        entry.output = Some("I appreciate it".to_string());
        entry.settings = Snapshot {
            tone: "casual".to_string(),
            dialect: "us".to_string(),
            brazilian_rules: true,
            model: "rules-only".to_string(),
        };
        entry
    }

    #[test]
    fn the_stamp_is_rfc3339_in_utc() {
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(at(1_800_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(at(1_800_000_000 + 3_661), "2027-01-15T09:01:01Z");
        let early = stamp(UNIX_EPOCH - Duration::from_secs(60));
        assert_eq!(early, "1970-01-01T00:00:00Z");
    }

    #[test]
    fn now_is_a_stamp_of_today() {
        let stamp = now();
        assert_eq!(stamp.len(), 20, "{stamp}");
        assert!(stamp.ends_with('Z'), "{stamp}");
        assert!(stamp.starts_with("20"), "{stamp}");
        assert_eq!(&stamp[4..5], "-", "{stamp}");
        assert_eq!(&stamp[10..11], "T", "{stamp}");
    }

    #[test]
    fn the_path_sits_in_the_mend_data_directory() {
        if let Some(path) = path() {
            assert!(path.ends_with("mend/history.jsonl"), "{}", path.display());
            assert!(
                path.parent()
                    .is_some_and(|parent| parent.join("history.jsonl") == path),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn appending_writes_one_json_line_per_entry_and_keeps_the_earlier_ones() {
        let dir = temp_dir("append");
        let path = dir.join("mend").join("history.jsonl");
        append_to(&path, &sample()).expect("appends the first entry");
        let mut second = Entry::new(CLI, "he dont care", CANCELED);
        second.issues.push(Issue::of(
            &crate::Issue {
                range: 3..7,
                original: "dont".to_string(),
                replacements: vec!["doesn't".to_string()],
                kind: crate::Kind(harper_core::linting::LintKind::Grammar),
                message: String::new(),
                rule: "BrHeDont".to_string(),
                proper: false,
                not_english: false,
                suggested_only: false,
            },
            PENDING,
        ));
        append_to(&path, &second).expect("appends the second entry");
        let text = fs::read_to_string(&path).expect("reads the history file");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        let first: serde_json::Value =
            serde_json::from_str(lines[0]).expect("the first line is JSON");
        assert_eq!(first["source"], "app");
        assert_eq!(first["input"], "I apreciate it");
        assert_eq!(first["output"], "I appreciate it");
        assert_eq!(first["outcome"], "applied");
        assert_eq!(first["settings"]["tone"], "casual");
        assert_eq!(first["settings"]["dialect"], "us");
        assert_eq!(first["settings"]["brazilian_rules"], true);
        assert_eq!(first["settings"]["model"], "rules-only");
        assert_eq!(first["issues"], serde_json::Value::Array(Vec::new()));
        assert!(
            first["ts"].as_str().is_some_and(|stamp| stamp.len() == 20),
            "{first}"
        );
        let second: serde_json::Value =
            serde_json::from_str(lines[1]).expect("the second line is JSON");
        assert_eq!(second["source"], "cli");
        assert_eq!(second["output"], serde_json::Value::Null);
        assert_eq!(second["outcome"], "canceled");
        assert_eq!(second["issues"][0]["original"], "dont");
        assert_eq!(second["issues"][0]["start"], 3);
        assert_eq!(second["issues"][0]["end"], 7);
        assert_eq!(second["issues"][0]["choice"], "pending");
        assert_eq!(second["issues"][0]["suggestions"][0], "doesn't");
        assert_eq!(second["issues"][0]["rule"], "BrHeDont");
        assert_eq!(second["issues"][0]["kind"], "Grammar");
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_torn_line_does_not_swallow_the_next_entry() {
        let dir = temp_dir("torn");
        let path = dir.join("history.jsonl");
        fs::write(&path, "{\"input\":\"half").expect("writes a torn last line");
        append_to(&path, &sample()).expect("appends after a torn line");
        append_to(&path, &sample()).expect("appends a second entry");
        let text = fs::read_to_string(&path).expect("reads the history file");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(
            serde_json::from_str::<serde_json::Value>(lines[0]).is_err(),
            "the torn line stays as it was: {text}"
        );
        let first: serde_json::Value =
            serde_json::from_str(lines[1]).expect("the entry after it is readable");
        assert_eq!(first["input"], "I apreciate it");
        serde_json::from_str::<serde_json::Value>(lines[2]).expect("and so is the next one");
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn a_whole_file_gains_no_blank_line() {
        let dir = temp_dir("whole");
        let path = dir.join("history.jsonl");
        append_to(&path, &sample()).expect("appends to a new file");
        append_to(&path, &sample()).expect("appends to a whole file");
        let text = fs::read_to_string(&path).expect("reads the history file");
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(!text.contains("\n\n"), "{text}");
        fs::remove_dir_all(&dir).expect("cleans up the temp directory");
    }

    #[test]
    fn an_applied_issue_names_the_text_it_wrote() {
        let issue = crate::Issue {
            range: 0..4,
            original: "teh".to_string(),
            replacements: vec!["the".to_string()],
            kind: crate::Kind(harper_core::linting::LintKind::Typo),
            message: String::new(),
            rule: "SpellCheck".to_string(),
            proper: false,
            not_english: false,
            suggested_only: false,
        };
        let recorded = Issue::applied(&issue, "the");
        assert_eq!(recorded.choice, "applied:the");
        assert_eq!(recorded.preselected, Some("the".to_string()));
        assert_eq!(recorded.rule, "SpellCheck");
        assert_eq!(recorded.kind, "Typo");
        assert_eq!(Issue::of(&issue, KEPT).choice, "kept");
    }

    #[test]
    fn a_recorded_issue_keeps_the_rule_that_produced_it() {
        let mut checker = crate::Checker::new();
        let issues = checker.check("The people is happy.", crate::Format::Plain);
        let agreement = issues
            .iter()
            .find(|issue| issue.rule == "BrPeopleIs")
            .expect("the pack flags the agreement");
        let recorded = Issue::of(agreement, KEPT);
        assert_eq!(recorded.rule, "BrPeopleIs");
        assert_eq!(recorded.kind, agreement.kind.name());
        assert_eq!(recorded.kind, "Agreement");
    }

    #[test]
    fn the_snapshot_follows_the_saved_settings() {
        let saved = Settings {
            tone: crate::Tone::Formal,
            dialect: crate::Dialect::British,
            brazilian_rules: false,
            model: ModelId::RulesOnly,
            shortcut: None,
            keep_history: false,
            llm_url: None,
            llm_model: None,
        };
        let snapshot = Snapshot::of(&saved);
        assert_eq!(snapshot.tone, "formal");
        assert_eq!(snapshot.dialect, "uk");
        assert!(!snapshot.brazilian_rules);
        assert_eq!(snapshot.model, "rules-only");
    }
}
