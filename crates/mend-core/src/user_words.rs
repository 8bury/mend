use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn default_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("mend").join("words.txt"))
}

pub fn load(path: &Path) -> io::Result<Vec<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(parse(&text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub fn add(path: &Path, word: &str) -> io::Result<bool> {
    let word = clean(word)?;
    let mut words = load(path)?;
    if words.iter().any(|w| same(w, &word)) {
        return Ok(false);
    }
    words.push(word);
    write(path, &words)?;
    Ok(true)
}

pub fn remove(path: &Path, word: &str) -> io::Result<bool> {
    let word = clean(word)?;
    let mut words = load(path)?;
    let before = words.len();
    words.retain(|w| !same(w, &word));
    if words.len() == before {
        return Ok(false);
    }
    write(path, &words)?;
    Ok(true)
}

fn clean(word: &str) -> io::Result<String> {
    let word = word.trim();
    if word.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a word cannot be empty",
        ));
    }
    Ok(word.to_string())
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn parse(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    words.sort_by_key(|word| word.to_lowercase());
    words.dedup();
    words
}

fn write(path: &Path, words: &[String]) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let mut sorted: Vec<&String> = words.iter().collect();
    sorted.sort_by_key(|word| word.to_lowercase());
    let mut text = String::new();
    for word in sorted {
        text.push_str(word);
        text.push('\n');
    }
    fs::write(path, text)
}
