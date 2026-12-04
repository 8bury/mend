# Training a model for Mend

Mend's grammar model is optional and swappable. This folder holds everything you need to train
your own version of it, export it to ONNX, and load it in Mend.

You do not need machine learning experience to follow this. You do need a Google account (for
the free GPU) and about an hour.

## What is in this folder

| File | What it is |
| --- | --- |
| `train_mend_t5.ipynb` | The Colab notebook: builds a dataset, fine tunes a T5 model, exports and quantizes it to INT8 ONNX, then verifies the result |
| `build_dataset.py` | Builds training pairs by breaking clean sentences with homophones and Brazilian English patterns |
| `eval_model.py` | Scores any model against Mend's test corpus, so you can compare numbers instead of vibes |

`build_dataset.py` and `eval_model.py` run on your machine with plain `python3`, no GPU. The
notebook is the only part that needs Colab.

## Step 1: get a baseline before you train anything

You want a number to beat. Otherwise you cannot tell whether your custom model is better than
what Mend already ships.

Build Mend first, because `eval_model.py` drives the real `mend` binary:

```bash
cargo build --release
```

Then score the models that ship with Mend:

```bash
python3 scripts/train/eval_model.py --models rules-only,gec-t5-small,coedit-base
```

If you do not want to download those models, `rules-only` needs nothing:

```bash
python3 scripts/train/eval_model.py --models rules-only
```

You get a table like this:

```
Model        Caught %  Exact %  Clean FP %  Avg ms  P95 ms
rules-only      42.1     31.8         4.2     0.4     0.9
```

How to read it:

* **Caught %**: of the sentences with a mistake, how many got at least one correct suggestion.
* **Exact %**: how many came out exactly right, no leftovers.
* **Clean FP %**: how often a correct sentence got a false suggestion. This is the number that
  decides whether a model is annoying to use. Keep it low.
* **Avg ms / P95 ms**: latency. The popup has to feel instant.

Save the numbers somewhere, and write the JSON if you want to diff runs later:

```bash
python3 scripts/train/eval_model.py --models rules-only,gec-t5-small,coedit-base \
  --json-out /tmp/baseline.json
```

Add `--show-failures 20` to see concrete misses instead of just percentages.

## Step 2: run the notebook on Colab

1. Go to <https://colab.research.google.com> and pick **File > Upload notebook**, then choose
   `scripts/train/train_mend_t5.ipynb` from this repo.
2. Open **Runtime > Change runtime type** and pick **A100 GPU**. The notebook uses about 40 GB
   of VRAM, so a smaller GPU means turning the big language model off (see below).
3. Open the first code cell, the configuration cell. Set these:

| Setting | What to do |
| --- | --- |
| `MODEL_PRESET` | `"small"` for a cheap first run, `"base"` for the real thing |
| `TOTAL_PAIRS` | `30000` for a full run. `2000` is enough to see the pipeline work |
| `USE_VLLM_CORRUPTION` | `True` uses Qwen 2.5 14B to invent realistic mistakes. `False` is programmatic only and much faster |
| `SAVE_TO_DRIVE` | `True` keeps everything in `MyDrive/mend-training` so a disconnect does not waste the run |
| `AUTO_DISCONNECT` | `True` disconnects the Colab GPU right after saving the zip to Drive so idle time never burns compute units |
| `HISTORY_JSONL_PATH` | Leave empty for now. Step 4 covers it |
| `REPO_URL` | `https://github.com/8bury/mend.git`, so the notebook can fetch its helper script |

4. **Runtime > Run all**. Then leave it alone.

### Run it cheap the first time

Nobody should spend 15 credits on an untested pipeline. Do this run first, it takes about
10 minutes and a couple of credits:

```
MODEL_PRESET = "small"
TOTAL_PAIRS = 2000
USE_VLLM_CORRUPTION = False
```

If the last cell prints `contract check PASS` and you get a zip, the whole pipeline works and you can
rerun with `MODEL_PRESET = "base"`, `TOTAL_PAIRS = 30000` and `USE_VLLM_CORRUPTION = True`.

### What each cell does

The numbers below are the `CELL n` labels in the notebook source.

| Cell | What it does | Rough time on A100 |
| --- | --- | --- |
| 1 | Configuration | instant |
| 2 | Checks the GPU, mounts Drive, installs packages | 3 to 5 minutes |
| 3 | Loads `build_dataset.py` and Mend's word lists | seconds |
| 4 | Streams real casual sentences from public datasets | 2 to 4 minutes |
| 5 | Builds the pairs: programmatic, then Qwen corruption | 8 to 12 minutes |
| 6 | Fine tunes the model for 3 epochs | 15 to 20 minutes |
| 7 | Prints a pass/fail table on the mistakes Mend cares about | 1 minute |
| 8 | Exports ONNX, quantizes to INT8, verifies, zips | 3 to 5 minutes |

Total is 45 to 60 minutes on an A100, which is roughly 10 to 15 compute units. The `small`
preset with `USE_VLLM_CORRUPTION = False` is closer to 10 minutes and 2 to 3 units.

### If vLLM complains

Qwen with vLLM wants a fresh process. If cell 5 fails right after the packages install, do
**Runtime > Restart session**, then **Run all** again. Restarting does not lose your Drive
files, and the dataset build is deterministic.

On a T4 (16 GB) the notebook switches `USE_VLLM_CORRUPTION` off by itself and uses the
programmatic slice only. That still trains a usable model, it just sees fewer unusual mistakes.

## Step 3: test the zip in Mend

Unzip the download. You should see exactly this:

```
mend-t5-base-int8/
  decoder_model.onnx
  encoder_model.onnx
  manifest.txt
  tokenizer.json
```

Those four names are the contract. Mend reads `encoder_model.onnx`, `decoder_model.onnx` and
`tokenizer.json`, and uses `manifest.txt` only to remember file sizes. Cell 8 already checked
that the tensor names match what `crates/mend-core/src/model.rs` asks for, so loading is the
easy part.

### Score it the same way you scored the baseline

```bash
python3 scripts/train/eval_model.py --onnx-dir ./mend-t5-base-int8
```

Compare the `Caught %`, `Exact %` and `Clean FP %` columns with your baseline run. That is the
whole point of step 1.

The `--onnx-dir` backend decodes sentences directly, so it needs the same prompt Mend uses. The
default is the CoEdIT prompt, which matches the `base` preset. For the `small` preset, pass it
explicitly:

```bash
python3 scripts/train/eval_model.py --onnx-dir ./mend-t5-small-int8 --prefix "gec: "
```

For a quick look, `--limit 50` runs the first 50 cases only.

### Run it through the real CLI

```bash
printf 'yesterday i died my hair\n' > sample.txt
mend check --model-dir ./mend-t5-base-int8 sample.txt
```

One thing to know here: `mend check --model-dir` always sends the `gec: ` prompt, whatever
model sits in the directory. If you trained with the CoEdIT prompt (the `base` preset default),
set `USE_MEND_CLI_PREFIX = True` in the notebook config before training so the model learns the
same prompt the CLI sends. It costs nothing and makes the zip drop-in.

### Use it inside the app

The app loads models from its own data directory:

| OS | Path |
| --- | --- |
| Linux | `~/.local/share/mend/models` |
| macOS | `~/Library/Application Support/mend/models` |
| Windows | `%LOCALAPPDATA%\mend\models` |

Replace the folder of the model you want to override, keeping the same folder name so the
prompt keeps matching:

| Your preset | Replace this folder | Prompt it gets |
| --- | --- | --- |
| `base` | `coedit-base-int8` | `Fix grammatical errors in this sentence: ` |
| `small` | `gec-t5-small-int8` | `gec: ` |

Back up the original folder first, it is a download and Mend can fetch it again. Then select
that model:

```bash
mend settings set model coedit-base
```

To go back, delete your files and let Mend download the official model again, or restore the
backup.

If a run reports `could not load the model`, check three things in order: the folder has all
three required files, `manifest.txt` sizes match the real files (delete it, Mend then skips the
size check), and the file names are exactly as above with no `_quantized` suffix.

## Step 4: teach it your own mistakes

Every correction you apply in Mend, and every suggestion you cancel, is a real example of how
you write. That is the most valuable training data you will ever have for this, and it is
already on your machine.

Find your history file:

| OS | Path |
| --- | --- |
| Linux | `~/.local/share/mend/history.jsonl` |
| macOS | `~/Library/Application Support/mend/history.jsonl` |
| Windows | `%APPDATA%\mend\history.jsonl` |

One line per event, shaped like this:

```json
{"input": "i apreciate it", "output": "I appreciate it", "outcome": "applied"}
```

`applied` means Mend fixed something you accepted, and becomes an `input -> output` pair.
`canceled` and `no_issues` become identity pairs, which teach the model to leave your writing
alone. That second part matters more than it sounds: a model trained only on errors starts
seeing errors everywhere.

To use it:

* In the notebook, upload the file and set `HISTORY_JSONL_PATH` to its path.
* Or on your machine, fold it into a dataset without Colab:

```bash
python3 scripts/train/build_dataset.py --history ~/.local/share/mend/history.jsonl \
  --output-jsonl /tmp/history-pairs.jsonl
```

The file contains sentences you typed. Treat it like a diary: do not commit it, do not upload it
to a public dataset.

A few hundred of your own pairs already help, because they are exactly the mistakes you repeat.
Mix them with the synthetic ones rather than training on them alone.

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `No GPU visible` in cell 2 | Runtime > Change runtime type > A100 GPU, then Run all again |
| A package fails to install | Runtime > Restart session, then Run all again. vLLM needs the restart |
| `could not find build_dataset.py` | Set `REPO_URL` in the config cell, or upload the five files cell 3 lists |
| Cell 5 runs out of memory | Set `USE_VLLM_CORRUPTION = False` |
| `optimum did not write encoder_model.onnx` | The optimum version changed its output names. Pin it with `pip install "optimum[onnxruntime]==1.24.0"` and rerun cell 8 |
| The model rewrites correct sentences | Keep `USE_VLLM_CORRUPTION` on and raise `TOTAL_PAIRS`. Identity pairs are what stop this |
| The zip loads but output is nonsense | Prompt mismatch. See the `gec: ` note in step 3 |
| The Colab session died mid run | Reconnect, Run all again. Everything under `MyDrive/mend-training` survived |

## What to expect, honestly

A 30000 pair run on `base` gets noticeably better at Brazilian English patterns (article use,
`I have 25 years`, plurals on uncountable nouns) and common homophone typos. It does not become
a general purpose grammar checker, and it will not beat a large hosted model.

The reason to do this is not raw accuracy. It is that the model learns your patterns, runs
entirely on your machine, and costs you nothing per correction.
