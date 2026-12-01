# Mend

Local English spelling and grammar checking for macOS, Windows and Linux. Select text, press a
shortcut, and the fixed text replaces it. Checking runs on your machine with
[Harper](https://github.com/Automattic/harper); nothing leaves it.

Early days: today there is the checking engine, a CLI and a playground window. The global
shortcut and in-place replacement come next.

## Layout

- `crates/mend-core`: the engine. Wraps Harper and returns issues with UTF-8 byte ranges, plus
  `fix`, which applies only safe edits (one unambiguous suggestion for an actual error).
- `crates/mend-cli`: the `mend` command.
- `crates/mend-app`: the desktop app, built with [Rune](https://github.com/anomalyco/rune). For
  now a playground: type, see issues underlined, press a suggestion to apply it.

## Use it

```sh
cargo gc run -p mend-cli -- check notes.md --format markdown
echo "This is an test." | cargo gc run -p mend-cli -- fix     # This is a test.
cargo gc run -p mend-app                                         # the playground window
cargo gc run -p mend-app -- --snap mend.png                     # render it headless
```

`mend fix` reads stdin and writes stdout, so it already works as a shortcut on Linux:

```sh
wl-paste --primary | mend fix | wl-copy && wtype -M ctrl v -m ctrl
```

## Rune pin

Rune is pre-release and pinned to one `dev` rev in the root `Cargo.toml`. Every
`[patch.crates-io]` entry uses that same rev. To bump it, read Rune's root `Cargo.toml` at the
new rev and copy its patch list.
