use std::fs;
use std::path::PathBuf;

use mend_core::{Checker, FixMode, Format, Options};
use toml::Value;

struct Case {
    file: String,
    note: String,
    input: String,
    expected: String,
    brazilian: bool,
    known_bad: bool,
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
}

fn cases() -> Vec<Case> {
    let dir = corpus_dir();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", dir.display()))
        .map(|entry| entry.expect("reads the corpus directory").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "{} holds no corpus files", dir.display());
    let mut cases = Vec::new();
    for file in files {
        let name = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let text = fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", file.display()));
        let table: toml::Table = toml::from_str(&text)
            .unwrap_or_else(|error| panic!("{name} is not valid TOML: {error}"));
        let Some(Value::Array(list)) = table.get("case") else {
            panic!("{name} has no [[case]] list");
        };
        for value in list {
            let Value::Table(case) = value else {
                panic!("{name} has a case that is not a table");
            };
            let field = |key: &str| case.get(key).and_then(Value::as_str).map(str::to_string);
            let flag = |key: &str, default: bool| {
                case.get(key).and_then(Value::as_bool).unwrap_or(default)
            };
            let note = field("note").unwrap_or_default();
            let input = field("input")
                .unwrap_or_else(|| panic!("{name} has a case without an input ({note})"));
            let expected = field("expected")
                .unwrap_or_else(|| panic!("{name}: {input:?} has no expected text"));
            cases.push(Case {
                file: name.clone(),
                note,
                input,
                expected,
                brazilian: flag("brazilian", true),
                known_bad: flag("known_bad", false),
            });
        }
    }
    cases
}

fn fixed(case: &Case) -> String {
    let options = Options {
        brazilian_rules: case.brazilian,
        ..Options::default()
    };
    let mut checker = Checker::with_options(options);
    checker.fix(&case.input, Format::Plain, FixMode::Safe).text
}

#[test]
fn the_corpus_keeps_correct_english_and_repairs_brazilian_mistakes() {
    let (skipped, cases): (Vec<Case>, Vec<Case>) =
        cases().into_iter().partition(|case| case.known_bad);
    assert!(
        cases.len() >= 25,
        "the corpus holds {} cases that must pass",
        cases.len()
    );
    let mut failures: Vec<String> = Vec::new();
    for case in &cases {
        let output = fixed(case);
        if output != case.expected {
            failures.push(format!(
                "{} ({}): {:?} became {:?}, expected {:?}",
                case.file, case.note, case.input, output, case.expected
            ));
        }
    }
    for case in &skipped {
        let output = fixed(case);
        let state = if output == case.expected {
            "now matches, drop the known_bad marker"
        } else {
            "still differs"
        };
        println!(
            "known bad {state}: {} ({}): {:?}",
            case.file, case.note, output
        );
    }
    println!("{} cases, {} known bad", cases.len(), skipped.len());
    assert!(failures.is_empty(), "{failures:#?}");
}
