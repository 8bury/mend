use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("mend").join("words.txt"))
}

pub fn load(path: &Path) -> io::Result<Vec<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(parse(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub fn add(path: &Path, word: &str) -> io::Result<bool> {
    let word = clean(word)?;
    let words = load(path)?;
    if words.iter().any(|w| same(w, &word)) {
        return Ok(false);
    }
    let mut lines = lines_of(path)?;
    lines.push(word.clone().into_bytes());
    write(path, &joined(&lines))?;
    Ok(true)
}

pub fn remove(path: &Path, word: &str) -> io::Result<bool> {
    let word = trimmed(word);
    if word.is_empty() {
        return Err(invalid("a word cannot be empty"));
    }
    let mut words = load(path)?;
    let before = words.len();
    words.retain(|w| !same(w, word));
    if words.len() == before {
        return Ok(false);
    }
    let mut lines = lines_of(path)?;
    lines.retain(|line| !parses_to(line, word));
    write(path, &joined(&lines))?;
    Ok(true)
}

fn clean(word: &str) -> io::Result<String> {
    let word = trimmed(word);
    if word.is_empty() {
        return Err(invalid("a word cannot be empty"));
    }
    if word.starts_with('#') {
        return Err(invalid("a word cannot start with #"));
    }
    if word.chars().any(char::is_whitespace) {
        return Err(invalid("add one word at a time, without spaces"));
    }
    Ok(word.to_string())
}

fn trimmed(word: &str) -> &str {
    word.trim_start_matches('\u{feff}').trim()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn parse(bytes: &[u8]) -> Vec<String> {
    let mut words: Vec<String> = bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .filter_map(parse_line)
        .collect();
    words.sort_by_key(|word| word.to_lowercase());
    words.dedup_by(|a, b| same(a.as_str(), b.as_str()));
    words
}

fn parse_line(line: &str) -> Option<String> {
    let line = trimmed(line);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    Some(line.to_string())
}

fn parses_to(line: &[u8], word: &str) -> bool {
    std::str::from_utf8(line)
        .ok()
        .and_then(parse_line)
        .is_some_and(|found| same(&found, word))
}

fn lines_of(path: &Path) -> io::Result<Vec<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(split_lines(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn split_lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut lines: Vec<Vec<u8>> = bytes
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    if bytes.is_empty() || bytes.last() == Some(&b'\n') {
        lines.pop();
    }
    lines
}

fn joined(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut text: Vec<u8> = Vec::new();
    for line in lines {
        text.extend_from_slice(line);
        text.push(b'\n');
    }
    text
}

fn write(path: &Path, text: &[u8]) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let temp = temp_path(path);
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(text)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mend-user-words-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        fs::create_dir_all(&dir).expect("creates the temp directory");
        dir
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_word() {
        assert_eq!(
            parse(b"\xef\xbb\xbfPedrinho\nAna\n"),
            vec!["Ana".to_string(), "Pedrinho".to_string()]
        );
    }

    #[test]
    fn a_line_that_is_not_utf8_is_skipped_and_the_rest_is_kept() {
        let dir = temp_dir();
        let path = dir.join("words.txt");
        fs::write(&path, b"Jos\xe9\nPedrinho\n").expect("writes latin-1 bytes");
        assert_eq!(
            load(&path).expect("loads a non-utf8 file"),
            vec!["Pedrinho".to_string()]
        );
        fs::remove_dir_all(&dir).expect("cleans up");
    }

    #[test]
    fn entries_with_spaces_or_hashes_are_rejected() {
        let dir = temp_dir();
        let path = dir.join("words.txt");
        for word in ["São Paulo", "# note", "  ", "\u{feff}  "] {
            let error = add(&path, word).expect_err(word);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{word}");
        }
        assert!(!path.exists(), "nothing was written for a rejected word");
        fs::remove_dir_all(&dir).expect("cleans up");
    }

    #[test]
    fn words_differing_only_in_case_are_deduplicated_keeping_the_first() {
        assert_eq!(
            parse(b"PEDRINHO\nPedrinho\npedrinho\n"),
            vec!["PEDRINHO".to_string()]
        );
        let dir = temp_dir();
        let path = dir.join("words.txt");
        assert!(add(&path, "Pedrinho").expect("adds the first"));
        assert!(!add(&path, "PEDRINHO").expect("adds the same word again"));
        assert_eq!(load(&path).expect("loads"), vec!["Pedrinho".to_string()]);
        fs::remove_dir_all(&dir).expect("cleans up");
    }

    #[test]
    fn a_comment_line_is_not_read_as_a_word() {
        assert_eq!(
            parse(b"# my names\nPedrinho\n"),
            vec!["Pedrinho".to_string()]
        );
    }

    #[test]
    fn write_replaces_the_file_and_leaves_no_temporary_behind() {
        let dir = temp_dir();
        let path = dir.join("words.txt");
        fs::write(&path, "oldword\nanother\n").expect("writes a stale file");
        assert!(add(&path, "Pedrinho").expect("adds a word"));
        assert_eq!(
            fs::read_to_string(&path).expect("reads"),
            "oldword\nanother\nPedrinho\n"
        );
        let names: Vec<String> = fs::read_dir(&dir)
            .expect("reads the directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["words.txt".to_string()], "{names:?}");
        fs::remove_dir_all(&dir).expect("cleans up");
    }

    #[test]
    fn adding_and_removing_keep_the_other_lines_as_they_were() {
        let dir = temp_dir();
        let path = dir.join("words.txt");
        let before = b"# my names\nPedrinho\n\n\xff\xfeJos\xe9\nAna\n".to_vec();
        fs::write(&path, &before).expect("writes the word file");
        assert!(add(&path, "Kubectl").expect("adds a word"));
        assert_eq!(
            fs::read(&path).expect("reads"),
            b"# my names\nPedrinho\n\n\xff\xfeJos\xe9\nAna\nKubectl\n".to_vec()
        );
        assert_eq!(
            load(&path).expect("loads"),
            vec![
                "Ana".to_string(),
                "Kubectl".to_string(),
                "Pedrinho".to_string()
            ]
        );
        assert!(remove(&path, "PEDRINHO").expect("removes a word"));
        assert_eq!(
            fs::read(&path).expect("reads"),
            b"# my names\n\n\xff\xfeJos\xe9\nAna\nKubectl\n".to_vec()
        );
        assert!(!remove(&path, "Pedrinho").expect("removes a missing word"));
        assert_eq!(
            fs::read(&path).expect("reads"),
            b"# my names\n\n\xff\xfeJos\xe9\nAna\nKubectl\n".to_vec()
        );
        fs::remove_dir_all(&dir).expect("cleans up");
    }

    fn listed(raw: &str, word: &str) -> bool {
        raw.lines().any(|line| line.trim() == word)
    }

    #[test]
    fn the_builtin_lists_cover_common_dev_jargon() {
        let dev = include_str!("../words/dev-tools.txt");
        for word in [
            "abnt2",
            "cd",
            "chmod",
            "chown",
            "ci",
            "cpu",
            "crlf",
            "ctrl",
            "deps",
            "gcc",
            "ios",
            "ipados",
            "lf",
            "macos",
            "msg",
            "onnx",
            "pdf",
            "req",
            "rs",
            "sql",
            "src",
            "sudo",
            "systemctl",
            "wget",
            "wifi",
        ] {
            assert!(listed(dev, word), "{word} is missing from dev-tools.txt");
        }
        let abbreviations = include_str!("../words/abbreviations.txt");
        for word in [
            "afaict", "deadass", "finna", "fwiw", "g2g", "highkey", "iiuc", "lgtm", "lowkey", "ok",
            "omw", "rizz", "shoutout", "sgtm", "sry", "wip", "yeet",
        ] {
            assert!(
                listed(abbreviations, word),
                "{word} is missing from abbreviations.txt"
            );
        }
        let contractions = include_str!("../words/contractions.txt");
        for word in [
            "aint", "couldve", "hes", "itll", "shouldve", "shes", "theyll", "weve", "whos",
            "wouldve", "youll", "youve",
        ] {
            assert!(
                listed(contractions, word),
                "{word} is missing from contractions.txt"
            );
        }
    }
}
