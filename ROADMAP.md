# Roadmap

Mend helps people who write English as a second language post with confidence. The goal is
English that makes sense and sounds natural, not perfect English: fix the mistakes that make a
text look non-native, and leave the writer's casual voice alone.

## v1

1. **Shortcut, popup, replace.** Select text, press the shortcut. A popup near the text shows the
   corrected version with each change highlighted and a one-line reason. Enter pastes it over the
   selection, Esc cancels. The app being typed in keeps focus the whole time.
2. **Casual mode, on by default.** Leaves lowercase style (`i`, sentence starts, `github`),
   internet abbreviations (`btw`, `lol`, `tbh`, `idk`, `imo`, `ppl`, `pls`, `tmrw`, `w/`,
   `gonna`) and every style suggestion alone. A Formal switch turns them back on.
3. **Exceptions.** A built-in list of developer tool names accepted in any casing, plus the
   user's own words, added from the popup with one key or in settings.
4. **Brazilian English rule pack.** Harper catches native speakers' slips, not Portuguese
   speakers' patterns. Rules, written in Harper's Weir language with tests, for: "I have 25
   years", "the people is", "make a question", "search a job", "everybody are", tense after
   time words ("yesterday I go"), and false friends (util, pretend, assist, push).
5. **Settings with Hex's look,** using the same `rune-theme-opencode` theme: shortcut,
   exceptions, Casual or Formal, US or UK English, launch at login.
6. **Local only.** Nothing goes over the network.
7. **macOS, Windows and Linux.**

### Reused from Hex

Hex (MIT) already solved the hard platform work; we extract and adapt it, keeping its copyright
notice, but not its name or logo:

- the overlay that never takes focus (`rune_hud.rs`): a nonactivating panel on macOS, a
  layer-shell surface on Wayland, an override-redirect window on X11, a topmost tool window that
  never activates on Windows
- paste with clipboard restore and returning to the app (`src/paste/`)
- global shortcuts, including the Linux portal and GNOME paths
- the Rune settings UI and theme

Built new for Mend:

- keys in the popup: Enter, Esc and Tab are grabbed globally only while it is open, since the
  overlay itself never takes the keyboard
- reading the selection: simulated Copy with clipboard restore, and the primary selection on Linux

## Later

- Rules written by agents: an agent writes a Weir rule with its tests, and Mend enables it only
  when they pass
- An optional local LLM pass for what rules cannot catch
- Behavior per app or website
- History of corrections
