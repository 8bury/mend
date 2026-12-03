<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/mend-dark.gif">
    <img src="docs/assets/mend-light.gif" alt="mend fixing the typo &quot;mnd&quot; into &quot;mend&quot;" width="800">
  </picture>
</p>

mend is a local-only english spelling and grammar checker for all platforms.

this project was born of my own needs:

 - english is not my first language
 - sometimes i want to speak english on the internet (X, linkedin, etc...)
 - i don't want to make silly mistakes
 - i want to learn more and improve my english
 - i don't want to lose my personality or talk like an AI just like everyone else

that's why i built mend.

select text, press a shortcut and voila!! silly errors caught, people will understand you, you will learn from your mistakes!

the text **never** leaves your machine.

this project is possible because of:

- [Harper](https://github.com/Automattic/harper) (amazing project, go check it out!)
- [Hex](https://github.com/anomalyco/hex) (the biggest inspiration for this project)

also, you can choose to use an optional grammar model, which can be quite useful as the harper rules don't catch every mistake. the models are downloaded from huggingface and are completely optional.

## Layout

- `crates/mend-core`: the engine. Wraps Harper and returns issues with UTF-8 byte ranges, plus
  `fix`, which applies only safe edits (one unambiguous suggestion for an actual error). Adds a
  casual tone, built-in dev tool and slang word lists, the user's own words, and the Brazilian
  English rule pack in `rules/` (Weir) and `src/rules/` (Rust). `src/model.rs` runs the optional
  ONNX grammar model on ONNX Runtime and holds its parts list and URLs.
- `crates/mend-cli`: the `mend` command.
- `crates/mend-app`: the desktop app, built with [Rune](https://github.com/anomalyco/rune). It runs
  in the background with a tray icon. Select text in any app, press the shortcut, review the
  popup, and Enter pastes the fix. The tray's "Settings" opens the settings window (tone,
  English variant, the Brazilian rule pack, your own words, the shortcut, the grammar model) and
  "Try Mend" opens it on the Writing pane, where a sentence shows what Mend would send back.
- `crates/mend-input`: reads the selected text in the focused app and pastes over it, restoring
  the clipboard, on Linux (Wayland and X11), macOS and Windows. Adapted from Hex.

## Use it

```sh
cargo gc run -p mend-cli -- check notes.md --format markdown
printf 'This is an test.\n' | cargo gc run -p mend-cli -- check -    # exits 1
echo "This is an test." | cargo gc run -p mend-cli -- fix            # This is a test.
cargo gc run -p mend-app                                             # the background app (tray + shortcut)
cargo gc run -p mend-app -- --snap mend.png                          # render it headless
```

`check` and `fix` read the file they are given, or stdin when the path is `-` or missing.

Checking is casual by default: lowercase, slang like `btw` or `tbh` and style suggestions are left
alone. `--formal` turns them back on. `--no-brazilian` turns off the Brazilian English rule pack,
and `--dialect us|uk` picks the English variant.

Words Mend should accept, such as names, are kept in `~/.config/mend/words.txt` (the platform's
config folder on macOS and Windows):

```sh
mend words add Pedrinho
mend words list
mend words remove Pedrinho
```

`mend fix` reads stdin and writes stdout, so it already works as a shortcut on Linux:

```sh
wl-paste --primary | mend fix | wl-copy && wtype -M ctrl v -m ctrl
```

### Grammar model

The grammar model is optional and never downloads itself. The download only happens from the
settings window, under Writing > Grammar model, and the files land under
`~/.local/share/mend/models` (the platform's data folder on macOS and Windows): the CLI then uses
whichever model the settings name, and `--no-model` skips it for one run.

```sh
mend settings show                        # model = gec-t5-small is the default choice
mend settings set model rules-only        # rules-only, gec-t5-small or gec-t5-small-fp32
mend check --no-model notes.md            # skip the model for one run
```

### Exit codes

`mend check` prints one line per issue and exits 0 when the text is clean, 1 when it found
issues, and 2 when it could not read the input or the flags are wrong. A closed pipe, as in
`mend check big.md | head`, is not a failure and exits 0.

`mend fix` writes the fixed text to stdout and lists what it could not fix on stderr. Run `check`
on the file afterwards when a script needs a status for the leftovers.

## Shortcut

The shortcut is Ctrl+Alt+M (Ctrl+Option+M on macOS).

On macOS the first run needs Accessibility permission: open System Settings > Privacy & Security >
Accessibility, add Mend and switch it on, then restart Mend if it still says otherwise. Without
that permission Mend cannot read the selection or paste over it, and the tray menu carries a line
saying so.

On GNOME and KDE the desktop asks once to allow the shortcut. On Hyprland, bind it yourself in
`hyprland.conf`:

```
bind = CTRL ALT, M, global, app.mend:check-selection
```

`hyprctl globalshortcuts` lists the exact name while Mend runs.

## Rune pin

Rune is pre-release and pinned to one `dev` rev in the root `Cargo.toml`. Every
`[patch.crates-io]` entry uses that same rev. To bump it, read Rune's root `Cargo.toml` at the
new rev and copy its patch list.

## License

Mend is MIT licensed; see [LICENSE](LICENSE). Bundled third-party code and data are credited in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Releases

Releases are cut by hand from `main` through the `packages` workflow (Actions -> packages -> Run
workflow):

1. Bump `version` in `[workspace.package]` in `Cargo.toml` and `pkgver` in
   `packaging/arch/PKGBUILD`; the two must match.
2. Commit and push to `main`.
3. Run the workflow and pick `draft`, `published` or `none`.

The workflow stops early if the versions differ or the tag, release or draft already exists. It
builds the `.deb` on Ubuntu 24.04, the Arch package, the Windows zip and NSIS installer, and both
macOS `.dmg` files, install-tests the Linux package, then creates the GitHub release with
`SHA256SUMS`. `none` only produces the artifacts.
