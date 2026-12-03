# Roadmap

Mend helps people who write English as a second language post with confidence. The goal is
English that makes sense and sounds natural, not perfect English: fix the mistakes that make a
text look non-native, and leave the writer's casual voice alone.

## v1: shipped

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
   time words ("yesterday I go"), and false friends (util, pretend, assist).
5. **Settings with Hex's look,** using the same `rune-theme-opencode` theme: shortcut,
   exceptions, Casual or Formal, US or UK English, launch at login.
6. **Your text stays local.** Harper, the rule pack and the grammar model all run inside Mend.
   The only network use in the product is the grammar model's download, which happens once and
   only when a model is picked in Settings; nothing about the text is sent, and a fresh install
   that never picks a model makes no request.
7. **macOS, Windows and Linux.**

### Reused from Hex

Hex (MIT) already solved the hard platform work for the overlay, so we extract and adapt it,
keeping its copyright notice, but not its name or logo:

- the overlay that never takes focus: a nonactivating panel on macOS, a layer-shell surface on
  Wayland, an override-redirect window on X11, a topmost tool window that never activates on
  Windows
- paste with clipboard restore and returning to the app
- global shortcuts, including the Linux portal and GNOME paths
- the Rune settings UI and theme

Built new for Mend:

- keys in the popup: Enter, Esc and Tab are grabbed globally only while it is open, since the
  overlay itself never takes the keyboard
- reading the selection: a simulated Copy with clipboard restore. The primary selection is not
  read, so an app that cannot copy its selection, such as a PDF viewer, answers "select some
  text first"

## v1.1: grammar model (shipped)

An optional model for what the rules cannot catch. It is off while its files are missing: Mend
never downloads it on its own, so a fresh install checks with rules only, and the model joins the
check once its files are there.

- Settings > Writing > Grammar model offers GEC-T5 small, Unbabel's 60M parameter T5 trained for
  grammar correction: 93 MB INT8 (the recommended choice) or 376 MB FP32. Picking one downloads
  `encoder_model.onnx`, `decoder_model.onnx` and `tokenizer.json` from huggingface.co into the
  data folder, and from then on it runs offline on ONNX Runtime with four threads.
- It runs as part of the same check as the rules, not as a second pass. Its findings carry the
  line "Suggested by local grammar model", are never preselected in the popup, and are never
  applied by `mend fix` in safe mode, so a model guess cannot rewrite the writer's words on its
  own.
- An answer that rewrites more than three words, or that lands on a rule's issue, is dropped.

## Later

- Rules written by agents: an agent writes a Weir rule with its tests, and Mend enables it only
  when they pass
- Behavior per app or website
- History of corrections
