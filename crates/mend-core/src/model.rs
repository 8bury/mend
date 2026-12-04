use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use harper_core::linting::LintKind;
use ort::session::Session;
use ort::session::SessionInputValue;
use ort::session::SessionOutputs;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{Shape, Tensor};
use serde::Deserialize;
use tokenizers::Tokenizer;

use crate::{Issue, Kind, Tone};

const ENCODER: &str = "encoder_model.onnx";
const DECODER: &str = "decoder_model.onnx";
const DECODER_PAST: &str = "decoder_with_past_model.onnx";
const CONFIG: &str = "mend_config.json";
const TOKENIZER: &str = "tokenizer.json";
pub(crate) const MODEL_ONNX: &str = "model.onnx";
pub(crate) const TOKENIZER_JSON: &str = TOKENIZER;
const MANIFEST: &str = "manifest.txt";
const ENV: &str = "MEND_MODEL_DIR";
const MESSAGE: &str = "Suggested by local grammar model.";
const RULE: &str = "Model";
const CANCELLED: &str = "Cancelled";
const RETRY: &str = "check your connection and try again";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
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
const MAX_OLD_WORDS: usize = 3;
const MAX_NEW_WORDS: usize = 4;
const GATE_LOGIT: &str = "needs_edit_logit";
const PRESENT: &str = "present";
const PAST: &str = "past_key_values";
const DEFAULT_GATE_THRESHOLD: f32 = 0.35;
const RELAXED_GATE_SHIFT: f32 = 0.15;
const CAREFUL_GATE_SHIFT: f32 = 0.30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sensitivity {
    Relaxed,
    #[default]
    Balanced,
    Careful,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModelKind {
    #[default]
    None,
    Seq2Seq,
    MaskedLm,
    LocalLlm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModelId {
    RulesOnly,
    MendV1Small,
    #[default]
    MendV1Base,
    GecT5Small,
    GecT5SmallFull,
    CoeditBase,
    CoeditLarge,
    DistilbertMlm,
    LocalLlm,
}

pub struct ModelFile {
    pub local: &'static str,
    pub url: &'static str,
}

pub struct ModelInfo {
    pub id: ModelId,
    pub kind: ModelKind,
    pub key: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub recommended: bool,
    pub has_gate: bool,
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
    pub kind: ModelKind,
    pub dir: PathBuf,
    pub prefix: String,
    pub sensitivity: Sensitivity,
    pub llm_url: String,
    pub llm_model: String,
}

impl ModelSpec {
    pub fn seq2seq(dir: PathBuf, prefix: impl Into<String>) -> Self {
        ModelSpec {
            kind: ModelKind::Seq2Seq,
            dir,
            prefix: prefix.into(),
            sensitivity: Sensitivity::Balanced,
            llm_url: String::new(),
            llm_model: String::new(),
        }
    }

    pub fn with_sensitivity(mut self, sensitivity: Sensitivity) -> Self {
        self.sensitivity = sensitivity;
        self
    }

    pub fn masked_lm(dir: PathBuf) -> Self {
        ModelSpec {
            kind: ModelKind::MaskedLm,
            dir,
            prefix: String::new(),
            sensitivity: Sensitivity::Balanced,
            llm_url: String::new(),
            llm_model: String::new(),
        }
    }

    pub fn local_llm(url: impl Into<String>, model_name: impl Into<String>) -> Self {
        ModelSpec {
            kind: ModelKind::LocalLlm,
            dir: PathBuf::new(),
            prefix: String::new(),
            sensitivity: Sensitivity::Balanced,
            llm_url: url.into(),
            llm_model: model_name.into(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ModelConfig {
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub gate_threshold: Option<f32>,
    #[serde(default)]
    pub use_kv_cache: Option<bool>,
}

pub fn load_config(dir: &Path) -> Option<ModelConfig> {
    let text = std::fs::read_to_string(dir.join(CONFIG)).ok()?;
    serde_json::from_str(&text).ok()
}

fn gate_threshold(config: Option<&ModelConfig>) -> f32 {
    config
        .and_then(|config| config.gate_threshold)
        .unwrap_or(DEFAULT_GATE_THRESHOLD)
        .clamp(0.0, 1.0)
}

fn effective_gate_threshold(base: f32, sensitivity: Sensitivity) -> f32 {
    match sensitivity {
        Sensitivity::Relaxed => (base + RELAXED_GATE_SHIFT).clamp(0.0, 0.95),
        Sensitivity::Balanced => base.clamp(0.0, 1.0),
        Sensitivity::Careful => (base - CAREFUL_GATE_SHIFT).clamp(0.05, 1.0),
    }
}

fn effective_prefix(config: Option<&ModelConfig>, prefix: &str) -> String {
    if !prefix.is_empty() {
        return prefix.to_string();
    }
    config
        .and_then(|config| config.prefix.as_deref())
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or_default()
        .to_string()
}

const RULES_ONLY: ModelInfo = ModelInfo {
    id: ModelId::RulesOnly,
    kind: ModelKind::None,
    key: "rules-only",
    name: "Rules only",
    subtitle: "Harper + Brazilian rules",
    recommended: false,
    has_gate: false,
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

const MEND_V1_SMALL: ModelInfo = ModelInfo {
    id: ModelId::MendV1Small,
    kind: ModelKind::Seq2Seq,
    key: "mend-v1-small",
    name: "Mend v1 small",
    subtitle: "Custom T5 small (INT8)",
    recommended: false,
    has_gate: true,
    wait_label: "~110 ms",
    wait_ms: 110,
    coverage_label: "Fast custom GEC",
    coverage_rank: 5,
    size_mb: 145,
    license: "Apache-2.0",
    prefix: "gec: ",
    dir_name: Some("mend-v1-small-int8"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/8bury/mend-v1-small-onnx-int8/resolve/main/encoder_model.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/8bury/mend-v1-small-onnx-int8/resolve/main/decoder_model.onnx",
        },
        ModelFile {
            local: DECODER_PAST,
            url: "https://huggingface.co/8bury/mend-v1-small-onnx-int8/resolve/main/decoder_with_past_model.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/8bury/mend-v1-small-onnx-int8/resolve/main/tokenizer.json",
        },
        ModelFile {
            local: CONFIG,
            url: "https://huggingface.co/8bury/mend-v1-small-onnx-int8/resolve/main/mend_config.json",
        },
    ],
};

const MEND_V1_BASE: ModelInfo = ModelInfo {
    id: ModelId::MendV1Base,
    kind: ModelKind::Seq2Seq,
    key: "mend-v1-base",
    name: "Mend v1 base",
    subtitle: "Custom Flan-T5 base (INT8)",
    recommended: true,
    has_gate: true,
    wait_label: "~160 ms",
    wait_ms: 160,
    coverage_label: "Best grammar + BR",
    coverage_rank: 6,
    size_mb: 409,
    license: "Apache-2.0",
    prefix: "Fix grammatical errors in this sentence: ",
    dir_name: Some("mend-v1-base-int8"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/8bury/mend-v1-base-onnx-int8/resolve/main/encoder_model.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/8bury/mend-v1-base-onnx-int8/resolve/main/decoder_model.onnx",
        },
        ModelFile {
            local: DECODER_PAST,
            url: "https://huggingface.co/8bury/mend-v1-base-onnx-int8/resolve/main/decoder_with_past_model.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/8bury/mend-v1-base-onnx-int8/resolve/main/tokenizer.json",
        },
        ModelFile {
            local: CONFIG,
            url: "https://huggingface.co/8bury/mend-v1-base-onnx-int8/resolve/main/mend_config.json",
        },
    ],
};

const GEC_T5_SMALL: ModelInfo = ModelInfo {
    id: ModelId::GecT5Small,
    kind: ModelKind::Seq2Seq,
    key: "gec-t5-small",
    name: "GEC-T5 small",
    subtitle: "Unbabel T5 small (INT8)",
    recommended: false,
    has_gate: false,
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
    kind: ModelKind::Seq2Seq,
    key: "gec-t5-small-fp32",
    name: "GEC-T5 small (full)",
    subtitle: "Unbabel T5 small (FP32)",
    recommended: false,
    has_gate: false,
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

const COEDIT_BASE: ModelInfo = ModelInfo {
    id: ModelId::CoeditBase,
    kind: ModelKind::Seq2Seq,
    key: "coedit-base",
    name: "CoEdIT base",
    subtitle: "Flan-T5 base (INT8)",
    recommended: false,
    has_gate: false,
    wait_label: "~150 ms",
    wait_ms: 150,
    coverage_label: "Grammar + nuance",
    coverage_rank: 5,
    size_mb: 263,
    license: "Apache-2.0",
    prefix: "Fix grammatical errors in this sentence: ",
    dir_name: Some("coedit-base-int8"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/rayliuca/coedit-flan-t5-base-onnx-quantized/resolve/main/encoder_model_quantized.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/rayliuca/coedit-flan-t5-base-onnx-quantized/resolve/main/decoder_model_quantized.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/rayliuca/coedit-flan-t5-base-onnx-quantized/resolve/main/tokenizer.json",
        },
    ],
};

const COEDIT_LARGE: ModelInfo = ModelInfo {
    id: ModelId::CoeditLarge,
    kind: ModelKind::Seq2Seq,
    key: "coedit-large",
    name: "CoEdIT large",
    subtitle: "Flan-T5 large (INT8)",
    recommended: false,
    has_gate: false,
    wait_label: "~450 ms",
    wait_ms: 450,
    coverage_label: "Deep grammar",
    coverage_rank: 6,
    size_mb: 783,
    license: "Apache-2.0",
    prefix: "Fix grammatical errors in this sentence: ",
    dir_name: Some("coedit-large-int8"),
    files: &[
        ModelFile {
            local: ENCODER,
            url: "https://huggingface.co/rayliuca/coedit-large-onnx-quantized/resolve/main/encoder_model_quantized.onnx",
        },
        ModelFile {
            local: DECODER,
            url: "https://huggingface.co/rayliuca/coedit-large-onnx-quantized/resolve/main/decoder_model_quantized.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/rayliuca/coedit-large-onnx-quantized/resolve/main/tokenizer.json",
        },
    ],
};

const DISTILBERT_MLM: ModelInfo = ModelInfo {
    id: ModelId::DistilbertMlm,
    kind: ModelKind::MaskedLm,
    key: "distilbert-mlm",
    name: "DistilBERT",
    subtitle: "Homophones (died/dyed)",
    recommended: false,
    has_gate: false,
    wait_label: "~25 ms",
    wait_ms: 25,
    coverage_label: "Wrong-word swaps",
    coverage_rank: 2,
    size_mb: 65,
    license: "Apache-2.0",
    prefix: "",
    dir_name: Some("distilbert-mlm-int8"),
    files: &[
        ModelFile {
            local: MODEL_ONNX,
            url: "https://huggingface.co/Xenova/distilbert-base-uncased/resolve/main/onnx/model_quantized.onnx",
        },
        ModelFile {
            local: TOKENIZER,
            url: "https://huggingface.co/Xenova/distilbert-base-uncased/resolve/main/tokenizer.json",
        },
    ],
};

const LOCAL_LLM: ModelInfo = ModelInfo {
    id: ModelId::LocalLlm,
    kind: ModelKind::LocalLlm,
    key: "local-llm",
    name: "Local LLM",
    subtitle: "Ollama or llama-server",
    recommended: false,
    has_gate: false,
    wait_label: "~500 ms",
    wait_ms: 500,
    coverage_label: "Full context + why",
    coverage_rank: 7,
    size_mb: 0,
    license: "Local",
    prefix: "",
    dir_name: None,
    files: &[],
};

impl ModelId {
    pub const ALL: [ModelId; 9] = [
        ModelId::RulesOnly,
        ModelId::DistilbertMlm,
        ModelId::MendV1Small,
        ModelId::MendV1Base,
        ModelId::GecT5Small,
        ModelId::GecT5SmallFull,
        ModelId::CoeditBase,
        ModelId::CoeditLarge,
        ModelId::LocalLlm,
    ];

    pub fn info(self) -> &'static ModelInfo {
        match self {
            ModelId::RulesOnly => &RULES_ONLY,
            ModelId::MendV1Small => &MEND_V1_SMALL,
            ModelId::MendV1Base => &MEND_V1_BASE,
            ModelId::GecT5Small => &GEC_T5_SMALL,
            ModelId::GecT5SmallFull => &GEC_T5_SMALL_FULL,
            ModelId::CoeditBase => &COEDIT_BASE,
            ModelId::CoeditLarge => &COEDIT_LARGE,
            ModelId::DistilbertMlm => &DISTILBERT_MLM,
            ModelId::LocalLlm => &LOCAL_LLM,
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
        let info = self.info();
        match info.dir_name {
            None => true,
            Some(_) => self
                .dir()
                .is_some_and(|dir| installed_files(&dir, info.files)),
        }
    }

    pub fn spec(self) -> Option<ModelSpec> {
        let info = self.info();
        match info.kind {
            ModelKind::None => None,
            ModelKind::Seq2Seq => Some(ModelSpec::seq2seq(self.dir()?, info.prefix)),
            ModelKind::MaskedLm => Some(ModelSpec::masked_lm(self.dir()?)),
            ModelKind::LocalLlm => Some(ModelSpec::local_llm(
                crate::llm::DEFAULT_URL,
                crate::llm::DEFAULT_MODEL,
            )),
        }
    }

    pub fn delete(self) -> Result<(), String> {
        let Some(dir) = self.dir() else {
            return Err(missing_dir(self));
        };
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .map_err(|error| format!("could not remove {}: {error}", dir.display()))?;
        }
        let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
        if cache.as_ref().is_some_and(|loaded| loaded.dir == dir) {
            *cache = None;
        }
        crate::mlm::evict(None);
        Ok(())
    }
}

fn missing_dir(id: ModelId) -> String {
    match id {
        ModelId::RulesOnly => "the rules-only model keeps no files on disk".to_string(),
        ModelId::LocalLlm => "the local LLM option keeps no model files on disk".to_string(),
        _ => format!(
            "could not find a data directory for {}; check that HOME is set",
            id.info().name
        ),
    }
}

fn network_error(file: &ModelFile, error: &dyn std::fmt::Display) -> String {
    format!("couldn't download {} ({RETRY}): {error}", file.local)
}

pub fn download<F>(id: ModelId, cancel: &AtomicBool, mut on_progress: F) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64),
{
    let Some(dir) = id.dir() else {
        return Err(missing_dir(id));
    };
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let mut sizes: Vec<(&'static str, u64)> = Vec::new();
    let mut parts: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(id.info().files.len());
    let total = u64::from(id.info().size_mb) * MEGABYTE;
    let staged = stage(
        id.info().files,
        total,
        &dir,
        cancel,
        &mut on_progress,
        &mut parts,
        &mut sizes,
    );
    if let Err(error) = staged {
        remove_staged(&dir);
        return Err(error);
    }
    for (part, final_path) in parts {
        if final_path.exists() {
            std::fs::remove_file(&final_path)
                .map_err(|error| format!("could not replace {}: {error}", final_path.display()))?;
        }
        if let Err(error) = std::fs::rename(&part, &final_path) {
            remove_staged(&dir);
            return Err(format!(
                "could not finish {}: {error}",
                final_path.display()
            ));
        }
    }
    save_manifest(&dir, &sizes)?;
    Ok(dir)
}

fn stage<F>(
    files: &[ModelFile],
    total: u64,
    dir: &Path,
    cancel: &AtomicBool,
    on_progress: &mut F,
    parts: &mut Vec<(PathBuf, PathBuf)>,
    sizes: &mut Vec<(&'static str, u64)>,
) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    let mut done = 0u64;
    let mut total = total;
    on_progress(done, total);
    for file in files {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        let staged = dir.join(format!("{}.part", file.local));
        parts.push((staged.clone(), dir.join(file.local)));
        let response = ureq::get(file.url)
            .config()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(READ_TIMEOUT))
            .build()
            .call()
            .map_err(|error| network_error(file, &error))?;
        let expected = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if expected > 0 {
            total = total.max(done + expected);
        }
        let mut writer = std::fs::File::create(&staged)
            .map_err(|error| format!("could not write {}: {error}", staged.display()))?;
        let mut reader = response.into_body().into_reader();
        let mut buffer = vec![0u8; CHUNK_BYTES];
        let mut written = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_string());
            }
            let read = reader
                .read(&mut buffer)
                .map_err(|error| network_error(file, &error))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buffer[..read])
                .map_err(|error| format!("could not write {}: {error}", staged.display()))?;
            written += read as u64;
            done += read as u64;
            on_progress(done, total.max(done));
        }
        if expected > 0 && written != expected {
            return Err(format!(
                "couldn't download {}; the transfer stopped at {written} of {expected} bytes ({RETRY})",
                file.local
            ));
        }
        if written == 0 {
            return Err(format!(
                "couldn't download {}; the server sent no bytes ({RETRY})",
                file.local
            ));
        }
        sizes.push((file.local, written));
    }
    Ok(())
}

fn remove_staged(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "part")
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn manifest_path(dir: &Path) -> PathBuf {
    dir.join(MANIFEST)
}

fn save_manifest(dir: &Path, sizes: &[(&'static str, u64)]) -> Result<(), String> {
    let mut text = String::new();
    for (name, bytes) in sizes {
        text.push_str(&format!("{name} {bytes}\n"));
    }
    let final_path = manifest_path(dir);
    let staged = dir.join(format!("{MANIFEST}.part"));
    let written = std::fs::File::create(&staged).and_then(|mut file| {
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
    });
    if let Err(error) = written {
        let _ = std::fs::remove_file(&staged);
        return Err(format!(
            "could not record the download in {}: {error}",
            dir.display()
        ));
    }
    if let Err(error) = std::fs::rename(&staged, &final_path) {
        let _ = std::fs::remove_file(&staged);
        return Err(format!(
            "could not record the download in {}: {error}",
            dir.display()
        ));
    }
    Ok(())
}

fn recorded_sizes(dir: &Path, expected: &[&str]) -> Option<Vec<(String, u64)>> {
    let text = std::fs::read_to_string(manifest_path(dir)).ok()?;
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let name = parts.next()?;
        let bytes = parts.next()?.parse::<u64>().ok()?;
        out.push((name.to_string(), bytes));
    }
    let complete = expected
        .iter()
        .all(|name| out.iter().any(|(recorded, _)| recorded == name));
    complete.then_some(out)
}

fn file_size(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then_some(meta.len())
}

fn file_stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.len(), meta.modified().ok()?))
}

fn fingerprint(dir: &Path) -> Fingerprint {
    Fingerprint {
        dir: dir.to_path_buf(),
        files: [ENCODER, DECODER, DECODER_PAST, TOKENIZER, CONFIG]
            .iter()
            .map(|name| file_stamp(&dir.join(name)))
            .collect(),
    }
}

fn remembered(at: &Fingerprint) -> Option<String> {
    let failures = FAILURE.lock().unwrap_or_else(|poison| poison.into_inner());
    failures
        .iter()
        .find(|failure| failure.at == *at)
        .map(|failure| failure.message.clone())
}

fn remember(at: Fingerprint, message: &str) {
    let mut failures = FAILURE.lock().unwrap_or_else(|poison| poison.into_inner());
    failures.retain(|failure| failure.at.dir != at.dir);
    failures.push(Failure {
        at,
        message: message.to_string(),
    });
}

fn forget(dir: &Path) {
    let mut failures = FAILURE.lock().unwrap_or_else(|poison| poison.into_inner());
    failures.retain(|failure| failure.at.dir != dir);
}

struct Cached {
    dir: PathBuf,
    model: Arc<Mutex<GecModel>>,
}

#[derive(Clone, PartialEq, Eq)]
struct Fingerprint {
    dir: PathBuf,
    files: Vec<Option<(u64, SystemTime)>>,
}

struct Failure {
    at: Fingerprint,
    message: String,
}

static CACHE: LazyLock<Mutex<Option<Cached>>> = LazyLock::new(|| Mutex::new(None));

static FAILURE: LazyLock<Mutex<Vec<Failure>>> = LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
static ATTEMPTS: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(|| Mutex::new(Vec::new()));

static ENVIRONMENT: LazyLock<Option<ort::environment::Environment>> =
    LazyLock::new(|| ort::init().with_name("mend").build().ok());

static LOAD_ERROR: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

#[cfg(test)]
fn installed(dir: &Path) -> bool {
    installed_names(dir, &[ENCODER, DECODER, TOKENIZER])
}

fn installed_files(dir: &Path, files: &[ModelFile]) -> bool {
    let names: Vec<&str> = files.iter().map(|file| file.local).collect();
    installed_names(dir, &names)
}

fn installed_names(dir: &Path, names: &[&str]) -> bool {
    let present = names
        .iter()
        .all(|name| file_size(&dir.join(name)).is_some_and(|bytes| bytes > 0));
    if !present {
        return false;
    }
    match recorded_sizes(dir, names) {
        None => true,
        Some(sizes) => sizes
            .iter()
            .all(|(name, bytes)| file_size(&dir.join(name)) == Some(*bytes)),
    }
}

pub fn load_error() -> Option<String> {
    LOAD_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

pub(crate) fn note_load_error(message: Option<String>) {
    *LOAD_ERROR
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = message;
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
    crate::mlm::evict(keep);
}

pub fn check(spec: &ModelSpec, text: &str, tone: Tone) -> Vec<Issue> {
    check_with_context(spec, text, tone, &HashSet::new())
}

pub fn check_with_context(
    spec: &ModelSpec,
    text: &str,
    tone: Tone,
    accepted: &HashSet<String>,
) -> Vec<Issue> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let mut issues = match spec.kind {
        ModelKind::None => Vec::new(),
        ModelKind::Seq2Seq => check_seq2seq(spec, text, tone),
        ModelKind::MaskedLm => crate::mlm::check(&spec.dir, text),
        ModelKind::LocalLlm => {
            crate::llm::check(&spec.llm_url, &spec.llm_model, text, tone, accepted)
        }
    };
    if spec.kind == ModelKind::Seq2Seq
        && ModelId::DistilbertMlm.is_installed()
        && let Some(mlm_dir) = ModelId::DistilbertMlm.dir()
    {
        for extra in crate::mlm::check(&mlm_dir, text) {
            let overlaps = issues.iter().any(|existing| {
                extra.range.start < existing.range.end && existing.range.start < extra.range.end
            });
            if !overlaps {
                issues.push(extra);
            }
        }
        issues.sort_by_key(|issue| issue.range.start);
    }
    issues
        .into_iter()
        .filter(|issue| !touches_accepted_word(issue, accepted))
        .collect()
}

fn touches_accepted_word(issue: &Issue, accepted: &HashSet<String>) -> bool {
    let trimmed = issue.original.trim().to_lowercase();
    if accepted.contains(&trimmed) {
        return true;
    }
    let replacement_words: HashSet<String> = issue
        .replacements
        .first()
        .map(|text| {
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    issue
        .original
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .any(|word| accepted.contains(&word) && !replacement_words.contains(&word))
}

fn check_seq2seq(spec: &ModelSpec, text: &str, tone: Tone) -> Vec<Issue> {
    let Ok(model) = cached(&spec.dir) else {
        return Vec::new();
    };
    let mut model = model.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(rewritten) = model.rewrite_with_sensitivity(text, &spec.prefix, spec.sensitivity)
    else {
        return Vec::new();
    };
    if rewritten == text {
        return Vec::new();
    }
    suggest(text, &rewritten, tone)
}

fn cached(dir: &Path) -> Result<Arc<Mutex<GecModel>>, String> {
    let mut cache = CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(loaded) = cache.as_ref()
        && loaded.dir == dir
    {
        return Ok(loaded.model.clone());
    }
    let at = fingerprint(dir);
    if let Some(message) = remembered(&at) {
        note_load_error(Some(message.clone()));
        return Err(message);
    }
    #[cfg(test)]
    ATTEMPTS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .push(dir.to_path_buf());
    match GecModel::load(dir) {
        Ok(model) => {
            let model = Arc::new(Mutex::new(model));
            *cache = Some(Cached {
                dir: dir.to_path_buf(),
                model: model.clone(),
            });
            forget(dir);
            note_load_error(None);
            Ok(model)
        }
        Err(message) => {
            let message = format!(
                "the grammar model in {} is unavailable: {message}",
                dir.display()
            );
            *cache = None;
            note_load_error(Some(message.clone()));
            remember(at, &message);
            Err(message)
        }
    }
}

pub struct GecModel {
    encoder: Session,
    decoder: Session,
    decoder_with_past: Option<Session>,
    tokenizer: Tokenizer,
    config: Option<ModelConfig>,
    gate_threshold: f32,
}

impl GecModel {
    fn load(dir: &Path) -> Result<GecModel, String> {
        let missing: Vec<&str> = [ENCODER, DECODER, TOKENIZER]
            .into_iter()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        if !missing.is_empty() {
            return Err(format!("{} could not be found", missing.join(", ")));
        }
        let environment = ENVIRONMENT
            .as_ref()
            .ok_or_else(|| "the ONNX runtime could not start".to_string())?;
        let encoder = session(environment, &dir.join(ENCODER))?;
        let decoder = session(environment, &dir.join(DECODER))?;
        let config = load_config(dir);
        let decoder_with_past = match config.as_ref().and_then(|config| config.use_kv_cache) {
            Some(false) => None,
            _ => dir
                .join(DECODER_PAST)
                .is_file()
                .then(|| session(environment, &dir.join(DECODER_PAST)).ok())
                .flatten(),
        };
        let gate_threshold = gate_threshold(config.as_ref());
        let mut tokenizer = Tokenizer::from_file(dir.join(TOKENIZER))
            .map_err(|error| format!("{TOKENIZER} could not be read: {error}"))?;
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(None)
            .map_err(|error| format!("{TOKENIZER} could not be prepared: {error}"))?;
        Ok(GecModel {
            encoder,
            decoder,
            decoder_with_past,
            tokenizer,
            config,
            gate_threshold,
        })
    }

    pub fn rewrite(&mut self, text: &str, prefix: &str) -> Option<String> {
        self.rewrite_with_sensitivity(text, prefix, Sensitivity::Balanced)
    }

    pub fn rewrite_with_sensitivity(
        &mut self,
        text: &str,
        prefix: &str,
        sensitivity: Sensitivity,
    ) -> Option<String> {
        if text.trim().is_empty() {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for range in prose_ranges(text) {
            out.push_str(&text[at..range.start]);
            out.push_str(&self.rewrite_prose(&text[range.clone()], prefix, sensitivity));
            at = range.end;
        }
        out.push_str(&text[at..]);
        Some(out)
    }

    fn rewrite_prose(&mut self, prose: &str, prefix: &str, sensitivity: Sensitivity) -> String {
        if prose.trim().is_empty() {
            return prose.to_string();
        }
        let lead = prose.len() - prose.trim_start().len();
        let trail = prose.len() - prose.trim_end().len();
        let body: Vec<String> = chunks(prose.trim())
            .iter()
            .map(|chunk| self.rewrite_chunk(chunk, prefix, sensitivity))
            .collect();
        format!(
            "{}{}{}",
            &prose[..lead],
            body.join(" "),
            &prose[prose.len() - trail..]
        )
    }

    fn rewrite_chunk(&mut self, chunk: &str, prefix: &str, sensitivity: Sensitivity) -> String {
        let prefix = effective_prefix(self.config.as_ref(), prefix);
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
        let threshold = effective_gate_threshold(self.gate_threshold, sensitivity);
        let (hidden_width, hidden) = {
            let outputs = match self.encoder.run(ort::inputs![
                "input_ids" => ids_tensor.upcast(),
                "attention_mask" => mask_tensor.upcast(),
            ]) {
                Ok(outputs) => outputs,
                Err(_) => return chunk.to_string(),
            };
            let skip = tensor(&outputs, GATE_LOGIT)
                .and_then(|(_, logits)| logits.first())
                .is_some_and(|logit| should_skip_decode(*logit, threshold));
            if skip {
                return chunk.to_string();
            }
            match tensor(&outputs, "last_hidden_state") {
                Some((shape, hidden)) => {
                    let Some(width) = shape.get(2).and_then(|dim| usize::try_from(*dim).ok())
                    else {
                        return chunk.to_string();
                    };
                    (width, hidden.to_vec())
                }
                None => return chunk.to_string(),
            }
        };
        let max_new = ((seq as f32 * 1.6) as usize + 8).clamp(MIN_NEW_TOKENS, MAX_NEW_TOKENS);
        let decoded = self.decode(&hidden, hidden_width, seq, max_new);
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

    fn decode(
        &mut self,
        hidden: &[f32],
        hidden_width: usize,
        seq: usize,
        max_new: usize,
    ) -> Vec<i64> {
        if self.decoder_with_past.is_some()
            && let Some(decoded) = self.decode_cached(hidden, hidden_width, seq, max_new)
        {
            return decoded;
        }
        let mut decoded: Vec<i64> = vec![START];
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
                Tensor::from_array((vec![1i64, seq as i64, hidden_width as i64], hidden.to_vec()))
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
            let Some(next) = next_token(&outputs, decoded.len()) else {
                break;
            };
            if next == EOS {
                break;
            }
            decoded.push(next);
        }
        decoded
    }

    fn decode_cached(
        &mut self,
        hidden: &[f32],
        hidden_width: usize,
        seq: usize,
        max_new: usize,
    ) -> Option<Vec<i64>> {
        let mut decoded: Vec<i64> = vec![START];
        let mut cache: CacheMap = CacheMap::new();
        let (next, present) = {
            let mask = Tensor::from_array((vec![1i64, seq as i64], vec![1i64; seq])).ok()?;
            let start = Tensor::from_array((vec![1i64, 1i64], vec![START])).ok()?;
            let states =
                Tensor::from_array((vec![1i64, seq as i64, hidden_width as i64], hidden.to_vec()))
                    .ok()?;
            let outputs = self
                .decoder
                .run(ort::inputs![
                    "encoder_attention_mask" => mask.upcast(),
                    "input_ids" => start.upcast(),
                    "encoder_hidden_states" => states.upcast(),
                ])
                .ok()?;
            let next = next_token(&outputs, 1)?;
            let layers = cache_layers(outputs.keys());
            if layers == 0 {
                return None;
            }
            let mut present: Vec<(CacheTensor, CacheData)> = Vec::new();
            for layer in 0..layers {
                for part in CachePart::ALL {
                    let tensor = CacheTensor { layer, part };
                    if let Some(data) = cache_data(&outputs, &tensor.present()) {
                        present.push((tensor, data));
                    }
                }
            }
            (next, present)
        };
        if next == EOS {
            return Some(decoded);
        }
        decoded.push(next);
        for (tensor, data) in present {
            cache.insert(tensor.past(), data);
        }
        let names: Vec<String> = self
            .decoder_with_past
            .as_ref()?
            .inputs()
            .iter()
            .map(|input| input.name().to_string())
            .collect();
        for _ in 1..max_new {
            let last = *decoded.last()?;
            let (next, updated) = {
                let inputs = cached_inputs(&names, last, seq, hidden, hidden_width, &cache)?;
                let outputs = self.decoder_with_past.as_mut()?.run(inputs).ok()?;
                let next = next_token(&outputs, 1)?;
                let updated: Vec<(String, CacheData)> = cache
                    .keys()
                    .filter_map(|name| {
                        let tensor = cache_tensor(PAST, name)?;
                        Some((name.clone(), cache_data(&outputs, &tensor.present())?))
                    })
                    .collect();
                (next, updated)
            };
            cache.extend(updated);
            if next == EOS {
                return Some(decoded);
            }
            decoded.push(next);
        }
        Some(decoded)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CachePart {
    DecoderKey,
    DecoderValue,
    EncoderKey,
    EncoderValue,
}

impl CachePart {
    const ALL: [CachePart; 4] = [
        CachePart::DecoderKey,
        CachePart::DecoderValue,
        CachePart::EncoderKey,
        CachePart::EncoderValue,
    ];

    fn name(self) -> &'static str {
        match self {
            CachePart::DecoderKey => "decoder.key",
            CachePart::DecoderValue => "decoder.value",
            CachePart::EncoderKey => "encoder.key",
            CachePart::EncoderValue => "encoder.value",
        }
    }

    fn parse(name: &str) -> Option<CachePart> {
        Self::ALL.into_iter().find(|part| part.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheTensor {
    layer: usize,
    part: CachePart,
}

impl CacheTensor {
    fn present(self) -> String {
        format!("{PRESENT}.{}.{}", self.layer, self.part.name())
    }

    fn past(self) -> String {
        format!("{PAST}.{}.{}", self.layer, self.part.name())
    }
}

type CacheData = (Vec<i64>, Vec<f32>);

type CacheMap = HashMap<String, CacheData>;

fn cache_tensor(root: &str, name: &str) -> Option<CacheTensor> {
    let rest = name.strip_prefix(root)?.strip_prefix('.')?;
    let (layer, part) = rest.split_once('.')?;
    Some(CacheTensor {
        layer: layer.parse().ok()?,
        part: CachePart::parse(part)?,
    })
}

fn cache_layers<'a>(names: impl IntoIterator<Item = &'a str>) -> usize {
    names
        .into_iter()
        .filter_map(|name| cache_tensor(PRESENT, name))
        .map(|tensor| tensor.layer + 1)
        .max()
        .unwrap_or(0)
}

fn sigmoid(logit: f32) -> f32 {
    1.0 / (1.0 + (-logit).exp())
}

fn should_skip_decode(logit: f32, threshold: f32) -> bool {
    sigmoid(logit) < threshold
}

fn next_token(outputs: &SessionOutputs, rows: usize) -> Option<i64> {
    let (shape, logits) = tensor(outputs, "logits")?;
    let width = shape.get(2).and_then(|dim| usize::try_from(*dim).ok())?;
    let offset = rows.checked_sub(1)?.checked_mul(width)?;
    let next = logits.get(offset..offset + width).and_then(argmax)?;
    Some(next as i64)
}

fn cache_data(outputs: &SessionOutputs, name: &str) -> Option<CacheData> {
    let (shape, data) = tensor(outputs, name)?;
    Some((shape.to_vec(), data.to_vec()))
}

fn cached_inputs(
    names: &[String],
    last: i64,
    seq: usize,
    hidden: &[f32],
    hidden_width: usize,
    cache: &CacheMap,
) -> Option<Vec<(String, SessionInputValue<'static>)>> {
    let mut inputs = Vec::with_capacity(names.len());
    for name in names {
        let value = match name.as_str() {
            "input_ids" => Tensor::from_array((vec![1i64, 1i64], vec![last]))
                .ok()?
                .upcast(),
            "encoder_attention_mask" => {
                Tensor::from_array((vec![1i64, seq as i64], vec![1i64; seq]))
                    .ok()?
                    .upcast()
            }
            "encoder_hidden_states" => {
                Tensor::from_array((vec![1i64, seq as i64, hidden_width as i64], hidden.to_vec()))
                    .ok()?
                    .upcast()
            }
            other => {
                let (shape, data) = cache.get(other)?;
                Tensor::from_array((shape.clone(), data.clone()))
                    .ok()?
                    .upcast()
            }
        };
        inputs.push((name.clone(), SessionInputValue::from(value)));
    }
    Some(inputs)
}

fn tensor<'a, 'r>(outputs: &'a SessionOutputs<'r>, name: &str) -> Option<(&'a Shape, &'a [f32])> {
    outputs.get(name)?.try_extract_tensor::<f32>().ok()
}

pub(crate) fn open_session(path: &Path) -> Result<Session, String> {
    let environment = ENVIRONMENT
        .as_ref()
        .ok_or_else(|| "the ONNX runtime could not start".to_string())?;
    session(environment, path)
}

fn session(environment: &ort::environment::Environment, path: &Path) -> Result<Session, String> {
    let builder = Session::builder(environment).map_err(|error| error.to_string())?;
    let builder = builder
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|error| error.to_string())?;
    let mut builder = builder
        .with_intra_threads(THREADS)
        .map_err(|error| error.to_string())?;
    builder.commit_from_file(path).map_err(|error| {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("the model file");
        format!("{name} could not be loaded: {error}")
    })
}

fn prose_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut fence: Option<(u8, usize)> = None;
    for line in text.split('\n') {
        let start = at;
        at += line.len() + 1;
        let trimmed = line.trim_start();
        match fence {
            Some((marker, size)) => {
                if closes_fence(trimmed, marker, size) {
                    fence = None;
                }
            }
            None => match opens_fence(trimmed) {
                Some(open) => fence = Some(open),
                None => prose_in_line(line, start, &mut out),
            },
        }
    }
    out
}

fn opens_fence(line: &str) -> Option<(u8, usize)> {
    let marker = match line.as_bytes().first()? {
        marker @ (b'`' | b'~') => *marker,
        _ => return None,
    };
    let size = run_length(line.as_bytes(), 0, marker);
    (size >= 3).then_some((marker, size))
}

fn closes_fence(line: &str, marker: u8, size: usize) -> bool {
    let bytes = line.as_bytes();
    let run = run_length(bytes, 0, marker);
    run >= size && bytes[run..].iter().all(u8::is_ascii_whitespace)
}

fn run_length(bytes: &[u8], from: usize, marker: u8) -> usize {
    let mut end = from;
    while end < bytes.len() && bytes[end] == marker {
        end += 1;
    }
    end - from
}

fn prose_in_line(line: &str, offset: usize, out: &mut Vec<Range<usize>>) {
    let bytes = line.as_bytes();
    let mut at = 0;
    let mut prose = 0;
    while at < bytes.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let size = run_length(bytes, at, b'`');
        push_prose(out, line, offset, prose, at);
        let Some(closed) = closes_code(bytes, at + size, size) else {
            return;
        };
        prose = closed;
        at = closed;
    }
    push_prose(out, line, offset, prose, line.len());
}

fn closes_code(bytes: &[u8], from: usize, size: usize) -> Option<usize> {
    let mut at = from;
    while at < bytes.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let run = run_length(bytes, at, b'`');
        if run == size {
            return Some(at + run);
        }
        at += run;
    }
    None
}

fn push_prose(out: &mut Vec<Range<usize>>, line: &str, offset: usize, start: usize, end: usize) {
    if start >= end || line[start..end].trim().is_empty() {
        return;
    }
    out.push(offset + start..offset + end);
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
            rule: RULE.to_string(),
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
    if before == ["is", "that"] && after == ["it's"] {
        return false;
    }
    for word in after {
        if !is_function_word(word)
            && !before.iter().any(|old| {
                inflect(old, word)
                    || crate::mlm::are_confused(old, word)
                    || is_false_cognate(old, word)
            })
        {
            return false;
        }
    }
    for word in before {
        if !is_function_word(word)
            && !after.iter().any(|new| {
                inflect(word, new)
                    || crate::mlm::are_confused(word, new)
                    || is_false_cognate(word, new)
            })
        {
            return false;
        }
    }
    true
}

fn is_false_cognate(a: &str, b: &str) -> bool {
    FALSE_COGNATES.iter().any(|(x, y)| *x == a && *y == b)
}

const FALSE_COGNATES: [(&str, &str); 20] = [
    ("pretend", "intend"),
    ("pretended", "intended"),
    ("pretending", "intending"),
    ("assist", "attend"),
    ("assisted", "attended"),
    ("assisted", "watched"),
    ("assisting", "attending"),
    ("sensible", "sensitive"),
    ("resume", "summarize"),
    ("resumed", "summarized"),
    ("fabric", "factory"),
    ("library", "bookstore"),
    ("make", "ask"),
    ("made", "asked"),
    ("making", "asking"),
    ("many", "much"),
    ("much", "many"),
    ("few", "little"),
    ("precede", "proceed"),
    ("weight", "wait"),
];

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

const FUNCTION_WORDS: [&str; 51] = [
    "in", "on", "at", "to", "for", "of", "about", "with", "into", "from", "by", "is", "are", "was",
    "were", "am", "be", "been", "being", "have", "has", "had", "do", "does", "did", "don't",
    "doesn't", "didn't", "dont", "doesnt", "didnt", "it", "it's", "he", "she", "they", "we", "i",
    "you", "this", "that", "there", "much", "many", "a", "lot", "i've", "i'm", "'ve", "'s", "old",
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

    fn scratch(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("mend-model-{}-{id}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn prose_of(text: &str) -> Vec<&str> {
        prose_ranges(text)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    fn attempts(dir: &Path) -> usize {
        ATTEMPTS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .filter(|attempted| attempted.as_path() == dir)
            .count()
    }

    fn write_model_files(dir: &Path, bytes: usize) {
        std::fs::create_dir_all(dir).expect("a scratch directory");
        for name in [ENCODER, DECODER, TOKENIZER] {
            std::fs::write(dir.join(name), vec![7u8; bytes]).expect("a model file");
        }
    }

    #[test]
    fn the_catalog_covers_every_id_once() {
        assert_eq!(ModelId::ALL.len(), 9);
        for id in ModelId::ALL {
            assert_eq!(id.info().id, id);
            assert_eq!(
                id,
                ModelId::parse(id.info().key).expect("every key parses back")
            );
            assert_eq!(ModelId::parse(&id.info().key.to_uppercase()), Some(id));
            let no_local_files = matches!(id, ModelId::RulesOnly | ModelId::LocalLlm);
            assert_eq!(id.info().files.is_empty(), no_local_files);
            assert_eq!(id.info().dir_name.is_none(), no_local_files);
        }
        assert_eq!(ModelId::default(), ModelId::MendV1Base);
        assert!(
            ModelId::ALL
                .iter()
                .filter(|id| id.info().recommended)
                .count()
                == 1
        );
        assert!(ModelId::MendV1Base.info().recommended);
        assert!(ModelId::MendV1Base.info().has_gate);
        assert!(ModelId::MendV1Small.info().has_gate);
        assert!(!ModelId::GecT5Small.info().has_gate);
        assert_eq!(ModelId::parse("off"), Some(ModelId::RulesOnly));
        assert_eq!(ModelId::parse(" none "), Some(ModelId::RulesOnly));
        assert_eq!(
            ModelId::parse("gec-t5-small-fp32"),
            Some(ModelId::GecT5SmallFull)
        );
        assert_eq!(ModelId::parse("mend-v1-base"), Some(ModelId::MendV1Base));
        assert_eq!(ModelId::parse("mend-v1-small"), Some(ModelId::MendV1Small));
        assert_eq!(ModelId::parse("gpt"), None);
        assert_eq!(ModelId::GecT5Small.info().name, "GEC-T5 small");
        assert_eq!(ModelId::GecT5SmallFull.info().name, "GEC-T5 small (full)");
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
        let Ok(first) = cached(&spec.dir) else {
            return;
        };
        let Ok(second) = cached(&spec.dir) else {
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
            let Ok(model) = cached(&spec.dir) else {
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

    #[test]
    fn fenced_code_is_never_prose() {
        let text =
            "Here is the snippet:\n\n```js\n// he dont like it\n```\n\nAnd he dont like it here.";
        assert_eq!(
            prose_of(text),
            vec!["Here is the snippet:", "And he dont like it here."]
        );
        let tilde = "~~~\nhe dont like it\n~~~\nhe dont like it";
        assert_eq!(prose_of(tilde), vec!["he dont like it"]);
        let unterminated = "```\nhe dont like it";
        assert!(
            prose_of(unterminated).is_empty(),
            "an unclosed fence stays code"
        );
    }

    #[test]
    fn inline_code_is_never_prose() {
        let text = "run `mend check --all` and he dont like it";
        let code = text.find('`').expect("a code span");
        let end = code + "`mend check --all`".len();
        let ranges = prose_ranges(text);
        assert!(
            ranges
                .iter()
                .all(|range| range.end <= code || range.start >= end),
            "{ranges:?}"
        );
        assert_eq!(prose_of(text), vec!["run ", " and he dont like it"]);
        assert_eq!(
            prose_of("two `a` spans `b` here"),
            vec!["two ", " spans ", " here"]
        );
        assert_eq!(prose_of("an unclosed `span"), vec!["an unclosed "]);
    }

    #[test]
    fn the_model_leaves_code_alone() {
        let Some(spec) = installed_gec() else {
            return;
        };
        let text = "```js\n// he dont like it\n```\n\nAnd he dont like it here.";
        let after_fence = text.find("```\n\n").expect("the closing fence") + "```\n\n".len();
        let issues = check(&spec, text, Tone::Casual);
        assert!(
            issues.iter().all(|issue| issue.range.start >= after_fence),
            "a suggestion inside the fence would rewrite source code: {issues:#?}"
        );
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].original, "dont");
    }

    #[test]
    fn a_truncated_model_file_is_not_installed() {
        let dir = scratch("truncated");
        write_model_files(&dir, 16);
        assert!(
            installed(&dir),
            "files without a manifest come from an older download"
        );
        save_manifest(&dir, &[(ENCODER, 16), (DECODER, 16), (TOKENIZER, 16)]).expect("a manifest");
        assert!(installed(&dir));
        std::fs::write(dir.join(ENCODER), vec![7u8; 5]).expect("a short file");
        assert!(
            !installed(&dir),
            "a short file is a failed download, not an install"
        );
        std::fs::remove_file(dir.join(DECODER)).expect("a missing file");
        assert!(!installed(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_model_files_are_not_installed() {
        let dir = scratch("empty");
        write_model_files(&dir, 0);
        assert!(
            !installed(&dir),
            "a file the download left empty is not an install"
        );
        save_manifest(&dir, &[(ENCODER, 0), (DECODER, 0), (TOKENIZER, 0)]).expect("a manifest");
        assert!(
            !installed(&dir),
            "a recorded zero is still a failed download"
        );
        write_model_files(&dir, 16);
        save_manifest(&dir, &[(ENCODER, 16), (DECODER, 16), (TOKENIZER, 16)]).expect("a manifest");
        assert!(installed(&dir));
        std::fs::remove_file(dir.join(TOKENIZER)).expect("a missing file");
        std::fs::create_dir(dir.join(TOKENIZER)).expect("a directory in its place");
        assert!(
            !installed(&dir),
            "a directory named like a model file is not a file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_that_names_only_some_files_is_not_trusted() {
        let dir = scratch("partial-manifest");
        write_model_files(&dir, 16);
        save_manifest(&dir, &[(ENCODER, 16), (DECODER, 16)]).expect("a partial manifest");
        assert_eq!(
            recorded_sizes(&dir, &[ENCODER, DECODER, TOKENIZER]),
            None,
            "the sizes of a partial manifest are not read"
        );
        std::fs::write(dir.join(TOKENIZER), vec![7u8; 5]).expect("a short file");
        assert!(
            installed(&dir),
            "a partial manifest cannot judge the file it does not name"
        );
        save_manifest(&dir, &[(ENCODER, 16), (DECODER, 16), (TOKENIZER, 16)])
            .expect("a complete manifest");
        assert!(
            !installed(&dir),
            "a complete manifest catches the short file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_manifest_is_written_in_one_step() {
        let dir = scratch("manifest");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        save_manifest(&dir, &[(ENCODER, 10), (DECODER, 20), (TOKENIZER, 30)]).expect("a manifest");
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("reads the scratch directory")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec![MANIFEST.to_string()], "{names:?}");
        assert_eq!(
            recorded_sizes(&dir, &[ENCODER, DECODER, TOKENIZER]),
            Some(vec![
                (ENCODER.to_string(), 10),
                (DECODER.to_string(), 20),
                (TOKENIZER.to_string(), 30),
            ])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancelled_download_never_connects() {
        let dir = scratch("cancel");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let files = [ModelFile {
            local: "probe.bin",
            url: "http://127.0.0.1:9/probe.bin",
        }];
        let cancel = AtomicBool::new(true);
        let mut parts: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut sizes: Vec<(&'static str, u64)> = Vec::new();
        let mut progress = |_: u64, _: u64| {};
        let error = stage(
            &files,
            0,
            &dir,
            &cancel,
            &mut progress,
            &mut parts,
            &mut sizes,
        );
        assert_eq!(error.unwrap_err(), CANCELLED);
        assert!(
            !dir.join("probe.bin.part").exists(),
            "nothing is written when the flag is up"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_download_names_the_file_without_the_url() {
        let message = network_error(&GEC_T5_SMALL.files[0], &"http status: 403");
        assert!(message.contains("encoder_model.onnx"), "{message}");
        assert!(message.contains(RETRY), "{message}");
        assert!(!message.contains("https"), "{message}");
        assert!(!message.contains("huggingface"), "{message}");
    }

    #[test]
    fn a_model_without_a_data_directory_says_so() {
        let message = missing_dir(ModelId::GecT5Small);
        assert!(message.contains("data directory"), "{message}");
        assert!(message.contains("GEC-T5 small"), "{message}");
        assert!(missing_dir(ModelId::RulesOnly).contains("rules-only"));
    }

    #[test]
    fn a_model_that_cannot_load_reports_why() {
        let dir = scratch("broken");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        std::fs::write(dir.join(TOKENIZER), b"not a tokenizer").expect("a tokenizer file");
        let error = cached(&dir).err().expect("the failure reaches the caller");
        assert!(error.contains("encoder_model.onnx"), "{error}");
        assert!(error.contains("could not be found"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_load_is_remembered_until_the_files_change() {
        let dir = scratch("failed-once");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        std::fs::write(dir.join(TOKENIZER), b"not a tokenizer").expect("a tokenizer file");
        let first = cached(&dir).err().expect("the failure reaches the caller");
        assert!(first.contains("encoder_model.onnx"), "{first}");
        assert_eq!(attempts(&dir), 1);
        let second = cached(&dir).err().expect("the failure is remembered");
        assert_eq!(second, first);
        assert_eq!(
            attempts(&dir),
            1,
            "a broken model is not parsed again for every segment"
        );
        std::fs::write(dir.join(ENCODER), b"not a model").expect("an encoder file");
        let third = cached(&dir).err().expect("the changed files are tried");
        assert_ne!(third, first, "the new failure describes the new files");
        assert_eq!(attempts(&dir), 2);
        assert_eq!(cached(&dir).err().as_deref(), Some(third.as_str()));
        assert_eq!(attempts(&dir), 2, "the second failure is remembered");
        let _ = std::fs::remove_dir_all(&dir);
        forget(&dir);
    }

    #[test]
    fn evicting_drops_the_loaded_sessions() {
        let Some(spec) = installed_gec() else {
            return;
        };
        let Ok(first) = cached(&spec.dir) else {
            return;
        };
        evict(Some(&spec.dir));
        let Ok(kept) = cached(&spec.dir) else {
            return;
        };
        assert!(Arc::ptr_eq(&first, &kept), "the model in use survives");
        evict(None);
        let Ok(fresh) = cached(&spec.dir) else {
            return;
        };
        assert!(
            !Arc::ptr_eq(&first, &fresh),
            "rules only releases the sessions"
        );
    }

    #[test]
    fn suggest_keeps_homophone_confusion_swaps() {
        let issues = casual("i died my hair purple", "i dyed my hair purple");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].original, "died");
        assert_eq!(issues[0].replacements, vec!["dyed"]);
        assert!(issues[0].suggested_only);
    }

    #[test]
    fn every_model_key_parses_back_to_its_id() {
        for id in ModelId::ALL {
            assert_eq!(ModelId::parse(id.info().key), Some(id));
        }
    }

    fn config_dir(name: &str, text: &str) -> PathBuf {
        let dir = scratch(name);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        std::fs::write(dir.join(CONFIG), text).expect("a config file");
        dir
    }

    #[test]
    fn a_config_file_is_read_only_when_it_parses() {
        let dir = scratch("config-missing");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        assert_eq!(load_config(&dir), None, "a missing file has no config");
        let _ = std::fs::remove_dir_all(&dir);
        let dir = config_dir(
            "config-full",
            r#"{"prefix":"gec: ","gate_threshold":0.5,"use_kv_cache":true}"#,
        );
        let config = load_config(&dir).expect("a full config");
        assert_eq!(config.prefix.as_deref(), Some("gec: "));
        assert_eq!(config.gate_threshold, Some(0.5));
        assert_eq!(config.use_kv_cache, Some(true));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = config_dir("config-partial", r#"{"gate_threshold":0.2}"#);
        let config = load_config(&dir).expect("a partial config");
        assert_eq!(config.prefix, None);
        assert_eq!(config.gate_threshold, Some(0.2));
        assert_eq!(config.use_kv_cache, None);
        let _ = std::fs::remove_dir_all(&dir);
        let dir = config_dir("config-empty", "{}");
        assert_eq!(load_config(&dir), Some(ModelConfig::default()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = config_dir("config-broken", "not json at all");
        assert_eq!(load_config(&dir), None, "a malformed config is ignored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_prefix_only_fills_an_empty_prefix() {
        let config = ModelConfig {
            prefix: Some("fix: ".to_string()),
            ..ModelConfig::default()
        };
        assert_eq!(effective_prefix(None, "gec: "), "gec: ");
        assert_eq!(effective_prefix(Some(&config), "gec: "), "gec: ");
        assert_eq!(effective_prefix(Some(&config), ""), "fix: ");
        assert_eq!(effective_prefix(None, ""), "");
        let blank = ModelConfig {
            prefix: Some(String::new()),
            ..ModelConfig::default()
        };
        assert_eq!(effective_prefix(Some(&blank), ""), "");
    }

    #[test]
    fn the_gate_skips_the_decoder_below_the_threshold() {
        assert_eq!(sigmoid(0.0), 0.5);
        assert!(sigmoid(5.0) > 0.99, "{}", sigmoid(5.0));
        assert!(sigmoid(-5.0) < 0.01, "{}", sigmoid(-5.0));
        assert!(should_skip_decode(-2.0, DEFAULT_GATE_THRESHOLD));
        assert!(!should_skip_decode(2.0, DEFAULT_GATE_THRESHOLD));
        assert!(
            !should_skip_decode(0.0, 0.5),
            "an equal probability is not below the threshold"
        );
        assert!(should_skip_decode(0.0, 0.51));
        assert!(!should_skip_decode(0.0, 0.0));
        assert_eq!(gate_threshold(None), DEFAULT_GATE_THRESHOLD);
        let custom = ModelConfig {
            gate_threshold: Some(0.7),
            ..ModelConfig::default()
        };
        assert_eq!(gate_threshold(Some(&custom)), 0.7);
        let high = ModelConfig {
            gate_threshold: Some(4.0),
            ..ModelConfig::default()
        };
        assert_eq!(gate_threshold(Some(&high)), 1.0, "the threshold is clamped");
        let low = ModelConfig {
            gate_threshold: Some(-1.0),
            ..ModelConfig::default()
        };
        assert_eq!(gate_threshold(Some(&low)), 0.0);
        assert!((effective_gate_threshold(0.55, Sensitivity::Balanced) - 0.55).abs() < 1e-6);
        assert!((effective_gate_threshold(0.55, Sensitivity::Relaxed) - 0.70).abs() < 1e-6);
        assert!((effective_gate_threshold(0.55, Sensitivity::Careful) - 0.25).abs() < 1e-6);
        assert!(effective_gate_threshold(0.90, Sensitivity::Relaxed) <= 0.95);
        assert!(effective_gate_threshold(0.10, Sensitivity::Careful) >= 0.05);
    }

    #[test]
    fn cache_tensor_names_map_between_present_and_past() {
        let tensor = cache_tensor(PRESENT, "present.3.decoder.key").expect("a present tensor");
        assert_eq!(
            tensor,
            CacheTensor {
                layer: 3,
                part: CachePart::DecoderKey
            }
        );
        assert_eq!(tensor.past(), "past_key_values.3.decoder.key");
        assert_eq!(tensor.present(), "present.3.decoder.key");
        assert_eq!(
            cache_tensor(PAST, "past_key_values.11.encoder.value").map(|t| (t.layer, t.part)),
            Some((11, CachePart::EncoderValue))
        );
        assert_eq!(
            cache_tensor(PAST, "past_key_values.0.decoder.value")
                .map(CacheTensor::present)
                .as_deref(),
            Some("present.0.decoder.value")
        );
        assert_eq!(cache_tensor(PRESENT, "past_key_values.0.decoder.key"), None);
        assert_eq!(cache_tensor(PRESENT, "present.0.decoder.weights"), None);
        assert_eq!(cache_tensor(PRESENT, "present.x.decoder.key"), None);
        assert_eq!(cache_tensor(PRESENT, "present.0.decoder"), None);
        assert_eq!(cache_tensor(PRESENT, "present0.decoder.key"), None);
    }

    #[test]
    fn the_layer_count_follows_the_output_names() {
        assert_eq!(
            cache_layers(["logits"]),
            0,
            "a non-cached model has no layers"
        );
        let small: Vec<String> = (0..6)
            .map(|layer| format!("present.{layer}.decoder.key"))
            .collect();
        assert_eq!(cache_layers(small.iter().map(String::as_str)), 6);
        let large: Vec<String> = (0..24)
            .flat_map(|layer| {
                [
                    format!("present.{layer}.decoder.key"),
                    format!("present.{layer}.encoder.value"),
                ]
            })
            .collect();
        assert_eq!(cache_layers(large.iter().map(String::as_str)), 24);
        assert_eq!(cache_layers(["present.0.decoder.value"]), 1);
    }

    #[test]
    fn only_the_declared_inputs_are_passed_to_the_past_decoder() {
        let mut cache: CacheMap = CacheMap::new();
        cache.insert(
            "past_key_values.0.decoder.key".to_string(),
            (vec![1i64, 1i64, 2i64, 2i64], vec![0.5f32; 4]),
        );
        let names = vec![
            "input_ids".to_string(),
            "encoder_attention_mask".to_string(),
            "past_key_values.0.decoder.key".to_string(),
        ];
        let inputs = cached_inputs(&names, 7, 2, &[0.0f32; 6], 3, &cache)
            .expect("the declared inputs are built");
        let passed: Vec<&str> = inputs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(passed, names, "only the declared inputs are passed");
        let undeclared = vec![
            "input_ids".to_string(),
            "past_key_values.1.decoder.key".to_string(),
        ];
        assert!(
            cached_inputs(&undeclared, 7, 2, &[0.0f32; 6], 3, &cache).is_none(),
            "a cache the step does not have is not invented"
        );
        let empty =
            cached_inputs(&[], 7, 2, &[0.0f32; 6], 3, &cache).expect("a graph with no inputs");
        assert!(empty.is_empty());
    }

    #[test]
    fn false_cognates_age_expressions_and_dev_tool_guards_work() {
        let cognate = casual(
            "i pretend to finish this tomorrow",
            "i intend to finish this tomorrow",
        );
        assert_eq!(cognate.len(), 1, "{cognate:#?}");
        assert_eq!(cognate[0].original, "pretend");
        assert_eq!(cognate[0].replacements, vec!["intend".to_string()]);

        let age = casual("my brother has 30 years", "my brother is 30 years old");
        assert!(!age.is_empty(), "{age:#?}");

        let dev_tool = casual("docker compose is up", "docker composes by up");
        assert_eq!(dev_tool.len(), 1, "{dev_tool:#?}");
        let accepted: HashSet<String> = ["compose".to_string()].into_iter().collect();
        assert!(touches_accepted_word(&dev_tool[0], &accepted));
        assert!(!touches_accepted_word(&cognate[0], &accepted));

        let contraction = casual("is that what you meant", "it's what you meant");
        assert!(contraction.is_empty(), "{contraction:#?}");
    }
}
