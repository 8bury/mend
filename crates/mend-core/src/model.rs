use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use harper_core::linting::LintKind;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::{Issue, Kind, Tone};

const ENCODER: &str = "encoder_model.onnx";
const DECODER: &str = "decoder_model.onnx";
const TOKENIZER: &str = "tokenizer.json";
const ENV: &str = "MEND_MODEL_DIR";
const MESSAGE: &str = "Suggested by local grammar model.";
const CHUNK_BYTES: usize = 64 * 1024;
const MEGABYTE: u64 = 1024 * 1024;
const THREADS: usize = 4;
const MAX_INPUT_TOKENS: usize = 256;
const MAX_NEW_TOKENS: usize = 96;
const MIN_NEW_TOKENS: usize = 12;
const SENTENCE_LINE_WORDS: usize = 20;
const CHUNK_WORDS: usize = 40;
const START: i64 = 0;
const EOS: i64 = 1;
const HIDDEN_WIDTH: usize = 512;
const MAX_OLD_WORDS: usize = 3;
const MAX_NEW_WORDS: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModelId {
    RulesOnly,
    #[default]
    GecT5Small,
    GecT5SmallFull,
}

pub struct ModelFile {
    pub local: &'static str,
    pub url: &'static str,
}

pub struct ModelInfo {
    pub id: ModelId,
    pub key: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub recommended: bool,
    pub wait_label: &'static str,
    pub wait_ms: u32,
    pub coverage_label: &'static str,
    pub coverage_rank: u8,
    pub size_mb: u32,
    pub license: &'static str,
    pub prefix: &'static str,
    pub dir_name: Option<&'static str>,
    pub files: &'static [ModelFile],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub dir: PathBuf,
    pub prefix: String,
}

const RULES_ONLY: ModelInfo = ModelInfo {
    id: ModelId::RulesOnly,
    key: "rules-only",
    name: "Rules only",
    subtitle: "Harper + Brazilian rules",
    recommended: false,
    wait_label: "~15 ms",
    wait_ms: 15,
    coverage_label: "Known patterns",
    coverage_rank: 1,
    size_mb: 0,
    license: "MIT",
    prefix: "",
    dir_name: None,
    files: &[],
};

const GEC_T5_SMALL: ModelInfo = ModelInfo {
    id: ModelId::GecT5Small,
    key: "gec-t5-small",
    name: "gec-t5 small",
    subtitle: "Unbabel T5 small (INT8)",
    recommended: true,
    wait_label: "~60 ms",
    wait_ms: 60,
    coverage_label: "Unseen grammar",
    coverage_rank: 3,
    size_mb: 93,
    license: "Apache-2.0",
    prefix: "gec: ",
    dir_name: Some("gec-t5-small-int8"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/TonyRaju/gec-t5-small-coedit-onnx-int8/resolve/main/encoder_model.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/TonyRaju/gec-t5-small-coedit-onnx-int8/resolve/main/decoder_model.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/TonyRaju/gec-t5-small-coedit-onnx-int8/resolve/main/tokenizer.json",
        },
    ],
};

const GEC_T5_SMALL_FULL: ModelInfo = ModelInfo {
    id: ModelId::GecT5SmallFull,
    key: "gec-t5-small-fp32",
    name: "gec-t5 small (full)",
    subtitle: "Unbabel T5 small (FP32)",
    recommended: false,
    wait_label: "~180 ms",
    wait_ms: 180,
    coverage_label: "Unseen grammar (full)",
    coverage_rank: 4,
    size_mb: 376,
    license: "Apache-2.0",
    prefix: "gec: ",
    dir_name: Some("gec-t5-small-fp32"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/JonaWhisper/jonawhisper-gec-t5-small-onnx/resolve/main/encoder_model.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/JonaWhisper/jonawhisper-gec-t5-small-onnx/resolve/main/decoder_model.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/JonaWhisper/jonawhisper-gec-t5-small-onnx/resolve/main/tokenizer.json",
        },
    ],
};

impl ModelId {
    pub const ALL: [ModelId; 3] = [
        ModelId::RulesOnly,
        ModelId::GecT5Small,
        ModelId::GecT5SmallFull,
    ];

    pub fn info(self) -> &'static ModelInfo {
        match self {
            ModelId::RulesOnly => &RULES_ONLY,
            ModelId::GecT5Small => &GEC_T5_SMALL,
            ModelId::GecT5SmallFull => &GEC_T5_SMALL_FULL,
        }
    }

    pub fn parse(value: &str) -> Option<ModelId> {
        let value = value.trim();
        if ["none", "off"]
            .iter()
            .any(|alias| value.eq_ignore_ascii_case(alias))
        {
            return Some(ModelId::RulesOnly);
        }
        ModelId::ALL
            .into_iter()
            .find(|id| id.info().key.eq_ignore_ascii_case(value))
    }

    pub fn models_root() -> Option<PathBuf> {
        dirs::data_local_dir().map(|dir| dir.join("mend").join("models"))
    }

    pub fn dir(self) -> Option<PathBuf> {
        let dir_name = self.info().dir_name?;
        if self == ModelId::GecT5Small
            && let Some(dir) = std::env::var_os(ENV)
        {
            let dir = PathBuf::from(dir);
            if !dir.as_os_str().is_empty() {
                return Some(dir);
            }
        }
        ModelId::models_root().map(|root| root.join(dir_name))
    }

    pub fn is_installed(self) -> bool {
        match self.info().dir_name {
            None => true,
            Some(_) => self.dir().is_some_and(|dir| installed(&dir)),
        }
    }

    pub fn spec(self) -> Option<ModelSpec> {
        Some(ModelSpec {
            dir: self.dir()?,
            prefix: self.info().prefix.to_string(),
        })
    }

    pub fn delete(self) -> Result<(), String> {
        let Some(dir) = self.dir() else {
            return Err("the rules-only model keeps no files to delete".to_string());
        };
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .map_err(|error| format!("could not remove {}: {error}", dir.display()))?;
        }
        let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if cache.as_ref().is_some_and(|loaded| loaded.dir == dir) {
            *cache = None;
        }
        Ok(())
    }
}

pub fn download<F>(id: ModelId, cancel: &AtomicBool, mut on_progress: F) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64),
{
    let Some(dir) = id.dir() else {
        return Err("the rules-only model has nothing to download".to_string());
    };
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let mut parts: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(id.info().files.len());
    if let Err(error) = stage(id, &dir, cancel, &mut on_progress, &mut parts) {
        for (staged, _) in &parts {
            let _ = std::fs::remove_file(staged);
        }
        return Err(error);
    }
    for (staged, final_path) in parts {
        if final_path.exists() {
            std::fs::remove_file(&final_path)
                .map_err(|error| format!("could not replace {}: {error}", final_path.display()))?;
        }
        std::fs::rename(&staged, &final_path)
            .map_err(|error| format!("could not finish {}: {error}", final_path.display()))?;
    }
    Ok(dir)
}

fn stage<F>(
    id: ModelId,
    dir: &Path,
    cancel: &AtomicBool,
    on_progress: &mut F,
    parts: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    let mut done = 0u64;
    let mut total = u64::from(id.info().size_mb) * MEGABYTE;
    on_progress(done, total);
    for file in id.info().files {
        let staged = dir.join(format!("{}.part", file.local));
        parts.push((staged.clone(), dir.join(file.local)));
        let response = ureq::get(file.url)
            .call()
            .map_err(|error| format!("could not download {}: {error}", file.url))?;
        let expected = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        total = total.max(done + expected);
        let mut writer = std::fs::File::create(&staged)
            .map_err(|error| format!("could not write {}: {error}", staged.display()))?;
        let mut reader = response.into_body().into_reader();
        let mut buffer = vec![0u8; CHUNK_BYTES];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".to_string());
            }
            let read = reader
                .read(&mut buffer)
                .map_err(|error| format!("could not download {}: {error}", file.url))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buffer[..read])
                .map_err(|error| format!("could not write {}: {error}", staged.display()))?;
            done += read as u64;
            on_progress(done, total.max(done));
        }
    }
    Ok(())
}

struct Cached {
    dir: PathBuf,
    model: Arc<Mutex<GecModel>>,
}

static CACHE: LazyLock<Mutex<Option<Cached>>> = LazyLock::new(|| Mutex::new(None));

static ENVIRONMENT: LazyLock<Option<ort::environment::Environment>> =
    LazyLock::new(|| ort::init().with_name("mend").build().ok());

fn installed(dir: &Path) -> bool {
    dir.join(ENCODER).is_file() && dir.join(DECODER).is_file() && dir.join(TOKENIZER).is_file()
}

pub fn check(spec: &ModelSpec, text: &str, tone: Tone) -> Vec<Issue> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let Some(model) = cached(&spec.dir) else {
        return Vec::new();
    };
    let mut model = model.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(rewritten) = model.rewrite(text, &spec.prefix) else {
        return Vec::new();
    };
    if rewritten == text {
        return Vec::new();
    }
    suggest(text, &rewritten, tone)
}

fn cached(dir: &Path) -> Option<Arc<Mutex<GecModel>>> {
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(loaded) = cache.as_ref()
        && loaded.dir == dir
    {
        return Some(loaded.model.clone());
    }
    let model = Arc::new(Mutex::new(GecModel::load(dir)?));
    *cache = Some(Cached {
        dir: dir.to_path_buf(),
        model: model.clone(),
    });
    Some(model)
}

pub struct GecModel {
    encoder: Session,
    decoder: Session,
    tokenizer: Tokenizer,
}

impl GecModel {
    fn load(dir: &Path) -> Option<GecModel> {
        let environment = ENVIRONMENT.as_ref()?;
        let encoder = session(environment, &dir.join(ENCODER))?;
        let decoder = session(environment, &dir.join(DECODER))?;
        let mut tokenizer = Tokenizer::from_file(dir.join(TOKENIZER)).ok()?;
        tokenizer.with_padding(None);
        tokenizer.with_truncation(None).ok()?;
        Some(GecModel {
            encoder,
            decoder,
            tokenizer,
        })
    }

    pub fn rewrite(&mut self, text: &str, prefix: &str) -> Option<String> {
        if text.trim().is_empty() {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                out.push('\n');
            }
            if line.trim().is_empty() {
                out.push_str(line);
                continue;
            }
            out.push_str(&self.rewrite_line(line, prefix));
        }
        Some(out)
    }

    fn rewrite_line(&mut self, line: &str, prefix: &str) -> String {
        let lead = line.len() - line.trim_start().len();
        let trail = line.len() - line.trim_end().len();
        let body: Vec<String> = chunks(line.trim())
            .iter()
            .map(|chunk| self.rewrite_chunk(chunk, prefix))
            .collect();
        format!(
            "{}{}{}",
            &line[..lead],
            body.join(" "),
            &line[line.len() - trail..]
        )
    }

    fn rewrite_chunk(&mut self, chunk: &str, prefix: &str) -> String {
        let input = format!("{prefix}{chunk}");
        let Ok(encoding) = self.tokenizer.encode(input, true) else {
            return chunk.to_string();
        };
        let mut ids: Vec<i64> = encoding.get_ids().iter().map(|id| i64::from(*id)).collect();
        ids.truncate(MAX_INPUT_TOKENS);
        if ids.is_empty() {
            return chunk.to_string();
        }
        let seq = ids.len();
        let mask = vec![1i64; seq];
        let Ok(ids_tensor) = Tensor::from_array((vec![1i64, seq as i64], ids)) else {
            return chunk.to_string();
        };
        let Ok(mask_tensor) = Tensor::from_array((vec![1i64, seq as i64], mask)) else {
            return chunk.to_string();
        };
        let outputs = match self
            .encoder
            .run(ort::inputs!["input_ids" => ids_tensor.upcast(), "attention_mask" => mask_tensor.upcast()])
        {
            Ok(outputs) => outputs,
            Err(_) => return chunk.to_string(),
        };
        let hidden = match outputs["last_hidden_state"].try_extract_tensor::<f32>() {
            Ok((_, hidden)) => hidden.to_vec(),
            Err(_) => return chunk.to_string(),
        };
        let mut decoded: Vec<i64> = vec![START];
        let max_new = ((seq as f32 * 1.6) as usize + 8).clamp(MIN_NEW_TOKENS, MAX_NEW_TOKENS);
        for _ in 0..max_new {
            let length = decoded.len() as i64;
            let Ok(mask_tensor) = Tensor::from_array((vec![1i64, seq as i64], vec![1i64; seq]))
            else {
                break;
            };
            let Ok(decoded_tensor) = Tensor::from_array((vec![1i64, length], decoded.clone()))
            else {
                break;
            };
            let Ok(hidden_tensor) =
                Tensor::from_array((vec![1i64, seq as i64, HIDDEN_WIDTH as i64], hidden.clone()))
            else {
                break;
            };
            let outputs = match self.decoder.run(ort::inputs![
                "encoder_attention_mask" => mask_tensor.upcast(),
                "input_ids" => decoded_tensor.upcast(),
                "encoder_hidden_states" => hidden_tensor.upcast(),
            ]) {
                Ok(outputs) => outputs,
                Err(_) => break,
            };
            let next = match outputs["logits"].try_extract_tensor::<f32>() {
                Ok((shape, logits)) => {
                    let width = shape[2] as usize;
                    let offset = (length as usize - 1) * width;
                    match logits.get(offset..offset + width).and_then(argmax) {
                        Some(next) => next as i64,
                        None => break,
                    }
                }
                Err(_) => break,
            };
            if next == EOS {
                break;
            }
            decoded.push(next);
        }
        let ids: Vec<u32> = decoded[1..].iter().map(|id| *id as u32).collect();
        let Ok(text) = self.tokenizer.decode(&ids, true) else {
            return chunk.to_string();
        };
        let text = text.trim();
        if text.is_empty() {
            chunk.to_string()
        } else {
            text.to_string()
        }
    }
}

fn session(environment: &ort::environment::Environment, path: &Path) -> Option<Session> {
    Session::builder(environment)
        .ok()?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .ok()?
        .with_intra_threads(THREADS)
        .ok()?
        .commit_from_file(path)
        .ok()
}

fn argmax(values: &[f32]) -> Option<usize> {
    let mut best = 0;
    let mut found = false;
    for (index, value) in values.iter().enumerate() {
        if !found || *value > values[best] {
            best = index;
            found = true;
        }
    }
    found.then_some(best)
}

fn chunks(line: &str) -> Vec<&str> {
    if tokens(line).len() <= SENTENCE_LINE_WORDS {
        return vec![line];
    }
    sentences(line).into_iter().flat_map(hard_chunks).collect()
}

fn sentences(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        if matches!(bytes[at], b'.' | b'!' | b'?') {
            let mut after = at + 1;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after > at + 1 {
                push_trimmed(&mut out, line, start, at + 1);
                start = after;
            }
            at = after;
        } else {
            at += 1;
        }
    }
    push_trimmed(&mut out, line, start, line.len());
    out
}

fn push_trimmed<'a>(out: &mut Vec<&'a str>, line: &'a str, start: usize, end: usize) {
    let piece = line[start..end].trim();
    if !piece.is_empty() {
        out.push(piece);
    }
}

fn hard_chunks(sentence: &str) -> Vec<&str> {
    let words = tokens(sentence);
    if words.len() <= CHUNK_WORDS {
        return vec![sentence];
    }
    words
        .chunks(CHUNK_WORDS)
        .map(|group| &sentence[group[0].start..group[group.len() - 1].end])
        .collect()
}

pub fn suggest(text: &str, rewritten: &str, tone: Tone) -> Vec<Issue> {
    let source = tokens(text);
    if source.is_empty() {
        return Vec::new();
    }
    let old: Vec<String> = source.iter().map(|token| token.word.clone()).collect();
    let new: Vec<String> = tokens(rewritten)
        .into_iter()
        .map(|token| token.word)
        .collect();
    let mut issues = Vec::new();
    for hunk in hunks(&old, &new) {
        let before = &old[hunk.i1..hunk.i2];
        let after = &new[hunk.j1..hunk.j2];
        if !ok(before, after) {
            continue;
        }
        if tone == Tone::Casual && apostrophes_only(before, after) {
            continue;
        }
        let replacement = after.join(" ");
        let (start, end, with) = if hunk.i1 < hunk.i2 {
            let mut start = source[hunk.i1].start;
            let mut end = source[hunk.i2 - 1].end;
            let with = if replacement.is_empty() {
                if text.as_bytes().get(end) == Some(&b' ') {
                    end += 1;
                } else if end == text.len() && start > 0 && text.as_bytes()[start - 1] == b' ' {
                    start -= 1;
                }
                String::new()
            } else if text[start..].starts_with(|c: char| c.is_uppercase()) {
                uppercase_first(&replacement)
            } else {
                replacement
            };
            (start, end, with)
        } else if hunk.i1 < source.len() {
            let start = source[hunk.i1].start;
            (start, start, format!("{replacement} "))
        } else {
            let end = source[source.len() - 1].end;
            (end, end, format!(" {replacement}"))
        };
        issues.push(Issue {
            range: start..end,
            original: text[start..end].to_string(),
            replacements: vec![with],
            kind: Kind(LintKind::Grammar),
            message: MESSAGE.to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        });
    }
    issues
}

fn uppercase_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

struct Token {
    start: usize,
    end: usize,
    word: String,
}

fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_alphanumeric() {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_alphanumeric() {
            at += 1;
        }
        let quote = text[at..].starts_with('\'') || text[at..].starts_with('\u{2019}');
        if quote {
            let after = at + text[at..].chars().next().map_or(0, char::len_utf8);
            let mut letters = after;
            while letters < bytes.len() && bytes[letters].is_ascii_alphabetic() {
                letters += 1;
            }
            if letters > after {
                at = letters;
            }
        }
        out.push(Token {
            start,
            end: at,
            word: normalize(&text[start..at]),
        });
    }
    out
}

fn normalize(word: &str) -> String {
    word.replace('\u{2019}', "'").to_lowercase()
}

fn bare(word: &str) -> String {
    word.chars().filter(|c| *c != '\'').collect()
}

fn apostrophes_only(before: &[String], after: &[String]) -> bool {
    before.len() == after.len()
        && !before.is_empty()
        && before
            .iter()
            .zip(after)
            .all(|(old, new)| bare(old) == bare(new))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hunk {
    i1: usize,
    i2: usize,
    j1: usize,
    j2: usize,
}

fn hunks(old: &[String], new: &[String]) -> Vec<Hunk> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    for (at_old, at_new, size) in matching_blocks(old, new) {
        if i < at_old || j < at_new {
            out.push(Hunk {
                i1: i,
                i2: at_old,
                j1: j,
                j2: at_new,
            });
        }
        i = at_old + size;
        j = at_new + size;
    }
    if i < old.len() || j < new.len() {
        out.push(Hunk {
            i1: i,
            i2: old.len(),
            j1: j,
            j2: new.len(),
        });
    }
    out
}

fn matching_blocks(old: &[String], new: &[String]) -> Vec<(usize, usize, usize)> {
    let mut queue = vec![(0usize, old.len(), 0usize, new.len())];
    let mut blocks = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (start, at, size) = longest_match(old, new, alo, ahi, blo, bhi);
        if size == 0 {
            continue;
        }
        blocks.push((start, at, size));
        if alo < start && blo < at {
            queue.push((alo, start, blo, at));
        }
        if start + size < ahi && at + size < bhi {
            queue.push((start + size, ahi, at + size, bhi));
        }
    }
    blocks.sort();
    blocks
}

fn longest_match(
    old: &[String],
    new: &[String],
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let mut best = (alo, blo, 0usize);
    let mut previous: HashMap<usize, usize> = HashMap::new();
    for (i, word) in old.iter().enumerate().take(ahi).skip(alo) {
        let mut current: HashMap<usize, usize> = HashMap::new();
        for (j, other) in new.iter().enumerate().take(bhi).skip(blo) {
            if word != other {
                continue;
            }
            let size = previous.get(&j.wrapping_sub(1)).copied().unwrap_or(0) + 1;
            if size > best.2 {
                best = (i + 1 - size, j + 1 - size, size);
            }
            current.insert(j, size);
        }
        previous = current;
    }
    best
}

fn ok(before: &[String], after: &[String]) -> bool {
    if before.is_empty() && after.is_empty() {
        return false;
    }
    if before.len() > MAX_OLD_WORDS || after.len() > MAX_NEW_WORDS {
        return false;
    }
    if before.iter().any(|word| word == "its") && !after.iter().any(|word| word == "it's") {
        return false;
    }
    for word in after {
        if !is_function_word(word) && !before.iter().any(|old| inflect(old, word)) {
            return false;
        }
    }
    for word in before {
        if !is_function_word(word) && !after.iter().any(|new| inflect(word, new)) {
            return false;
        }
    }
    true
}

fn is_function_word(word: &str) -> bool {
    FUNCTION_WORDS.contains(&word)
}

fn inflect(a: &str, b: &str) -> bool {
    if IRREGULAR.iter().any(|(x, y)| *x == a && *y == b) {
        return true;
    }
    for (from, to) in [(a, b), (b, a)] {
        for ending in ["s", "es", "ing", "ed", "d"] {
            if to == format!("{from}{ending}") {
                return true;
            }
        }
        if let Some(stem) = from.strip_suffix('e')
            && to == format!("{stem}ing")
        {
            return true;
        }
    }
    false
}

const IRREGULAR: [(&str, &str); 11] = [
    ("went", "go"),
    ("go", "went"),
    ("did", "do"),
    ("was", "were"),
    ("were", "was"),
    ("is", "are"),
    ("are", "is"),
    ("has", "have"),
    ("have", "has"),
    ("does", "do"),
    ("do", "does"),
];

const FUNCTION_WORDS: [&str; 50] = [
    "in", "on", "at", "to", "for", "of", "about", "with", "into", "from", "by", "is", "are", "was",
    "were", "am", "be", "been", "being", "have", "has", "had", "do", "does", "did", "don't",
    "doesn't", "didn't", "dont", "doesnt", "didnt", "it", "it's", "he", "she", "they", "we", "i",
    "you", "this", "that", "there", "much", "many", "a", "lot", "i've", "i'm", "'ve", "'s",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn casual(text: &str, rewritten: &str) -> Vec<Issue> {
        suggest(text, rewritten, Tone::Casual)
    }

    fn formal(text: &str, rewritten: &str) -> Vec<Issue> {
        suggest(text, rewritten, Tone::Formal)
    }

    fn spliced(text: &str, issues: &[Issue]) -> String {
        apply(
            text,
            issues
                .iter()
                .map(|issue| (issue.range.clone(), issue.replacements[0].as_str())),
        )
    }

    fn installed_gec() -> Option<ModelSpec> {
        ModelId::GecT5Small
            .is_installed()
            .then(|| ModelId::GecT5Small.spec())
            .flatten()
    }

    #[test]
    fn the_catalog_covers_every_id_once() {
        assert_eq!(ModelId::ALL.len(), 3);
        for id in ModelId::ALL {
            assert_eq!(id.info().id, id);
            assert_eq!(
                id,
                ModelId::parse(id.info().key).expect("every key parses back")
            );
            assert_eq!(ModelId::parse(&id.info().key.to_uppercase()), Some(id));
            assert_eq!(id.info().files.is_empty(), id == ModelId::RulesOnly);
            assert_eq!(id.info().dir_name.is_none(), id == ModelId::RulesOnly);
        }
        assert_eq!(ModelId::default(), ModelId::GecT5Small);
        assert!(
            ModelId::ALL
                .iter()
                .filter(|id| id.info().recommended)
                .count()
                == 1
        );
        assert!(ModelId::GecT5Small.info().recommended);
        assert_eq!(ModelId::parse("off"), Some(ModelId::RulesOnly));
        assert_eq!(ModelId::parse(" none "), Some(ModelId::RulesOnly));
        assert_eq!(
            ModelId::parse("gec-t5-small-fp32"),
            Some(ModelId::GecT5SmallFull)
        );
        assert_eq!(ModelId::parse("gpt"), None);
    }

    #[test]
    fn only_the_rules_are_always_installed() {
        assert!(ModelId::RulesOnly.is_installed());
        assert_eq!(ModelId::RulesOnly.dir(), None);
        assert_eq!(ModelId::RulesOnly.spec(), None);
        assert!(ModelId::RulesOnly.delete().is_err());
        assert!(download(ModelId::RulesOnly, &AtomicBool::new(false), |_, _| {}).is_err());
        assert_ne!(ModelId::GecT5Small.dir(), ModelId::GecT5SmallFull.dir());
    }

    #[test]
    fn a_missing_contraction_is_suggested_in_both_tones() {
        for issues in [
            casual("he dont like it.", "he doesn't like it."),
            formal("he dont like it.", "he doesn't like it."),
        ] {
            assert_eq!(issues.len(), 1, "{issues:#?}");
            assert_eq!(issues[0].range, 3..7);
            assert_eq!(issues[0].original, "dont");
            assert_eq!(issues[0].replacements, vec!["doesn't".to_string()]);
            assert!(issues[0].suggested_only);
            assert_eq!(issues[0].preselected(), None);
            assert_eq!(issues[0].kind, Kind(LintKind::Grammar));
            assert_eq!(issues[0].message, MESSAGE);
            assert!(!issues[0].proper);
            assert!(!issues[0].not_english);
        }
    }

    #[test]
    fn a_verb_inflection_is_suggested() {
        let text = "she go there every day";
        let rewritten = "she goes there every day";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].original, "go");
        assert_eq!(issues[0].replacements, vec!["goes".to_string()]);
        assert_eq!(spliced(text, &issues), rewritten);
    }

    #[test]
    fn an_irregular_verb_is_suggested() {
        let text = "i have went there";
        let rewritten = "i have gone there";
        assert!(
            casual(text, rewritten).is_empty(),
            "gone is not an inflection of went"
        );
        let text = "they was late";
        let rewritten = "they were late";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].replacements, vec!["were".to_string()]);
    }

    #[test]
    fn a_missing_preposition_is_inserted_before_the_word() {
        let text = "i was waiting you";
        let rewritten = "i was waiting for you";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].range, 14..14);
        assert_eq!(issues[0].original, "");
        assert_eq!(issues[0].replacements, vec!["for ".to_string()]);
        assert_eq!(spliced(text, &issues), rewritten);
    }

    #[test]
    fn a_missing_preposition_is_appended_at_the_end() {
        let text = "i like it";
        let rewritten = "i like it a lot";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].range, 9..9);
        assert_eq!(issues[0].replacements, vec![" a lot".to_string()]);
        assert_eq!(spliced(text, &issues), rewritten);
    }

    #[test]
    fn a_dropped_preposition_takes_the_trailing_space() {
        let text = "we should discuss about it";
        let rewritten = "we should discuss it";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].range, 18..24);
        assert_eq!(issues[0].original, "about ");
        assert_eq!(issues[0].replacements, vec![String::new()]);
        assert_eq!(spliced(text, &issues), rewritten);
    }

    #[test]
    fn a_dropped_trailer_takes_the_leading_space() {
        let text = "i like it a lot";
        let rewritten = "i like it";
        let issues = casual(text, rewritten);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].range, 9..15);
        assert_eq!(issues[0].original, " a lot");
        assert_eq!(spliced(text, &issues), rewritten);
    }

    #[test]
    fn a_changed_noun_is_never_suggested() {
        assert!(casual("claude is great", "my colleague is great").is_empty());
        assert!(casual("the dog barked", "the cat barked").is_empty());
        assert!(casual("i bought a car", "i bought a auto").is_empty());
    }

    #[test]
    fn punctuation_capitalization_and_emoji_are_never_suggested() {
        for (text, rewritten) in [
            ("hello there", "Hello there!"),
            ("hello there", "hello there :)"),
            ("hello world", "hello, world."),
            ("it works", "it works!"),
            ("nice", "nice"),
        ] {
            assert!(casual(text, rewritten).is_empty(), "{text} -> {rewritten}");
        }
    }

    #[test]
    fn casual_tone_ignores_apostrophes_on_the_same_words() {
        for (text, rewritten) in [
            ("dont worry", "don't worry"),
            ("he doesnt care", "he doesn't care"),
        ] {
            assert!(casual(text, rewritten).is_empty(), "{text} -> {rewritten}");
            assert!(!formal(text, rewritten).is_empty(), "{text} -> {rewritten}");
        }
        for (text, rewritten) in [
            ("im here", "i'm here"),
            ("thats fine", "that's fine"),
            ("i cant go", "i can't go"),
            ("youre right", "you're right"),
        ] {
            assert!(casual(text, rewritten).is_empty(), "{text} -> {rewritten}");
            assert!(formal(text, rewritten).is_empty(), "{text} -> {rewritten}");
        }
    }

    #[test]
    fn casual_tone_keeps_apostrophes_that_change_the_word() {
        let text = "he dont like it";
        let rewritten = "he doesn't like it";
        assert_eq!(casual(text, rewritten).len(), 1);
    }

    #[test]
    fn its_is_never_rewritten() {
        for rewritten in [
            "it is the best one",
            "it's the best one",
            "Its the best one",
        ] {
            assert!(
                casual("its the best one", rewritten).is_empty(),
                "{rewritten}"
            );
            assert!(
                formal("its the best one", rewritten).is_empty(),
                "{rewritten}"
            );
        }
    }

    #[test]
    fn an_initial_capital_is_kept() {
        let issues = formal("Dont do it", "Don't do it");
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].original, "Dont");
        assert_eq!(issues[0].replacements, vec!["Don't".to_string()]);
    }

    #[test]
    fn long_hunks_are_rejected() {
        assert!(casual("one two three four", "four three two one").is_empty());
        assert!(
            casual(
                "i bought a red car yesterday",
                "i purchased a crimson vehicle today"
            )
            .is_empty()
        );
    }

    #[test]
    fn curly_apostrophes_match_straight_ones() {
        let text = "I don\u{2019}t know";
        let rewritten = "I don't know";
        assert!(casual(text, rewritten).is_empty());
    }

    #[test]
    fn a_text_without_words_has_nothing_to_suggest() {
        assert!(casual("", "").is_empty());
        assert!(casual("...", "!!").is_empty());
        assert!(casual("123", "456").is_empty());
    }

    #[test]
    fn hunks_split_at_the_changed_words() {
        let old: Vec<String> = ["he", "dont", "like", "it"]
            .iter()
            .map(|w| w.to_string())
            .collect();
        let new: Vec<String> = ["he", "doesn't", "like", "it"]
            .iter()
            .map(|w| w.to_string())
            .collect();
        assert_eq!(
            hunks(&old, &new),
            vec![Hunk {
                i1: 1,
                i2: 2,
                j1: 1,
                j2: 2
            }]
        );
        let new: Vec<String> = ["he", "doesn't", "like", "it", "much"]
            .iter()
            .map(|w| w.to_string())
            .collect();
        assert_eq!(
            hunks(&old, &new),
            vec![
                Hunk {
                    i1: 1,
                    i2: 2,
                    j1: 1,
                    j2: 2
                },
                Hunk {
                    i1: 4,
                    i2: 4,
                    j1: 4,
                    j2: 5
                }
            ]
        );
    }

    #[test]
    fn long_lines_split_at_sentences_and_words() {
        assert_eq!(chunks("short line here"), vec!["short line here"]);
        let line = "this first sentence is right here. and this other one is also right here. and the very last one is too";
        assert_eq!(chunks(line).len(), 3);
        let words: Vec<String> = (0..45).map(|n| format!("word{n}")).collect();
        let line = words.join(" ");
        let split = chunks(&line);
        assert_eq!(split.len(), 2);
        assert_eq!(tokens(split[0]).len(), 40);
        assert_eq!(tokens(split[1]).len(), 5);
    }

    #[test]
    fn the_model_is_loaded_once_per_directory() {
        let Some(spec) = installed_gec() else {
            return;
        };
        let Some(first) = cached(&spec.dir) else {
            return;
        };
        let Some(second) = cached(&spec.dir) else {
            return;
        };
        assert!(
            Arc::ptr_eq(&first, &second),
            "a second lookup reuses the loaded sessions"
        );
    }

    #[test]
    fn installed_model_rewrites_and_only_suggests() {
        let Some(spec) = installed_gec() else {
            return;
        };
        {
            let Some(model) = cached(&spec.dir) else {
                return;
            };
            let mut model = model.lock().unwrap_or_else(|poison| poison.into_inner());
            let prefix = spec.prefix.as_str();
            assert_eq!(
                model.rewrite("he dont like it", prefix),
                Some("He doesn't like it.".to_string())
            );
            assert_eq!(
                model.rewrite("i was waiting you", prefix),
                Some("I was waiting for you".to_string())
            );
            assert_eq!(
                model.rewrite("he dont like it\n\n  i was waiting you  ", prefix),
                Some("He doesn't like it.\n\n  I was waiting for you  ".to_string())
            );
            assert_eq!(model.rewrite("", prefix).as_deref(), None);
            assert_eq!(model.rewrite("   ", prefix).as_deref(), None);
        }
        let issues = check(&spec, "he dont like it", Tone::Casual);
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].range, 3..7);
        assert_eq!(issues[0].original, "dont");
        assert_eq!(issues[0].replacements, vec!["doesn't".to_string()]);
        assert!(
            issues.iter().all(|issue| issue.suggested_only),
            "{issues:#?}"
        );
        assert!(
            issues.iter().all(|issue| issue.preselected().is_none()),
            "{issues:#?}"
        );
        let waiting = check(&spec, "i was waiting you", Tone::Casual);
        assert_eq!(waiting.len(), 1, "{waiting:#?}");
        assert_eq!(waiting[0].replacements, vec!["for ".to_string()]);
        assert!(check(&spec, "", Tone::Casual).is_empty());
    }
}
