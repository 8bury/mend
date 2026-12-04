use std::collections::HashSet;
use std::time::Duration;

use harper_core::linting::LintKind;
use serde::{Deserialize, Serialize};

use crate::model;
use crate::{Issue, Kind, Tone};

pub const DEFAULT_URL: &str = "http://127.0.0.1:11434/v1";
pub const DEFAULT_MODEL: &str = "qwen3:0.6b";

const RULE: &str = "LocalLLM";
const FALLBACK_MESSAGE: &str = "Suggested by local LLM.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_EDIT_WORDS: usize = 4;
const MAX_REASON_CHARS: usize = 120;

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: [Message<'a>; 2],
    temperature: f32,
    max_tokens: u32,
    stream: bool,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct RawEdit {
    original: String,
    replacement: String,
    #[serde(default)]
    reason: String,
}

pub fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return false;
        };
        if !tail.is_empty() && !valid_port(tail) {
            return false;
        }
        ipv6
    } else {
        match authority.split_once(':') {
            Some((host, port)) => {
                if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                    return false;
                }
                host
            }
            None => authority,
        }
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn valid_port(tail: &str) -> bool {
    tail.strip_prefix(':')
        .is_some_and(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()))
}

pub fn check(
    url: &str,
    model_name: &str,
    text: &str,
    tone: Tone,
    accepted: &HashSet<String>,
) -> Vec<Issue> {
    if text.trim().is_empty() || model_name.trim().is_empty() {
        return Vec::new();
    }
    if !is_loopback_url(url) {
        model::note_load_error(Some(
            "local LLM URL must point to localhost, 127.0.0.1 or [::1]".to_string(),
        ));
        return Vec::new();
    }
    let endpoint = format!("{}/chat/completions", url.trim().trim_end_matches('/'));
    let system = system_prompt(tone, text, accepted);
    let body = ChatRequest {
        model: model_name.trim(),
        messages: [
            Message {
                role: "system",
                content: &system,
            },
            Message {
                role: "user",
                content: text,
            },
        ],
        temperature: 0.0,
        max_tokens: 256,
        stream: false,
    };
    let Ok(payload) = serde_json::to_string(&body) else {
        return Vec::new();
    };
    let response = match ureq::post(&endpoint)
        .header("Content-Type", "application/json")
        .config()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .send(payload.as_bytes())
    {
        Ok(response) => response,
        Err(error) => {
            model::note_load_error(Some(format!(
                "local LLM at {} is unavailable: {error}",
                url.trim()
            )));
            return Vec::new();
        }
    };
    let raw_body = match response.into_body().read_to_string() {
        Ok(text) => text,
        Err(error) => {
            model::note_load_error(Some(format!(
                "local LLM response could not be read: {error}"
            )));
            return Vec::new();
        }
    };
    let parsed: ChatResponse = match serde_json::from_str(&raw_body) {
        Ok(parsed) => parsed,
        Err(error) => {
            model::note_load_error(Some(format!("local LLM returned unreadable JSON: {error}")));
            return Vec::new();
        }
    };
    model::note_load_error(None);
    let Some(content) = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|choice| choice.message.content)
    else {
        return Vec::new();
    };
    let edits = parse_edits(&content);
    edits_to_issues(text, edits, tone, accepted)
}

fn system_prompt(tone: Tone, text: &str, accepted: &HashSet<String>) -> String {
    let tone_rule = match tone {
        Tone::Casual => {
            "Tone is casual: leave lowercase style, slang, abbreviations and missing apostrophes alone."
        }
        Tone::Formal => "Tone is formal: fix grammar, spelling, capitalization and word choice.",
    };
    let kept: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-')
        .filter(|word| !word.is_empty() && accepted.contains(&word.to_lowercase()))
        .take(12)
        .collect();
    let keep_line = if kept.is_empty() {
        String::new()
    } else {
        format!(" Never change these words: {}.", kept.join(", "))
    };
    format!(
        "You are a minimal English grammar and real-word typo checker. \
         Only fix clear grammar, spelling, or wrong-word mistakes (like \"died my hair\" -> \"dyed my hair\"). \
         Preserve the writer's voice. {tone_rule}{keep_line} \
         Reply ONLY with a JSON array of objects: \
         [{{\"original\":\"exact span\",\"replacement\":\"fixed span\",\"reason\":\"short one-line reason\"}}]. \
         Return [] if nothing needs fixing."
    )
}

fn strip_thinking(raw: &str) -> &str {
    match raw.rfind("</think>") {
        Some(end) => raw[end + "</think>".len()..].trim(),
        None => raw.trim(),
    }
}

fn parse_edits(raw: &str) -> Vec<RawEdit> {
    let cleaned = strip_thinking(raw);
    if let Ok(edits) = serde_json::from_str::<Vec<RawEdit>>(cleaned) {
        return edits;
    }
    let Some(start) = cleaned.find('[') else {
        return Vec::new();
    };
    let Some(end) = cleaned.rfind(']') else {
        return Vec::new();
    };
    if end < start {
        return Vec::new();
    }
    serde_json::from_str::<Vec<RawEdit>>(&cleaned[start..=end]).unwrap_or_default()
}

fn edits_to_issues(
    text: &str,
    edits: Vec<RawEdit>,
    tone: Tone,
    accepted: &HashSet<String>,
) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for edit in edits {
        let original = edit.original.trim();
        let replacement = edit.replacement.trim();
        if original.is_empty() || original == replacement {
            continue;
        }
        if original.split_whitespace().count() > MAX_EDIT_WORDS
            || replacement.split_whitespace().count() > MAX_EDIT_WORDS
        {
            continue;
        }
        if tone == Tone::Casual && original.eq_ignore_ascii_case(replacement) {
            continue;
        }
        if accepted.contains(&original.to_lowercase()) {
            continue;
        }
        let found = text[cursor..]
            .find(original)
            .map(|rel| cursor + rel)
            .or_else(|| text.find(original));
        let Some(start) = found else {
            continue;
        };
        let end = start + original.len();
        if out
            .iter()
            .any(|existing: &Issue| start < existing.range.end && existing.range.start < end)
        {
            continue;
        }
        cursor = end;
        let reason = format_reason(&edit.reason);
        out.push(Issue {
            range: start..end,
            original: original.to_string(),
            replacements: vec![replacement.to_string()],
            kind: Kind(LintKind::Grammar),
            message: reason,
            rule: RULE.to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        });
    }
    out.sort_by_key(|issue| issue.range.start);
    out
}

fn format_reason(raw: &str) -> String {
    let one_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.is_empty() {
        return FALLBACK_MESSAGE.to_string();
    }
    if one_line.chars().count() <= MAX_REASON_CHARS {
        one_line
    } else {
        let cut: String = one_line.chars().take(MAX_REASON_CHARS - 1).collect();
        format!("{cut}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_url_accepts_only_local_http_hosts() {
        assert!(is_loopback_url("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_url("http://localhost:8080/v1"));
        assert!(is_loopback_url("http://[::1]:11434/v1"));
        assert!(is_loopback_url("http://localhost"));
        assert!(!is_loopback_url("https://api.openai.com/v1"));
        assert!(!is_loopback_url("http://192.168.1.5:11434/v1"));
        assert!(!is_loopback_url("http://user@127.0.0.1:11434/v1"));
        assert!(!is_loopback_url("http://localhost.evil.com/v1"));
    }

    #[test]
    fn parses_json_with_thinking_and_markdown_fences() {
        let raw = "<think>died should be dyed</think>\n```json\n[{\"original\":\"died\",\"replacement\":\"dyed\",\"reason\":\"Use dyed for coloring hair.\"}]\n```";
        let edits = parse_edits(raw);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].original, "died");
        assert_eq!(edits[0].replacement, "dyed");
    }

    #[test]
    fn edits_map_to_issues_and_respect_accepted_words() {
        let mut accepted = HashSet::new();
        accepted.insert("hyprland".to_string());
        let issues = edits_to_issues(
            "i died my hair purple on hyprland",
            vec![
                RawEdit {
                    original: "died".into(),
                    replacement: "dyed".into(),
                    reason: "Use dyed for coloring hair.".into(),
                },
                RawEdit {
                    original: "hyprland".into(),
                    replacement: "Highland".into(),
                    reason: "Spelling.".into(),
                },
            ],
            Tone::Casual,
            &accepted,
        );
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].original, "died");
        assert_eq!(issues[0].replacements, vec!["dyed"]);
        assert_eq!(issues[0].message, "Use dyed for coloring hair.");
        assert!(issues[0].suggested_only);
    }
}
