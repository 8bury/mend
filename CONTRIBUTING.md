# Contributing to mend

Thanks for wanting to help. mend exists so people who write English as a second language can post
with confidence. Every change is judged against one rule: **never make correct text worse.** A
missed mistake is fine; a wrong "fix" on good text is a bug.

## Ways to help

- **Report a bad correction.** The most useful issue you can open: the input, what mend did, what
  you expected, and whether you had the grammar model on. Leave out anything private.
- **Report a missed mistake,** especially one Portuguese speakers make often.
- **Add a corpus case** for either of the above (see below). A failing case is a good PR on its
  own.
- **Write a rule** for a Brazilian English pattern.
- **Fix platform bugs** on macOS, Windows, X11 or Wayland. Say which desktop and version you are on.

For anything bigger than a bug fix, open an issue first so we can agree on the approach before you
spend time on it.

## Getting set up

The toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml) (Rust 1.98.0), so `rustup`
picks it up on its own.

On Linux you also need the windowing and input libraries:

```bash
# Arch
sudo pacman -S --needed pkgconf wayland libxkbcommon libxkbcommon-x11 mesa vulkan-icd-loader \
  libxcb libx11 libxi libxtst dbus

# Debian / Ubuntu
sudo apt install libwayland-dev libxkbcommon-dev libgl1-mesa-dev libx11-dev libxcb1-dev \
  libxi-dev libxtst-dev libdbus-1-dev
```

macOS and Windows need nothing beyond Rust.

## Layout

| Crate | What it is |
| --- | --- |
| `crates/mend-core` | The checker: Harper, the Brazilian rule pack, word lists, settings, the grammar model |
| `crates/mend-cli` | The `mend` command (`mend check`, `mend fix`, `mend words`, `mend settings`) |
| `crates/mend-app` | The desktop app: shortcut, overlay popup, settings window |
| `crates/mend-input` | Platform code for reading the selection, pasting and global shortcuts |
| `crates/no-comments` | The test that keeps the codebase free of comments (see below) |

`mend-app` is not a default workspace member, so plain `cargo build` skips it. Build or run it with
`-p`:

```bash
cargo run -p mend-app
```

On macOS, `cargo run -p mend-app` gives you an ad-hoc signed binary, and macOS ties the
**Accessibility** grant to the signature. Every rebuild is a new hash, so the next run has no
permission while **System Settings > Privacy & Security > Accessibility** still lists mend as
enabled, and the app reports that it needs Accessibility. After a rebuild, switch mend off and on in
that list, remove the stale entry and add the new binary, or drop mend's grant and give it again:

```bash
tccutil reset Accessibility app.mend
```

`app.mend` is the bundle id in [packaging/macos/Info.plist](packaging/macos/Info.plist), which is
also why `tccutil` only reaches the packaged app: a `cargo run` binary has no bundle id. For anything
the bundle decides, the menu bar (`LSUIElement`), launch at login or the DMG itself, build it
instead. It is ad-hoc signed too, so a rebuild needs the same re-grant.

```bash
cargo build --release -p mend-app -p mend-cli --bin mend-app --bin mend
bash scripts/package-macos.sh arm64
open target/packaging/macos-arm64/Mend.app
```

The quickest way to try a change to the checker is the CLI:

```bash
echo "Yesterday I go to the meetup." | cargo run -p mend-cli -- fix
```

To look at the UI without the shortcut flow, use the preview binaries:

```bash
cargo run -p mend-app --bin popup-preview -- --scene review
cargo run -p mend-app --bin settings-preview -- --scene general
```

## Before you open a PR

Run the same checks CI runs:

```bash
bash scripts/check.sh        # lint and test
bash scripts/check.sh lint   # fmt, clippy -D warnings, rustdoc -D warnings
bash scripts/check.sh test   # cargo test --workspace
```

CI runs these on Ubuntu, Arch, Windows and macOS. If you cannot test on a platform you touched,
say so in the PR.

## House rules

- **No comments** in `.rs`, `.toml`, `.yml` or `.weir` files. The `no-comments` test fails the
  build if it finds one. Say it with names, types and tests instead. Explanations that do not fit
  in code belong in the PR description or in `docs/`.
- **No em dashes** anywhere: code, docs, commits or UI copy.
- **Conventional commits:** `feat:`, `fix:`, `chore:`, `docs:`, `style:`, `test:`, `refactor:`.
- **Text stays local.** No telemetry, no network calls, nothing about the user's text leaves the
  machine. The only network use is the grammar model download the user starts in Settings. A PR
  that adds any other request will not be merged.
- **Casual mode is the default** and it is deliberate: lowercase `i`, `btw`, `lol`, `gonna` and
  style suggestions are left alone. Do not "fix" the writer's voice.
- Keep PRs small and focused. One fix or feature per PR.

## The test corpus

`crates/mend-core/tests/corpus/` holds real sentences and what mend should turn them into. Each
case is a TOML block:

```toml
[[case]]
input = "Can I make a question?"
expected = "Can I ask a question?"
note = "make a question is the classic calque"
```

- `brazilian.toml`: Portuguese speaker mistakes, checked with the Brazilian rules on.
- `casual-english.toml`: text that must come out unchanged, or almost, in casual mode.
- `known-bad.toml`: cases mend gets wrong today, marked `known_bad = true`. When your change
  makes one pass, the test tells you to drop the marker and move it.

Run just the corpus with:

```bash
cargo test -p mend-core --test corpus -- --nocapture
```

Correct text that should stay untouched is as valuable as a mistake that should be fixed. Add
both.

## Writing a Brazilian English rule

Most rules live in `crates/mend-core/rules/` as [Weir](https://github.com/Automattic/harper) files,
Harper's rule language. Look at `BrUtil.weir` for a full example. Every rule needs:

- a `message` the user sees and a `description`
- `test` lines with an input and its fix
- `allows` lines with correct text the rule must leave alone. Write more of these than `test`
  lines: they are what keeps mend from making good text worse.

Register a new file in `crates/mend-core/src/rules.rs` (a test fails if a `.weir` file is not
loaded) and run `cargo test -p mend-core`, which runs every rule against its own tests.

Patterns that Weir cannot express are written in Rust under `crates/mend-core/src/rules/`
(for example `br_he_dont.rs`). Prefer Weir when it fits.

## The grammar model

Training and evaluating the optional grammar model is covered in
[scripts/train/README.md](scripts/train/README.md). If you change model code, include the
`eval_model.py` numbers before and after in the PR.

## License

mend is MIT licensed. By contributing you agree that your work is released under the same license.
Code adapted from other projects must keep its notice; see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
