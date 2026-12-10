# The correction history

Mend can keep a private log of every correction it offered and what you did with each one. It is
off by default and it is not a product feature: it exists so that you (the owner) can read real
mistakes later, with an LLM, and turn the good ones into regression cases for
`crates/mend-core/tests/corpus/`.

Nothing leaves your machine. The file is a plain JSON Lines file that you can read, grep, delete or
ignore.

## Turning it on

Add the hidden key to your settings file, next to the other keys:

```toml
keep_history = true
```

The settings file lives at `mend/settings.toml` inside the platform config directory:
`$XDG_CONFIG_HOME/mend/settings.toml`, usually `~/.config/mend/settings.toml` on Linux,
`~/Library/Application Support/mend/settings.toml` on macOS, and `%APPDATA%\mend\settings.toml` on
Windows. `mend settings show` prints the path it read as its `file:` line, which is the quickest way
to find it.

`keep_history` is deliberately hidden from the settings window and from the `settings set` help, and
`mend settings set keep_history true` is rejected; editing the file is the only way in. `mend
settings show` prints `keep_history = true` when it is on. Any other key keeps it: `settings set`
preserves keys it does not know, so setting your tone does not turn the log off.

Restart Mend after changing it; the app reads the flag when it starts. `mend fix` reads it on every
run.

To turn it off, set it to `false` or delete the line. Mend then stops writing, and the next
`settings set` drops the key from the file. The log itself is never deleted by Mend.

## Where the file is

Mend's data directory plus `mend/history.jsonl`:
`~/.local/share/mend/history.jsonl` on Linux (`$XDG_DATA_HOME` when that is set),
`%APPDATA%\mend\history.jsonl` on Windows, `~/Library/Application Support/mend/history.jsonl` on
macOS. One JSON object per line, appended. A failed write is never surfaced to you and never blocks
a correction.

## What one line holds

```json
{"ts":"2026-01-15T08:00:00Z","source":"app","settings":{"tone":"casual","dialect":"us","brazilian_rules":true,"model":"gec-t5-small"},"input":"I have 25 years.","output":"I am 25 years old.","outcome":"applied","issues":[{"rule":"Grammar","kind":"Grammar","start":2,"end":17,"original":"have 25 years","suggestions":["am 25 years old"],"preselected":"am 25 years old","choice":"applied:am 25 years old"}]}
```

| field | meaning |
| --- | --- |
| `ts` | when it ended, RFC 3339 in UTC |
| `source` | `app` for the popup, `cli` for `mend fix` |
| `settings` | the tone, dialect, Brazilian rules and model the check ran with |
| `input` | the text Mend read, unchanged |
| `output` | the text Mend wrote, or `null` when nothing was written |
| `outcome` | `applied`, `canceled`, `no_issues` or `error` |
| `issues` | one entry per issue the check raised, in reading order |

Each issue carries the checker category twice (`rule` and `kind` both name the lint kind today,
because the checker does not expose finer rule ids yet), the byte range in `input`, the flagged text,
the suggestions it offered, the one it would have applied on its own (`preselected`), and `choice`:

| choice | meaning |
| --- | --- |
| `applied:<text>` | this issue was accepted and wrote `<text>` |
| `kept` | you left the original text alone |
| `added_word` | you sent the flagged word to your dictionary |
| `pending` | the review ended before the choice was recorded, or the text did not line up |

Notes:

* `mend check` never logs anything. Only `mend fix` and the popup do.
* In the app the choices come from the text that was pasted, so `applied:<text>` is exactly what
  landed in your document.
* With `mend fix --all` the recorded text is the first suggestion, which is what `--all` applies in
  almost every case.
* A paste that fails after you pressed Enter is still recorded as `applied`, because the choice was
  made. A failed capture is not recorded at all.
* `start` and `end` are byte offsets into `input`, not into `output`.

## Turning a line into a corpus case

Add a `[[case]]` block to one of the files in `crates/mend-core/tests/corpus/`:

```toml
[[case]]
input = "I have 25 years."
expected = "I am 25 years old."
note = "age is a form of to be"
```

The test runs `Checker::fix` in safe mode with the casual tone and no model, and asserts that
`expected` comes out. `brazilian = false` turns the Brazilian rule pack off for one case. Cases with
`known_bad = true` are skipped and printed, for mistakes the checker cannot fix yet; drop the marker
once they pass.

Run them with:

```sh
cargo test -p mend-core --test corpus -- --nocapture
```

The `--nocapture` shows the known bad cases and what they do today.
