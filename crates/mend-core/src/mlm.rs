use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use harper_core::linting::LintKind;
use ort::session::Session;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::model::{self, MODEL_ONNX, TOKENIZER_JSON};
use crate::{Issue, Kind, match_case};

const CONFUSIONS_RAW: &str = include_str!("../words/confusions.txt");
const MASK_TOKEN: &str = "[MASK]";
const MAX_INPUT_TOKENS: usize = 256;
const MIN_LOG_PROB_MARGIN: f32 = 1.75;
const RULE: &str = "Context";

static CONFUSIONS: LazyLock<HashMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    let mut map: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    for line in CONFUSIONS_RAW.lines() {
        let group: Vec<&'static str> = line
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty())
            .collect();
        if group.len() < 2 {
            continue;
        }
        for &word in &group {
            let entry = map.entry(word).or_default();
            for &other in &group {
                if other != word && !entry.contains(&other) {
                    entry.push(other);
                }
            }
        }
    }
    map
});

struct Cached {
    dir: PathBuf,
    model: Arc<Mutex<MlmModel>>,
}

static CACHE: LazyLock<Mutex<Option<Cached>>> = LazyLock::new(|| Mutex::new(None));

pub fn are_confused(a: &str, b: &str) -> bool {
    let a = a.trim().to_lowercase();
    let b = b.trim().to_lowercase();
    CONFUSIONS
        .get(a.as_str())
        .is_some_and(|others| others.iter().any(|&other| other == b))
}

pub fn alternatives(word: &str) -> Option<&'static [&'static str]> {
    let lower = word.trim().to_lowercase();
    CONFUSIONS.get(lower.as_str()).map(Vec::as_slice)
}

pub fn evict(keep: Option<&Path>) {
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    let drop = match (cache.as_ref(), keep) {
        (Some(loaded), Some(dir)) => loaded.dir != dir,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if drop {
        *cache = None;
    }
}

pub fn check(dir: &Path, text: &str) -> Vec<Issue> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let candidates = find_candidates(text);
    if candidates.is_empty() {
        return Vec::new();
    }
    let Ok(model) = cached(dir) else {
        return Vec::new();
    };
    let mut model = model.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut issues = Vec::new();
    for candidate in candidates {
        if let Some((replacement, _margin)) = model.score(text, &candidate) {
            let original = &text[candidate.start..candidate.end];
            let matched = match_case(original, replacement);
            if matched == original {
                continue;
            }
            issues.push(Issue {
                range: candidate.start..candidate.end,
                original: original.to_string(),
                replacements: vec![matched.clone()],
                kind: Kind(LintKind::WordChoice),
                message: format!("Did you mean \"{matched}\"?"),
                rule: RULE.to_string(),
                proper: false,
                not_english: false,
                suggested_only: true,
            });
        }
    }
    issues
}

fn cached(dir: &Path) -> Result<Arc<Mutex<MlmModel>>, String> {
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(loaded) = cache.as_ref()
        && loaded.dir == dir
    {
        return Ok(loaded.model.clone());
    }
    match MlmModel::load(dir) {
        Ok(loaded) => {
            let loaded = Arc::new(Mutex::new(loaded));
            *cache = Some(Cached {
                dir: dir.to_path_buf(),
                model: loaded.clone(),
            });
            let dir_str = dir.display().to_string();
            if model::load_error().is_some_and(|message| message.contains(&dir_str)) {
                model::note_load_error(None);
            }
            Ok(loaded)
        }
        Err(message) => {
            let full = format!(
                "the grammar model in {} is unavailable: {message}",
                dir.display()
            );
            *cache = None;
            model::note_load_error(Some(full.clone()));
            Err(full)
        }
    }
}

struct Candidate {
    start: usize,
    end: usize,
    lower: String,
    others: &'static [&'static str],
}

fn find_candidates(text: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_alphabetic() {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
            at += 1;
        }
        let prev_ok = start == 0 || !matches!(bytes[start - 1], b'\'' | b'-' | b'_' | b'/' | b'@');
        let next_ok = at == bytes.len() || !matches!(bytes[at], b'\'' | b'-' | b'_' | b'/');
        if !prev_ok || !next_ok {
            continue;
        }
        let lower = text[start..at].to_ascii_lowercase();
        if let Some(others) = CONFUSIONS.get(lower.as_str()) {
            out.push(Candidate {
                start,
                end: at,
                lower,
                others: others.as_slice(),
            });
        }
    }
    out
}

struct MlmModel {
    session: Session,
    tokenizer: Tokenizer,
    mask_id: u32,
}

impl MlmModel {
    fn load(dir: &Path) -> Result<MlmModel, String> {
        let missing: Vec<&str> = [MODEL_ONNX, TOKENIZER_JSON]
            .into_iter()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        if !missing.is_empty() {
            return Err(format!("{} could not be found", missing.join(", ")));
        }
        let session = model::open_session(&dir.join(MODEL_ONNX))?;
        let mut tokenizer = Tokenizer::from_file(dir.join(TOKENIZER_JSON))
            .map_err(|error| format!("{TOKENIZER_JSON} could not be read: {error}"))?;
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(None)
            .map_err(|error| format!("{TOKENIZER_JSON} could not be prepared: {error}"))?;
        let mask_id = tokenizer
            .token_to_id(MASK_TOKEN)
            .ok_or_else(|| format!("{TOKENIZER_JSON} has no {MASK_TOKEN} token"))?;
        Ok(MlmModel {
            session,
            tokenizer,
            mask_id,
        })
    }

    fn single_token_id(&self, word: &str) -> Option<usize> {
        self.tokenizer
            .token_to_id(word)
            .map(|id| id as usize)
    }

    fn score(&mut self, text: &str, candidate: &Candidate) -> Option<(&'static str, f32)> {
        let orig_id = self.single_token_id(&candidate.lower)?;
        let alt_ids: Vec<(&'static str, usize)> = candidate
            .others
            .iter()
            .filter_map(|&alt| self.single_token_id(alt).map(|id| (alt, id)))
            .collect();
        if alt_ids.is_empty() {
            return None;
        }
        let window = sentence_window(text, candidate.start, candidate.end);
        let rel_start = candidate.start - window.start;
        let rel_end = candidate.end - window.start;
        let slice = &text[window.start..window.end];
        let masked = format!("{}{MASK_TOKEN}{}", &slice[..rel_start], &slice[rel_end..]);
        let encoding = self.tokenizer.encode(masked, true).ok()?;
        let mut ids: Vec<i64> = encoding.get_ids().iter().map(|&id| i64::from(id)).collect();
        ids.truncate(MAX_INPUT_TOKENS);
        let mask_pos = ids.iter().position(|&id| id == i64::from(self.mask_id))?;
        let seq = ids.len();
        let mask = vec![1i64; seq];
        let ids_tensor = Tensor::from_array((vec![1i64, seq as i64], ids)).ok()?;
        let mask_tensor = Tensor::from_array((vec![1i64, seq as i64], mask)).ok()?;
        let outputs = self
            .session
            .run(ort::inputs![
                "input_ids" => ids_tensor.upcast(),
                "attention_mask" => mask_tensor.upcast()
            ])
            .ok()?;
        let (shape, logits) = outputs.get("logits")?.try_extract_tensor::<f32>().ok()?;
        let vocab = shape.get(2).and_then(|&dim| usize::try_from(dim).ok())?;
        let offset = mask_pos * vocab;
        let row = logits.get(offset..offset + vocab)?;
        pick_best(row, orig_id, &alt_ids, MIN_LOG_PROB_MARGIN)
    }
}

fn sentence_window(text: &str, start: usize, end: usize) -> std::ops::Range<usize> {
    let bytes = text.as_bytes();
    let mut left = start;
    while left > 0 {
        if matches!(bytes[left - 1], b'\n' | b'.' | b'!' | b'?') {
            break;
        }
        left -= 1;
    }
    let mut right = end;
    while right < bytes.len() {
        if matches!(bytes[right], b'\n' | b'.' | b'!' | b'?') {
            right += 1;
            break;
        }
        right += 1;
    }
    left..right
}

fn log_softmax_at(logits: &[f32], indices: &[usize]) -> Option<Vec<f32>> {
    if logits.is_empty() {
        return None;
    }
    let max_val = logits
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let sum_exp: f32 = logits.iter().map(|&v| (v - max_val).exp()).sum();
    let log_norm = max_val + sum_exp.ln();
    indices
        .iter()
        .map(|&idx| logits.get(idx).map(|&v| v - log_norm))
        .collect()
}

fn pick_best(
    row: &[f32],
    orig_id: usize,
    alt_ids: &[(&'static str, usize)],
    min_margin: f32,
) -> Option<(&'static str, f32)> {
    let mut indices = Vec::with_capacity(alt_ids.len() + 1);
    indices.push(orig_id);
    for &(_, id) in alt_ids {
        indices.push(id);
    }
    let scores = log_softmax_at(row, &indices)?;
    let orig_score = scores[0];
    let mut best: Option<(&'static str, f32)> = None;
    for (idx, &(alt, _)) in alt_ids.iter().enumerate() {
        let margin = scores[idx + 1] - orig_score;
        if margin >= min_margin && best.is_none_or(|(_, prev)| margin > prev) {
            best = Some((alt, margin));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confusion_pairs_are_symmetric_and_case_insensitive() {
        assert!(are_confused("died", "dyed"));
        assert!(are_confused("Dyed", "DIED"));
        assert!(are_confused("loose", "lose"));
        assert!(!are_confused("died", "hair"));
    }

    #[test]
    fn candidates_skip_identifiers_and_contractions() {
        let found = find_candidates("i died my hair purple, without foo_died and died-out");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].lower, "died");
    }

    #[test]
    fn pick_best_requires_the_log_prob_margin() {
        let row = [1.0f32, 4.0, 0.5];
        let winner = pick_best(&row, 0, &[("dyed", 1), ("other", 2)], 2.5);
        assert_eq!(winner.map(|(w, _)| w), Some("dyed"));
        let too_close = [1.0f32, 2.0, 0.5];
        assert_eq!(pick_best(&too_close, 0, &[("dyed", 1)], 2.5), None);
    }

    #[test]
    fn sentence_window_isolates_the_containing_sentence() {
        let text = "First sentence. i died my hair purple! Last one.";
        let start = text.find("died").unwrap();
        let win = sentence_window(text, start, start + 4);
        assert_eq!(text[win].trim(), "i died my hair purple!");
    }
}
