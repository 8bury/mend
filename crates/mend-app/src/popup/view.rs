use std::ops::Range;
use std::sync::{Mutex, OnceLock};

use rune::{Color, El, Icon, ScrollSpec, Span, SpanBox, TextStyle, col, el, icon, row, text};
use rune_kit::Kit;
use rune_theme_opencode::icons;

use super::{Change, Choice, Fragment, Host, Key, Piece, Review, State};

const CARD_W: f32 = 560.0;
const CARD_RADIUS: f32 = 14.0;
const CARD_PADDING: f32 = 14.0;
const BODY_SIZE: f32 = 15.0;
const BODY_LINE: f32 = 23.0;
const BODY_LINES: usize = 6;
const BODY_COLS: usize = 70;
const CAPTION_LINE: f32 = 18.0;

fn chord_slot() -> &'static Mutex<String> {
    static CHORD: OnceLock<Mutex<String>> = OnceLock::new();
    CHORD.get_or_init(|| Mutex::new(default_chord()))
}

fn default_chord() -> String {
    crate::shortcut::chord(&crate::shortcut::parse(crate::shortcut::DEFAULT))
}

pub fn set_chord(chord: &str) {
    if let Ok(mut slot) = chord_slot().lock() {
        *slot = chord.to_string();
    }
}

fn chord() -> String {
    chord_slot()
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_else(|_| default_chord())
}

pub fn popup<S: Host + 'static>(state: &State, dark: bool) -> El {
    let k = rune_theme_opencode::kit(dark);
    let ink = ink_of(k, dark);
    match state {
        State::Review(review) => review_card::<S>(review, &ink, k),
        State::Checking => checking_card(k),
        State::NoIssues => no_issues_card(k),
        State::Error(message) => error_card(&ink, k, message),
    }
}

#[derive(Clone, Copy)]
struct Ink {
    faint: Color,
    inserted: Color,
    tint: Color,
}

fn ink_of(k: &Kit, dark: bool) -> Ink {
    let inserted = if dark {
        k.c.success.fg
    } else {
        k.c.success.fg.mix(k.c.text_base, 0.45)
    };
    Ink {
        faint: k.c.text_faint.mix(k.c.text_muted, 0.45),
        inserted,
        tint: k.alpha(inserted, if dark { 0.12 } else { 0.2 }),
    }
}

fn card(k: &Kit) -> El {
    let mut card = col()
        .key("mend-popup")
        .w(CARD_W)
        .padding(CARD_PADDING)
        .gap(11.0)
        .radius(CARD_RADIUS)
        .continuous_corners()
        .clip_rounded(CARD_RADIUS)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_muted);
    for shadow in k.shadow_layers(&k.elevation.overlay) {
        card = card.box_shadow(shadow);
    }
    card
}

fn compact(k: &Kit) -> El {
    let mut card = row()
        .key("mend-popup")
        .padding(14.0)
        .gap(10.0)
        .items_center()
        .radius(CARD_RADIUS)
        .continuous_corners()
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_muted);
    for shadow in k.shadow_layers(&k.elevation.overlay) {
        card = card.box_shadow(shadow);
    }
    card
}

fn review_card<S: Host + 'static>(review: &Review, ink: &Ink, k: &Kit) -> El {
    let mut body = card(k)
        .child(header(review, k))
        .child(text_area(review, ink, k));
    if let Some(detail) = detail::<S>(review, ink, k) {
        body = body.child(hairline(k)).child(detail);
    }
    body
}

fn hairline(k: &Kit) -> El {
    el().key("mend-rule")
        .w_full()
        .h(1.0)
        .fill(k.c.border_muted)
        .a11y_hidden()
}

fn header(review: &Review, k: &Kit) -> El {
    let mark = icon(&icons::CIRCLE_CHECK_BOLD, 13.0)
        .key("mend-mark")
        .color(k.c.success.fg);
    let name = text("Mend")
        .key("mend-name")
        .font(TextStyle::new(12.0, 600.0).lh(16.0))
        .color(k.c.text_base);
    let status = text(review.summary())
        .key("mend-summary")
        .font(k.ty.caption())
        .color(k.c.text_muted);
    let left = row()
        .items_center()
        .gap(8.0)
        .child(row().items_center().gap(5.0).child(mark).child(name))
        .child(status);
    let right = row()
        .items_center()
        .gap(10.0)
        .child(hint("Enter", "Apply", k))
        .child(hint("Esc", "Cancel", k));
    row()
        .w_full()
        .items_center()
        .justify_between()
        .child(left)
        .child(right)
}

fn hint(key: &str, label: &str, k: &Kit) -> El {
    row()
        .key(format!("hint-{key}"))
        .items_center()
        .gap(5.0)
        .child(keycap(key, k))
        .child(text(label).font(k.ty.caption()).color(k.c.text_muted))
}

fn keycap(label: &str, k: &Kit) -> El {
    text(label)
        .font(TextStyle::new(10.5, 500.0).lh(13.0))
        .color(k.c.text_base.mix(k.c.text_muted, 0.3))
        .px(5.0)
        .py(2.0)
        .radius(4.0)
        .continuous_corners()
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
}

struct Diff {
    text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Option<Color>)>,
    boxes: Vec<(Range<usize>, SpanBox)>,
}

impl Diff {
    fn new() -> Self {
        Diff {
            text: String::new(),
            spans: Vec::new(),
            strikes: Vec::new(),
            boxes: Vec::new(),
        }
    }
}

pub(crate) fn diff_el(
    key: &str,
    fragments: &[Fragment],
    font: TextStyle,
    ink: Color,
    k: &Kit,
) -> El {
    let mut diff = Diff::new();
    let marks = ink_of(k, k.c.bg_base.luminance() < 0.5);
    for fragment in fragments {
        word(&mut diff, fragment, &marks, k);
    }
    text(diff.text)
        .key(key)
        .font(font)
        .color(ink)
        .wrap()
        .spans(diff.spans)
        .strikes(diff.strikes)
        .span_boxes(diff.boxes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    start: usize,
    end: usize,
    above: usize,
    below: usize,
}

fn lines(source: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, ch) in source.char_indices() {
        if ch == '\n' {
            out.push(start..at);
            start = at + 1;
        }
    }
    out.push(start..source.len());
    out
}

fn rows(source: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for line in lines(source) {
        if line.is_empty() {
            out.push(line);
            continue;
        }
        let mut start = line.start;
        loop {
            let rest = &source[start..line.end];
            if rest.chars().count() <= BODY_COLS {
                out.push(start..line.end);
                break;
            }
            let cut = rest
                .char_indices()
                .nth(BODY_COLS)
                .map_or(line.end, |(at, _)| start + at);
            let end = match source[start..cut].rfind(' ') {
                Some(at) if start + at > start => start + at,
                _ => cut,
            };
            out.push(start..end);
            start = end;
            while start < line.end && source.as_bytes()[start] == b' ' {
                start += 1;
            }
            if start >= line.end {
                break;
            }
        }
    }
    out
}

fn window(review: &Review) -> Window {
    let source = review.original();
    let rows = rows(source);
    let focus = review
        .focused()
        .map_or(0, |change| change.range.start)
        .min(source.len());
    let row = rows.iter().position(|row| row.end >= focus).unwrap_or(0);
    if rows.len() <= BODY_LINES {
        return Window {
            start: 0,
            end: source.len(),
            above: 0,
            below: 0,
        };
    }
    let mut first = row.saturating_sub(1).min(rows.len() - BODY_LINES);
    let mut last = first + BODY_LINES - 1;
    for _ in 0..rows.len() {
        let mut grown = false;
        for change in review.changes() {
            let start = change.range.start.min(source.len());
            let end = change.range.end.min(source.len());
            if start < rows[first].start && end > rows[first].start && first > 0 {
                first -= 1;
                grown = true;
            }
            if end > rows[last].end && start < rows[last].end && last + 1 < rows.len() {
                last += 1;
                grown = true;
            }
        }
        if !grown {
            break;
        }
    }
    Window {
        start: rows[first].start,
        end: rows[last].end,
        above: first,
        below: rows.len() - 1 - last,
    }
}

fn diff(review: &Review, window: Window, ink: &Ink, k: &Kit) -> Diff {
    let source = review.original();
    let mut diff = Diff::new();
    let mut at = window.start;
    let mut spliced = false;
    for (index, change) in review.changes().iter().enumerate() {
        let start = change.range.start.min(source.len());
        let end = change.range.end.min(source.len());
        if start < at || end < start || end > window.end {
            continue;
        }
        if !source.is_char_boundary(start) || !source.is_char_boundary(end) {
            continue;
        }
        let segment = &source[at..start];
        if spliced {
            separate(&mut diff.text, segment);
        }
        diff.text.push_str(segment);
        spliced = false;
        let from = diff.text.len();
        at = end;
        match change.choice {
            Choice::Option(_) => {
                for fragment in change.diff() {
                    word(&mut diff, &fragment, ink, k);
                }
                spliced = true;
            }
            Choice::Keep if change.pending() => {
                diff.text.push_str(&change.original);
                diff.spans
                    .push(Span::new(from, diff.text.len()).underline(k.c.warning.icon));
            }
            Choice::Keep => {
                diff.text.push_str(&change.original);
                diff.spans
                    .push(Span::new(from, diff.text.len()).underline(k.c.border_strong));
            }
        }
        if index == review.focus() {
            diff.boxes.push((
                from..diff.text.len(),
                SpanBox::new()
                    .bg(k.alpha(k.c.text_base, 0.05))
                    .border(k.c.border_focus, 1.5)
                    .pad_x(2.0, 2.0)
                    .radius(4.0),
            ));
        }
    }
    let tail = &source[at..window.end];
    if spliced {
        separate(&mut diff.text, tail);
    }
    diff.text.push_str(tail);
    diff
}

fn separate(text: &mut String, segment: &str) {
    let glued = text.chars().next_back().is_some_and(char::is_alphanumeric)
        && segment.chars().next().is_some_and(char::is_alphanumeric);
    if glued {
        text.push(' ');
    }
}

fn word(diff: &mut Diff, fragment: &Fragment, ink: &Ink, k: &Kit) {
    separate(&mut diff.text, &fragment.text);
    let start = diff.text.len();
    diff.text.push_str(&fragment.text);
    let end = diff.text.len();
    match fragment.piece {
        Piece::Kept => {}
        Piece::Removed => {
            diff.spans
                .push(Span::new(start, end).color(k.c.danger.fg.alpha(0.85)));
            diff.strikes
                .push((start, end, Some(k.c.danger.fg.alpha(0.55))));
        }
        Piece::Inserted => {
            diff.spans
                .push(Span::new(start, end).color(ink.inserted).bg(ink.tint, 4.0));
        }
    }
}

fn text_area(review: &Review, ink: &Ink, k: &Kit) -> El {
    let window = window(review);
    let diff = diff(review, window, ink, k);
    let body = text(diff.text)
        .key("mend-text")
        .font(TextStyle::new(BODY_SIZE, 420.0).lh(BODY_LINE))
        .color(k.c.text_base)
        .wrap()
        .spans(diff.spans)
        .strikes(diff.strikes)
        .span_boxes(diff.boxes);
    let mut area = col()
        .key("mend-body")
        .w_full()
        .shrink()
        .min_h(0.0)
        .gap(2.0)
        .max_h(BODY_LINE * BODY_LINES as f32 + CAPTION_LINE * 2.0 + 6.0)
        .scroll(ScrollSpec::default());
    if window.above > 0 {
        area = area.child(caption(
            ink,
            "mend-earlier",
            &icons::ARROW_UP,
            &above(review, window),
        ));
    }
    area = area.child(body);
    if window.below > 0 {
        area = area.child(caption(
            ink,
            "mend-more",
            &icons::CHEVRON_DOWN,
            &below(review, window),
        ));
    }
    area
}

fn caption(ink: &Ink, key: &str, glyph: &'static Icon, label: &str) -> El {
    row()
        .key(key)
        .items_center()
        .gap(4.0)
        .child(icon(glyph, 11.0).color(ink.faint))
        .child(
            text(label.to_string())
                .font(TextStyle::new(11.0, 500.0).lh(13.0))
                .color(ink.faint),
        )
}

fn above(review: &Review, window: Window) -> String {
    let hidden = review
        .changes()
        .iter()
        .filter(|change| change.range.end <= window.start && counted(change))
        .count();
    hidden_lines(window.above, "earlier", hidden)
}

fn below(review: &Review, window: Window) -> String {
    let hidden = review
        .changes()
        .iter()
        .filter(|change| change.range.start >= window.end && counted(change))
        .count();
    hidden_lines(window.below, "more", hidden)
}

fn counted(change: &Change) -> bool {
    change.pending() || change.replacement().is_some()
}

fn hidden_lines(lines: usize, side: &str, changes: usize) -> String {
    let lines = if lines == 1 {
        format!("1 {side} line")
    } else {
        format!("{lines} {side} lines")
    };
    match changes {
        0 => lines,
        1 => format!("{lines} · 1 change"),
        n => format!("{lines} · {n} changes"),
    }
}

fn detail<S: Host + 'static>(review: &Review, ink: &Ink, k: &Kit) -> Option<El> {
    let change = review.focused()?;
    let kind = text(change.label().to_uppercase())
        .key("mend-kind")
        .font(TextStyle::new(10.0, 600.0).lh(13.0).tracking(0.7))
        .color(ink.faint);
    let message = text(plain(&change.message))
        .key("mend-message")
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .wrap();

    let mut head = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(kind);
    if review.changes().len() > 1 {
        head = head.child(hint("Tab", "Next change", k));
    }

    let mut chips = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .shrink()
        .min_w(0.0);
    for (option, with) in change.options.iter().enumerate() {
        let label = if with.is_empty() {
            "Remove".to_string()
        } else {
            with.clone()
        };
        let selected = change.choice == Choice::Option(option);
        let chip = chip(
            k,
            format!("chip-{option}"),
            (option + 1).to_string(),
            label,
            selected,
        )
        .on_press(move |s: &mut S| {
            if let Some(review) = s.popup_state().review_mut() {
                review.choose(option);
            }
        });
        chips = chips.child(chip);
    }
    if !change.options.is_empty() {
        let selected = change.choice == Choice::Keep;
        chips = chips.child(
            chip(
                k,
                "chip-keep".to_string(),
                "0".to_string(),
                "Keep original".to_string(),
                selected,
            )
            .on_press(|s: &mut S| {
                if let Some(review) = s.popup_state().review_mut() {
                    review.keep();
                }
            }),
        );
    }
    let mut footer = col().w_full().gap(6.0).child(chips);

    if change.spelling {
        footer = footer.child(
            row().w_full().items_center().gap(6.0).child(
                chip(
                    k,
                    "chip-add".to_string(),
                    "A".to_string(),
                    "Add to dictionary".to_string(),
                    false,
                )
                .on_press(|s: &mut S| {
                    let outcome = s
                        .popup_state()
                        .review_mut()
                        .map(|review| review.key(Key::AddWord));
                    if let Some(outcome) = outcome {
                        s.outcome(outcome);
                    }
                }),
            ),
        );
    }

    Some(
        col()
            .key("mend-detail")
            .w_full()
            .gap(6.0)
            .child(head)
            .child(message)
            .child(footer),
    )
}

fn chip(k: &Kit, key: String, legend: String, label: String, selected: bool) -> El {
    let (label_ink, fill, border) = if selected {
        (
            k.c.text_base,
            k.alpha(k.c.text_base, 0.08),
            k.c.border_strong,
        )
    } else {
        (k.c.text_muted, Color::TRANSPARENT, k.c.border_muted)
    };
    row()
        .key(key)
        .items_center()
        .gap(6.0)
        .px(7.0)
        .py(4.0)
        .radius(6.0)
        .continuous_corners()
        .fill(fill)
        .border(1.0, border)
        .shrink()
        .min_w(0.0)
        .child(
            text(legend)
                .font(TextStyle::new(10.0, 560.0).lh(13.0))
                .color(k.c.text_base.mix(k.c.text_muted, 0.3))
                .px(4.0)
                .py(1.0)
                .radius(3.0)
                .continuous_corners()
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_muted),
        )
        .child(
            text(label)
                .font(TextStyle::new(11.5, 480.0).lh(15.0))
                .color(label_ink)
                .truncate(),
        )
}

fn checking_card(k: &Kit) -> El {
    compact(k)
        .child(
            rune_kit::Loader::new()
                .size(14.0)
                .color(k.c.icon_muted)
                .build(k),
        )
        .child(
            text("Checking...")
                .key("mend-checking")
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
}

fn no_issues_card(k: &Kit) -> El {
    compact(k)
        .child(
            icon(&icons::CIRCLE_CHECK_BOLD, 16.0)
                .key("mend-no-issues-mark")
                .color(k.c.success.fg),
        )
        .child(
            col()
                .gap(1.0)
                .child(
                    text("Looks good")
                        .key("mend-no-issues")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text("Nothing to change")
                        .font(k.ty.caption())
                        .color(k.c.text_muted),
                ),
        )
}

fn error_card(ink: &Ink, k: &Kit, message: &str) -> El {
    compact(k)
        .child(
            icon(&icons::WARNING, 16.0)
                .key("mend-error-mark")
                .color(k.c.warning.icon),
        )
        .child(
            col()
                .gap(4.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(sentence(message))
                        .key("mend-error")
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(
                    row()
                        .key("mend-retry")
                        .items_center()
                        .gap(6.0)
                        .child(keycap(&chord(), k))
                        .child(text("Try again").font(k.ty.caption()).color(ink.faint)),
                ),
        )
}

fn sentence(message: &str) -> String {
    let trimmed = message.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str().strip_suffix('.').unwrap_or(chars.as_str());
    format!("{}{rest}", first.to_uppercase())
}

fn plain(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for ch in message.chars() {
        if ch != '`' && ch != '*' {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mend_core::{Checker, Format};
    use rune::{Cx, Env, Runtime};

    const SAMPLE: &str = "I have 25 years and I work with software since 2019. The people is very excited about the new release. Can I make a question? I have a doubt about the API. Yesterday I go to the meetup and I talk with alot of devs.";

    const LONG: &str = "I start to work with software in 2016 and I learn alot since then.\nThe people from my team is very kind with me every day.\nI have a doubt about the deploy, can I make a question?\nYesterday I go to the meetup and I talk with many devs.\nI has two years of experience with the Python language.\nWe discuss about the architecture for almost two hours.\nI am working here since 2019 and I like very much the team.\nPlease send the document for me until tomorrow morning.\nThe project is more better now than the first version.\nI dont know if the test are passing in the CI.\nCan you explain me how the cache work in this service?\nThanks for the help, I apreciate your patience with me.";

    struct App {
        state: State,
        dark: bool,
    }

    impl Host for App {
        fn popup_state(&mut self) -> &mut State {
            &mut self.state
        }
    }

    fn app(dark: bool) -> App {
        let issues = Checker::new().check(SAMPLE, Format::Plain);
        App {
            state: State::checked(SAMPLE, issues),
            dark,
        }
    }

    fn view(s: &App, _: &mut Cx<App>) -> El {
        col()
            .w_full()
            .h_full()
            .items_center()
            .justify_end()
            .pb(20.0)
            .child(popup::<App>(&s.state, s.dark))
    }

    fn review_of(text: &str) -> Review {
        Review::new(text, Checker::new().check(text, Format::Plain))
    }

    fn encode(x: f32) -> f32 {
        if x <= 0.0031308 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    }

    fn decode(x: f32) -> f32 {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    }

    fn over(ink: Color, behind: Color) -> Color {
        let mix = |a: f32, b: f32| decode(encode(a) * ink.a + encode(b) * (1.0 - ink.a));
        Color {
            r: mix(ink.r, behind.r),
            g: mix(ink.g, behind.g),
            b: mix(ink.b, behind.b),
            a: 1.0,
        }
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (high, low) = if a.luminance() > b.luminance() {
            (a.luminance(), b.luminance())
        } else {
            (b.luminance(), a.luminance())
        };
        (high + 0.05) / (low + 0.05)
    }

    #[test]
    fn the_review_renders_a_card_with_its_text_and_chips() {
        for dark in [true, false] {
            let mut rt = Runtime::new(app(dark), view, (620.0, 420.0), Env::new(dark, 2.0));
            rt.frame(0.0);
            assert!(rt.find("mend-popup").is_some(), "the card draws");
            assert!(rt.find("mend-text").is_some(), "the diff draws");
            assert!(rt.find("mend-mark").is_some(), "the header mark draws");
            assert!(rt.find("mend-kind").is_some(), "the detail row draws");
            assert!(
                rt.state
                    .state
                    .review()
                    .is_some_and(|review| !review.changes().is_empty())
            );
            let ([_, _, w, h], _) = rt.presented("mend-popup").expect("the card has a box");
            assert!((w - 560.0).abs() < 1.0, "the card is 560 wide: {w}");
            assert!(h > 40.0, "the card fits its content: {h}");
        }
    }

    #[test]
    fn the_body_never_glues_a_removed_word_to_an_inserted_one() {
        let k = rune_theme_opencode::kit(true);
        let marks = ink_of(k, true);
        let mut review = review_of(SAMPLE);
        for index in 0..review.changes().len() {
            review.focus_change(index);
            review.choose(0);
        }
        let body = diff(&review, window(&review), &marks, k).text;
        assert!(body.starts_with("I have am 25 years old and"), "{body}");
        assert!(!body.starts_with(' '), "no leading gap: {body:?}");
        assert!(body.contains("people is are very excited"), "{body}");
        assert!(body.contains("make ask a question"), "{body}");
        assert!(body.contains("go went to the meetup"), "{body}");
        assert!(body.contains("alot a lot of devs"), "{body}");
    }

    #[test]
    fn a_long_selection_draws_the_lines_around_the_focused_change() {
        let mut review = review_of(LONG);
        assert!(review.changes().len() > 2, "the sample has several changes");
        review.focus_change(0);
        let out = window(&review);
        assert_eq!(
            (out.start, out.above),
            (0, 0),
            "the first focus starts at the top"
        );
        assert!(out.below > 0, "the tail is hidden: {out:?}");
        let k = rune_theme_opencode::kit(true);
        let body = diff(&review, out, &ink_of(k, true), k).text;
        assert!(body.contains("I start to work with software"), "{body}");
    }

    #[test]
    fn the_window_follows_the_focus_so_every_change_stays_visible() {
        let mut review = review_of(LONG);
        let count = review.changes().len();
        for index in 0..count {
            review.focus_change(index);
            let out = window(&review);
            let change = &review.changes()[index];
            assert!(
                out.start <= change.range.start && change.range.end <= out.end,
                "change {index} ({:?}) is outside {}..{}",
                change.original,
                out.start,
                out.end
            );
            let shown = rows(&review.original()[out.start..out.end]).len();
            assert!(shown <= BODY_LINES, "the window stays short: {shown} rows");
        }
    }

    #[test]
    fn a_long_paragraph_scrolls_instead_of_ending_mid_sentence() {
        let paragraph = "I start to work with software in 2016 and I learn alot since then, and the people from my team is very kind with me every day, so I have a doubt about the deploy and I want to make a question about it before the release, because yesterday I go to the meetup and I talk with many devs that use the same stack as us and they told me the project is more better now than the first version we shipped to production last year, and I dont know if the test are passing in the CI right now";
        let mut review = review_of(paragraph);
        assert!(
            review.changes().len() > 2,
            "the paragraph has several changes"
        );
        let whole = rows(paragraph).len();
        assert!(
            whole > BODY_LINES,
            "the paragraph is taller than the card: {whole} rows"
        );
        review.focus_change(0);
        let first = window(&review);
        assert_eq!(
            (first.start, first.above),
            (0, 0),
            "a focus on the first change starts at the top"
        );
        assert!(first.end < paragraph.len(), "the tail is hidden");
        assert!(
            first.below > 0,
            "the card says how much it hides: {first:?}"
        );
        let last = review.changes().len() - 1;
        review.focus_change(last);
        let out = window(&review);
        let change = &review.changes()[last];
        assert!(
            out.start <= change.range.start && change.range.end <= out.end,
            "the last change is in view"
        );
        assert!(
            out.above > 0,
            "the opening of the paragraph is hidden: {out:?}"
        );
    }

    #[test]
    fn the_last_change_scrolls_the_window_to_the_tail_of_the_selection() {
        let mut review = review_of(LONG);
        let last = review.changes().len() - 1;
        review.focus_change(last);
        let out = window(&review);
        assert!(out.above > 0, "earlier lines are hidden: {out:?}");
        assert_eq!(out.below, 0, "nothing is hidden below: {out:?}");
        assert_eq!(out.end, review.original().len());
    }

    #[test]
    fn a_selection_that_fits_is_drawn_whole_without_captions() {
        let review = review_of(SAMPLE);
        let out = window(&review);
        assert_eq!((out.above, out.below), (0, 0), "nothing is hidden: {out:?}");
        assert_eq!(out.end, review.original().len());
        let mut state = State::checked(LONG, Checker::new().check(LONG, Format::Plain));
        state.review_mut().expect("a review").focus_change(0);
        let mut rt = Runtime::new(
            App { state, dark: true },
            view,
            (620.0, 560.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        assert!(
            rt.find("mend-more").is_some(),
            "a clipped selection says how much it hides"
        );
        assert!(
            rt.find("mend-earlier").is_none(),
            "the first focus hides nothing above"
        );
    }

    #[test]
    fn the_captions_count_the_changes_the_window_hides() {
        let review = review_of(LONG);
        let out = window(&review);
        let below = below(&review, out);
        let hidden = review
            .changes()
            .iter()
            .filter(|change| change.range.start >= out.end && counted(change))
            .count();
        assert!(hidden > 0, "the tail holds changes: {below}");
        assert!(below.contains(&format!("{hidden} change")), "{below}");
        assert!(
            below.starts_with(&format!("{} more line", out.below)),
            "{below}"
        );
    }

    #[test]
    fn a_gap_is_only_drawn_between_two_words() {
        let mut text = String::from("Hello");
        separate(&mut text, ",");
        assert_eq!(text, "Hello", "no space is invented before a comma");
        let mut text = String::from("Hello,");
        separate(&mut text, "world");
        assert_eq!(text, "Hello,", "punctuation next to a word stays glued");
        let mut text = String::from("go");
        separate(&mut text, "went");
        assert_eq!(text, "go ", "a struck word and its replacement stay apart");
        let mut text = String::from("hello ");
        separate(&mut text, "world");
        assert_eq!(text, "hello ", "the space that is there is enough");
    }

    #[test]
    fn a_punctuation_fix_reads_exactly_like_the_text_enter_pastes() {
        for (text, wanted) in [
            ("Hello,world and welcome.", "Hello, world and welcome."),
            ("Hello, world and welcome.", "Hello, world and welcome."),
        ] {
            let review = review_of(text);
            let k = rune_theme_opencode::kit(true);
            let body = diff(&review, window(&review), &ink_of(k, true), k).text;
            assert_eq!(body, wanted, "{text}");
            assert_eq!(body, review.result_text(), "{text}");
        }
    }

    #[test]
    fn the_faint_labels_and_the_inserted_green_reach_aa_contrast() {
        for dark in [true, false] {
            let k = rune_theme_opencode::kit(dark);
            let marks = ink_of(k, dark);
            let faint = contrast(k.c.bg_base, marks.faint);
            assert!(
                faint >= 4.5,
                "faint {} on the card is {faint:.2}:1",
                marks.faint.hex()
            );
            let behind = over(marks.tint, k.c.bg_base);
            let inserted = contrast(behind, marks.inserted);
            assert!(
                inserted >= 4.5,
                "inserted {} on {} is {inserted:.2}:1",
                marks.inserted.hex(),
                behind.hex()
            );
        }
    }

    #[test]
    fn the_option_chips_show_their_key_as_a_separate_legend() {
        let mut rt = Runtime::new(app(true), view, (620.0, 420.0), Env::new(true, 2.0));
        rt.frame(0.0);
        for key in ["chip-0", "chip-keep"] {
            let ([_, _, w, h], _) = rt.presented(key).expect("the chip draws");
            assert!(w > 40.0 && h > 12.0, "{key} holds its keycap: {w}x{h}");
        }
        assert!(
            rt.find("hint-Tab").is_some(),
            "the tab hint is a keycap row"
        );
    }

    fn one_suggestion(text: &str, word: &str, suggestion: &str) -> State {
        let at = text.find(word).expect("the word is in the text");
        let kind = Checker::new().check("This is an test.", Format::Plain)[0].kind;
        State::checked(
            text,
            vec![mend_core::Issue {
                range: at..at + word.len(),
                original: word.to_string(),
                replacements: vec![suggestion.to_string()],
                kind,
                message: "Did you mean this one?".to_string(),
                rule: "SpellCheck".to_string(),
                proper: false,
                not_english: false,
                suggested_only: false,
            }],
        )
    }

    #[test]
    fn a_very_long_suggestion_is_cut_instead_of_running_out_of_the_card() {
        let text = "I have a doubt about the API.";
        let mut state = one_suggestion(
            text,
            "doubt",
            "a suggestion so long that it would never fit on one chip inside the card, because the model likes to rewrite whole sentences and this one keeps going and going and going without a single break in sight",
        );
        state.review_mut().expect("a review").focus_change(0);
        let mut rt = Runtime::new(
            App { state, dark: true },
            view,
            (620.0, 420.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let ([card_x, _, card_w, _], _) = rt.presented("mend-popup").expect("the card draws");
        let ([x, _, w, h], _) = rt.presented("chip-0").expect("the chip draws");
        assert!(
            x >= card_x && x + w <= card_x + card_w,
            "the chip stays inside the card: {x}+{w} in {card_x}+{card_w}"
        );
        assert!(w > 40.0 && h > 12.0, "the chip holds its keycap: {w}x{h}");
    }

    #[test]
    fn the_dictionary_chip_draws_inside_the_card_on_a_row_of_its_own() {
        const MISSPELLED: &str = "I apreciate your patience with me. The sentense is not correct.";
        let issues = Checker::new().check(MISSPELLED, Format::Plain);
        let mut state = State::checked(MISSPELLED, issues);
        let review = state.review_mut().expect("the sample has a review");
        let index = review
            .changes()
            .iter()
            .position(|change| change.spelling)
            .expect("a spelling change");
        review.focus_change(index);
        let mut rt = Runtime::new(
            App { state, dark: false },
            view,
            (620.0, 560.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        let ([card_x, card_y, card_w, card_h], _) =
            rt.presented("mend-popup").expect("the card draws");
        let ([x, y, w, h], _) = rt.presented("chip-add").expect("the dictionary chip draws");
        assert!(w > 40.0 && h > 12.0, "the chip holds its keycap: {w}x{h}");
        assert!(
            x >= card_x && y >= card_y && x + w <= card_x + card_w && y + h <= card_y + card_h,
            "the chip sits inside the card: {x},{y} {w}x{h} in {card_x},{card_y} {card_w}x{card_h}"
        );
    }

    #[test]
    fn the_retry_keycap_names_the_chord_the_shell_recorded() {
        let before = chord();
        set_chord("Ctrl+Alt+Shift+J");
        assert_eq!(chord(), "Ctrl+Alt+Shift+J", "the card names the live chord");
        let app = App {
            state: State::Error("the clipboard is busy".to_string()),
            dark: true,
        };
        let mut rt = Runtime::new(app, view, (620.0, 240.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let ([card_x, _, card_w, _], _) = rt.presented("mend-popup").expect("the card draws");
        let ([x, _, w, _], _) = rt.presented("mend-retry").expect("the retry hint draws");
        assert!(
            x >= card_x && x + w <= card_x + card_w,
            "a long chord keeps the hint inside the card: {x}+{w} in {card_x}+{card_w}"
        );
        set_chord(&before);
        assert_eq!(chord(), before, "the chord the shell had is put back");
    }

    #[test]
    fn the_error_card_names_the_retry_chord_in_one_line() {
        for message in ["Nothing selected", "the clipboard is busy"] {
            let app = App {
                state: State::Error(message.to_string()),
                dark: true,
            };
            let mut rt = Runtime::new(app, view, (620.0, 240.0), Env::new(true, 2.0));
            rt.frame(0.0);
            assert!(rt.find("mend-error").is_some());
            assert!(
                rt.find("mend-retry").is_some(),
                "the card says how to retry"
            );
        }
        assert_eq!(sentence("the clipboard is busy."), "The clipboard is busy");
        assert_eq!(
            sentence("  Select some text first "),
            "Select some text first"
        );
    }

    #[test]
    fn pressing_an_option_chip_chooses_it_in_the_model() {
        let mut app = app(true);
        let focused = app
            .state
            .review_mut()
            .and_then(|review| {
                let index = review
                    .changes()
                    .iter()
                    .position(|change| change.options.len() > 1)?;
                review.focus_change(index);
                Some(index)
            })
            .expect("the sample offers a choice");
        let mut rt = Runtime::new(app, view, (620.0, 420.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let (x, y) = rt.find("chip-1").expect("the second option has a chip");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        let review = rt.state.state.review().expect("still a review");
        assert_eq!(review.changes()[focused].choice, Choice::Option(1));
    }

    #[test]
    fn a_long_error_wraps_inside_the_card_instead_of_running_out_of_it() {
        let message = "Could not read the selected text because the clipboard is still owned by another application that is not answering the request for its contents";
        let app = App {
            state: State::Error(message.to_string()),
            dark: true,
        };
        let mut rt = Runtime::new(app, view, (620.0, 420.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let ([card_x, _, card_w, _], _) = rt.presented("mend-popup").expect("the card draws");
        assert!(
            card_x >= 0.0 && card_x + card_w <= 620.0,
            "the card overflows the window: {card_x} + {card_w}"
        );
        let ([x, _, w, h], _) = rt.presented("mend-error").expect("the message draws");
        assert!(h > 20.0, "the message takes more than one line: {h}");
        assert!(
            x >= card_x && x + w <= card_x + card_w,
            "the message stays inside the card: {x} + {w}"
        );
    }

    #[test]
    fn the_compact_states_render_without_a_review() {
        for state in [
            State::NoIssues,
            State::Checking,
            State::Error("Nothing selected".to_string()),
        ] {
            let app = App { state, dark: true };
            let mut rt = Runtime::new(app, view, (620.0, 240.0), Env::new(true, 2.0));
            rt.frame(0.0);
            assert!(rt.find("mend-popup").is_some());
        }
    }
}
