# Mend

Local English spelling and grammar checking for macOS, Windows and Linux. Select text, press a
shortcut, and the fixed text replaces it. Checking runs on your machine with
[Harper](https://github.com/Automattic/harper); nothing leaves it.

Early days: today there is the checking engine, a CLI, and a background app with a tray, a
global shortcut, a review popup and a settings window.

## Layout

- `crates/mend-core`: the engine. Wraps Harper and returns issues with UTF-8 byte ranges, plus
  `fix`, which applies only safe edits (one unambiguous suggestion for an actual error). Adds a
  casual tone, built-in dev tool and slang word lists, the user's own words, and the Brazilian
  English rule pack in `rules/` (Weir) and `src/rules/` (Rust).
- `crates/mend-cli`: the `mend` command.
- `crates/mend-app`: the desktop app, built with [Rune](https://github.com/anomalyco/rune). It runs
  in the background with a tray icon. Select text in any app, press the shortcut, review the
  popup, and Enter pastes the fix. The tray's "Settings" opens the settings window (tone,
  English variant, the Brazilian rule pack, your own words, the shortcut) and "Try Mend" opens
  it on the Writing pane, where a sentence shows what Mend would send back.
- `crates/mend-input`: reads the selected text in the focused app and pastes over it, restoring
  the clipboard, on Linux (Wayland and X11), macOS and Windows. Adapted from Hex.

## Use it

```sh
cargo gc run -p mend-cli -- check notes.md --format markdown
echo "This is an test." | cargo gc run -p mend-cli -- fix     # This is a test.
cargo gc run -p mend-app                                         # the background app (tray + shortcut)
cargo gc run -p mend-app -- --snap mend.png                     # render it headless
```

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

## Shortcut

The shortcut is Ctrl+Alt+M (Ctrl+Option+M on macOS). On GNOME and KDE the desktop asks once to
allow it. On Hyprland, bind it yourself in `hyprland.conf`:

```
bind = CTRL ALT, M, global, app.mend:check-selection
```

`hyprctl globalshortcuts` lists the exact name while Mend runs.

## Rune pin

Rune is pre-release and pinned to one `dev` rev in the root `Cargo.toml`. Every
`[patch.crates-io]` entry uses that same rev. To bump it, read Rune's root `Cargo.toml` at the
new rev and copy its patch list.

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
