use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

const SKIPPED_DIRS: &[&str] = &["target", ".git", "node_modules", ".venv"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    Toml,
    Yaml,
    Weir,
}

impl Language {
    pub fn of(path: &Path) -> Option<Language> {
        match path.extension()?.to_str()? {
            "rs" => Some(Language::Rust),
            "toml" => Some(Language::Toml),
            "yml" | "yaml" => Some(Language::Yaml),
            "weir" => Some(Language::Weir),
            _ => None,
        }
    }

    pub fn comments(self, src: &str) -> Vec<Range<usize>> {
        match self {
            Language::Rust => rust(src),
            Language::Toml => toml(src),
            Language::Yaml => yaml(src),
            Language::Weir => weir(src),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub text: String,
}

pub fn rust(src: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for token in tokenize(src, FrontmatterAllowed::No) {
        let end = at + token.len as usize;
        if matches!(
            token.kind,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            out.push(at..end);
        }
        at = end;
    }
    out
}

pub fn toml(src: &str) -> Vec<Range<usize>> {
    #[derive(PartialEq)]
    enum In {
        Code,
        Basic,
        Literal,
        MultiBasic,
        MultiLiteral,
    }
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut state = In::Code;
    let mut i = 0;
    while i < b.len() {
        let rest = &b[i..];
        match state {
            In::Code => {
                if rest.starts_with(b"\"\"\"") {
                    state = In::MultiBasic;
                    i += 3;
                    continue;
                }
                if rest.starts_with(b"'''") {
                    state = In::MultiLiteral;
                    i += 3;
                    continue;
                }
                match b[i] {
                    b'"' => state = In::Basic,
                    b'\'' => state = In::Literal,
                    b'#' => {
                        let end = line_end(b, i);
                        out.push(i..end);
                        i = end;
                        continue;
                    }
                    _ => {}
                }
            }
            In::Basic => match b[i] {
                b'\\' => i += 1,
                b'"' | b'\n' => state = In::Code,
                _ => {}
            },
            In::Literal => {
                if matches!(b[i], b'\'' | b'\n') {
                    state = In::Code;
                }
            }
            In::MultiBasic => {
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if rest.starts_with(b"\"\"\"") {
                    state = In::Code;
                    i += 3;
                    continue;
                }
            }
            In::MultiLiteral => {
                if rest.starts_with(b"'''") {
                    state = In::Code;
                    i += 3;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

pub fn yaml(src: &str) -> Vec<Range<usize>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let prev = if i == 0 { b'\n' } else { b[i - 1] };
        match quote {
            _ if c == b'\n' => quote = None,
            Some(b'"') if c == b'\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == b'"' || c == b'\'') && starts_scalar(prev) => quote = Some(c),
            None if c == b'#' && prev.is_ascii_whitespace() => {
                let end = line_end(b, i);
                out.push(i..end);
                i = end;
                continue;
            }
            None => {}
        }
        i += 1;
    }
    out
}

pub fn weir(src: &str) -> Vec<Range<usize>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut in_string = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            b'#' if !in_string => {
                let end = line_end(b, i);
                out.push(i..end);
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn starts_scalar(prev: u8) -> bool {
    prev.is_ascii_whitespace() || matches!(prev, b':' | b'[' | b'{' | b',' | b'-')
}

fn line_end(b: &[u8], from: usize) -> usize {
    b[from..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(b.len(), |n| from + n)
}

pub fn scan(root: &Path) -> io::Result<Vec<Comment>> {
    let mut found = Vec::new();
    for path in files(root)? {
        let Some(language) = Language::of(&path) else {
            continue;
        };
        let src = fs::read_to_string(&path)?;
        for range in language.comments(&src) {
            let before = &src[..range.start];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            let text = src[range].lines().next().unwrap_or("").to_string();
            let shown = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            found.push(Comment {
                path: shown,
                line,
                column,
                text,
            });
        }
    }
    Ok(found)
}

pub fn strip(src: &str, comments: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for range in comments {
        if range.start < at {
            continue;
        }
        let line_start = src[..range.start].rfind('\n').map_or(0, |n| n + 1);
        let line_stop = src[range.end..]
            .find('\n')
            .map_or(src.len(), |n| range.end + n);
        let alone = src[line_start..range.start].trim().is_empty()
            && src[range.end..line_stop].trim().is_empty();
        if alone && line_start >= at {
            out.push_str(&src[at..line_start]);
            at = (line_stop + 1).min(src.len());
        } else {
            out.push_str(src[at..range.start].trim_end_matches([' ', '\t']));
            at = range.end;
        }
    }
    out.push_str(&src[at..]);
    let led_file = comments
        .first()
        .is_some_and(|r| src[..r.start].trim().is_empty());
    if led_file {
        out.trim_start_matches(['\n', '\r']).to_string()
    } else {
        out
    }
}

pub fn fix(root: &Path) -> io::Result<usize> {
    let mut changed = 0;
    for path in files(root)? {
        let Some(language) = Language::of(&path) else {
            continue;
        };
        let src = fs::read_to_string(&path)?;
        let comments = language.comments(&src);
        if !comments.is_empty() {
            fs::write(&path, strip(&src, &comments))?;
            changed += 1;
        }
    }
    Ok(changed)
}

fn files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            if entry.file_type()?.is_dir() {
                if !SKIPPED_DIRS.iter().any(|s| name == *s) {
                    dirs.push(path);
                }
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(language: Language, src: &str) -> Vec<String> {
        language
            .comments(src)
            .into_iter()
            .map(|r| src[r].to_string())
            .collect()
    }

    #[test]
    fn rust_finds_every_comment_style_but_not_strings() {
        let src = "/// doc\nfn a<'a>() -> &'a str { \"// not\" } // line\n/* block /* nested */ */\nconst R: &str = r#\"/* raw */\"#;\n//! inner\n";
        assert_eq!(
            found(Language::Rust, src),
            [
                "/// doc",
                "// line",
                "/* block /* nested */ */",
                "//! inner"
            ]
        );
    }

    #[test]
    fn toml_skips_hashes_in_strings() {
        let src = "a = \"#x\" # one\nb = 'c#'\nc = \"\"\"\n# in\n\"\"\"\n# two\nd = '''#'''\n";
        assert_eq!(found(Language::Toml, src), ["# one", "# two"]);
    }

    #[test]
    fn yaml_needs_space_before_hash_and_skips_quotes() {
        let src = "a: b#c\nd: \"# no\" # one\ne: don't # two\n# three\nf: '#'\n";
        assert_eq!(found(Language::Yaml, src), ["# one", "# two", "# three"]);
    }

    #[test]
    fn weir_skips_hashes_in_quoted_strings() {
        let src = "# head\nexpr main <(all ready ADJ), (all ready)>\nlet message \"# not a comment\"\ntest \"a # b\" \"c\"\nallows \"say \\\"# no\\\" here\"\n# tail\n";
        assert_eq!(found(Language::Weir, src), ["# head", "# tail"]);
    }

    #[test]
    fn strip_drops_whole_comment_lines_and_trailing_comments() {
        let src = "a = 1\n# gone\nb = 2 # gone\n    # gone\nc = 3\n";
        assert_eq!(
            strip(src, &Language::Toml.comments(src)),
            "a = 1\nb = 2\nc = 3\n"
        );
    }

    #[test]
    fn strip_drops_the_blank_lines_a_header_comment_leaves() {
        let src = "//! header\n\nuse std::fs;\n";
        assert_eq!(strip(src, &Language::Rust.comments(src)), "use std::fs;\n");
    }

    #[test]
    fn workspace_has_no_comments() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let comments = scan(&root).expect("the workspace is readable");
        let listed: Vec<String> = comments
            .iter()
            .map(|c| format!("{}:{}:{}: {}", c.path.display(), c.line, c.column, c.text))
            .collect();
        assert!(
            listed.is_empty(),
            "comments are not allowed; run `cargo gc run -p no-comments -- --fix`\n{}",
            listed.join("\n")
        );
    }
}
