use mend_core::{Checker, FixMode, Format, Issue, apply};
use rune::tok::{self, Theme, radius, type_};
use rune::{
    AppSpec, Color, Cx, El, ScrollSpec, Span, TextEdit, TextStyle, col, oklch, row, text, text_input,
};

const SAMPLE: &str = "Teh quick brown fox jumpd over the lazy dog. This is an test of the \
playground, and it should of caught a few mistake's.\n\nType here to see your own text checked.";

pub struct Playground {
    checker: Option<Checker>,
    edit: TextEdit,
    issues: Vec<Issue>,
}

impl Playground {
    pub fn new() -> Self {
        Playground { checker: None, edit: TextEdit::new(SAMPLE), issues: Vec::new() }
    }

    pub fn warm(&mut self) {
        if self.checker.is_none() {
            self.recheck();
        }
    }

    fn recheck(&mut self) {
        let checker = self.checker.get_or_insert_with(Checker::new);
        self.issues = checker.check(&self.edit.text, Format::Plain);
    }

    fn replace(&mut self, issue: usize, with: usize) {
        let Some(issue) = self.issues.get(issue) else { return };
        let Some(replacement) = issue.replacements.get(with) else { return };
        let range = issue.range.clone();
        let text = apply(&self.edit.text, [(range.clone(), replacement.as_str())]);
        let caret = shift(self.edit.focus, &range, replacement.len());
        self.set_text(text, caret);
    }

    fn fix_safe(&mut self) {
        let checker = self.checker.get_or_insert_with(Checker::new);
        let fixed = checker.fix(&self.edit.text, Format::Plain, FixMode::Safe);
        let caret = fixed.applied.iter().rev().fold(self.edit.focus, |caret, issue| {
            shift(caret, &issue.range, issue.replacements[0].len())
        });
        self.set_text(fixed.text, caret);
    }

    fn set_text(&mut self, text: String, caret: usize) {
        self.edit.replace_text(text);
        let mut caret = caret.min(self.edit.text.len());
        while !self.edit.text.is_char_boundary(caret) {
            caret -= 1;
        }
        self.edit.set_caret(caret);
        self.recheck();
    }
}

impl Default for Playground {
    fn default() -> Self {
        Playground::new()
    }
}

fn shift(caret: usize, range: &std::ops::Range<usize>, new_len: usize) -> usize {
    if caret >= range.end {
        caret + new_len - range.len()
    } else {
        caret.min(range.start + new_len)
    }
}

fn kind_color(issue: &Issue, dark: bool) -> Color {
    let l = if dark { 0.72 } else { 0.58 };
    if issue.kind.is_spelling() {
        oklch(l, 0.18, 25.0)
    } else if issue.kind.is_style() {
        oklch(l, 0.12, 300.0)
    } else {
        oklch(l, 0.15, 250.0)
    }
}

pub fn view(s: &Playground, cx: &mut Cx<Playground>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);

    let safe = s.issues.iter().filter(|i| i.is_safe()).count();
    let count = match s.issues.len() {
        0 => "No issues".to_string(),
        1 => "1 issue".to_string(),
        n => format!("{n} issues"),
    };
    let mut fix_all = text(format!("Fix {safe} safe")).key("fix-safe").font(type_::LABEL);
    fix_all = if safe > 0 {
        fix_all.color(accent).on_press(|s: &mut Playground| s.fix_safe())
    } else {
        fix_all.color(t.text_secondary)
    };
    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .child(text("Mend").font(type_::TITLE).color(t.text))
        .child(
            row()
                .gap(16.0)
                .center_y()
                .child(text(count).font(type_::LABEL).color(t.text_secondary))
                .child(fix_all),
        );

    let underlines: Vec<Span> = s
        .issues
        .iter()
        .map(|i| Span { underline: Some(kind_color(i, dark)), ..Span::new(i.range.start, i.range.end) })
        .collect();
    let field = text_input(&s.edit, TextStyle::new(15.0, 400.0))
        .key("text")
        .label("Text to check")
        .on_edit(|s: &mut Playground| &mut s.edit)
        .on_input_change(|s: &mut Playground, _| s.recheck())
        .placeholder("Type or paste English text", t.text_secondary)
        .caret(accent, accent.alpha(0.3))
        .color(t.text)
        .spans(underlines)
        .w_full()
        .min_h(120.0)
        .padding(12.0)
        .radius(radius::SM)
        .fill(t.card);

    let mut list = col().key("issues").w_full().gap(6.0);
    for (n, issue) in s.issues.iter().enumerate() {
        list = list.child(issue_row(n, issue, dark, t, accent));
    }

    col()
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(14.0)
        .fill(t.bg)
        .child(header)
        .child(field)
        .child(list.scroll(ScrollSpec::default()).shrink().min_h(0.0))
}

fn issue_row(n: usize, issue: &Issue, dark: bool, t: Theme, accent: Color) -> El {
    let kind = text(issue.kind.name()).font(type_::SECTION).color(kind_color(issue, dark));
    let original = text(format!("\u{201c}{}\u{201d}", issue.original)).font(type_::BODY).color(t.text);
    let mut fixes = row().gap(6.0).flex_wrap();
    for (k, r) in issue.replacements.iter().take(4).enumerate() {
        let label = if r.is_empty() { "remove".to_string() } else { r.clone() };
        fixes = fixes.child(
            text(label)
                .key(format!("fix-{n}-{k}"))
                .font(type_::LABEL)
                .color(accent)
                .padding(4.0)
                .radius(radius::SM)
                .fill(accent.alpha(0.12))
                .on_press(move |s: &mut Playground| s.replace(n, k)),
        );
    }
    let message = text(issue.message.replace('`', "")).font(type_::LABEL).color(t.text_secondary).wrap();
    col()
        .key(format!("issue-{n}"))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(radius::SM)
        .fill(t.card)
        .child(row().gap(8.0).center_y().child(kind).child(original).child(fixes))
        .child(message)
}

fn poll(play: &mut Playground, _t: f64, _tx: &mut rune::Tx) -> bool {
    let cold = play.checker.is_none();
    play.warm();
    cold
}

pub fn spec() -> AppSpec<Playground> {
    AppSpec {
        poll: Some(poll),
        scenes: &[("sample", |_| {}), ("fixed", |s| s.fix_safe())],
        ..AppSpec::new("Try Mend", (560.0, 520.0), Playground::new, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn warmed() -> Playground {
        let mut play = Playground::new();
        play.warm();
        play
    }

    #[test]
    fn pressing_a_suggestion_rewrites_the_text() {
        let env = Env { system_dark: true, scale: 2.0 };
        let mut rt = Runtime::new(warmed(), view, (560.0, 520.0), env);
        rt.frame(0.0);
        let before = rt.state.issues.len();
        assert!(before > 0, "the sample has mistakes");
        let first = rt.state.issues[0].clone();
        let (x, y) = rt.find("fix-0-0").expect("the first issue offers a fix");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.edit.text.starts_with(&first.replacements[0]));
        assert_eq!(rt.state.issues.len(), before - 1);
    }

    #[test]
    fn fix_safe_keeps_ambiguous_issues() {
        let mut play = warmed();
        play.fix_safe();
        assert!(play.edit.text.contains("This is a test"));
        assert!(play.issues.iter().all(|i| !i.is_safe()));
    }

    #[test]
    fn a_cold_playground_builds_its_checker_on_the_first_tick() {
        let mut play = Playground::new();
        assert!(play.issues.is_empty());
        assert!(poll(&mut play, 0.0, &mut rune::Tx::default()));
        assert!(!play.issues.is_empty());
        assert!(!poll(&mut play, 1.0, &mut rune::Tx::default()));
    }
}
