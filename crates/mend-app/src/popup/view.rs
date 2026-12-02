use std::ops::Range;

use rune::{Color, El, ScrollSpec, Span, SpanBox, TextStyle, col, el, icon, row, text};
use rune_kit::Kit;
use rune_theme_opencode::icons;

use super::{Choice, Fragment, Host, Key, Piece, Review, State};

const CARD_W: f32 = 560.0;
const CARD_RADIUS: f32 = 14.0;
const CARD_PADDING: f32 = 14.0;
const BODY_SIZE: f32 = 15.0;
const BODY_LINE: f32 = 23.0;
const BODY_LINES: f32 = 8.0;

pub fn popup<S: Host + 'static>(state: &State, dark: bool) -> El {
    let k = rune_theme_opencode::kit(dark);
    match state {
        State::Review(review) => review_card::<S>(review, k),
        State::Checking => checking_card(k),
        State::NoIssues => no_issues_card(k),
        State::Error(message) => error_card(k, message),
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

fn review_card<S: Host + 'static>(review: &Review, k: &Kit) -> El {
    let mut body = card(k).child(header(review, k)).child(text_area(review, k));
    if let Some(detail) = detail::<S>(review, k) {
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
    for fragment in fragments {
        word(&mut diff, fragment, k);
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

fn diff(review: &Review, k: &Kit) -> Diff {
    let source = review.original();
    let mut diff = Diff::new();
    let mut at = 0usize;
    let mut spliced = false;
    for (index, change) in review.changes().iter().enumerate() {
        let start = change.range.start.min(source.len());
        let end = change.range.end.min(source.len());
        if start < at || end < start {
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
                    word(&mut diff, &fragment, k);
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
    let tail = &source[at.min(source.len())..];
    if spliced {
        separate(&mut diff.text, tail);
    }
    diff.text.push_str(tail);
    diff
}

fn separate(text: &mut String, segment: &str) {
    let glued = text
        .chars()
        .next_back()
        .is_some_and(|last| !last.is_whitespace())
        && segment
            .chars()
            .next()
            .is_some_and(|first| !first.is_whitespace());
    if glued {
        text.push(' ');
    }
}

fn word(diff: &mut Diff, fragment: &Fragment, k: &Kit) {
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
            diff.spans.push(
                Span::new(start, end)
                    .color(k.c.success.fg)
                    .bg(k.alpha(k.c.success.fg, 0.16), 4.0),
            );
        }
    }
}

fn text_area(review: &Review, k: &Kit) -> El {
    let diff = diff(review, k);
    let body = text(diff.text)
        .key("mend-text")
        .font(TextStyle::new(BODY_SIZE, 420.0).lh(BODY_LINE))
        .color(k.c.text_base)
        .wrap()
        .spans(diff.spans)
        .strikes(diff.strikes)
        .span_boxes(diff.boxes);
    col()
        .key("mend-body")
        .w_full()
        .shrink()
        .min_h(0.0)
        .max_h(BODY_LINE * BODY_LINES + 4.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn detail<S: Host + 'static>(review: &Review, k: &Kit) -> Option<El> {
    let change = review.focused()?;
    let kind = text(change.label().to_uppercase())
        .key("mend-kind")
        .font(TextStyle::new(10.0, 600.0).lh(13.0).tracking(0.7))
        .color(k.c.text_faint);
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
        head = head.child(
            text("Tab next change")
                .key("mend-tab-hint")
                .font(k.ty.caption())
                .color(k.c.text_faint),
        );
    }

    let mut chips = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .shrink()
        .min_w(0.0);
    for (option, with) in change.options.iter().enumerate() {
        let label = format!(
            "{} {}",
            option + 1,
            if with.is_empty() {
                "remove"
            } else {
                with.as_str()
            }
        );
        let selected = change.choice == Choice::Option(option);
        let chip = chip(k, format!("chip-{option}"), label, selected).on_press(move |s: &mut S| {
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
                "0 keep original".to_string(),
                selected,
            )
            .on_press(|s: &mut S| {
                if let Some(review) = s.popup_state().review_mut() {
                    review.keep();
                }
            }),
        );
    }
    if change.spelling {
        chips = chips.child(
            chip(
                k,
                "chip-add".to_string(),
                "A add to dictionary".to_string(),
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
        );
    }

    let footer = row().w_full().items_center().gap(12.0).child(chips);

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

fn chip(k: &Kit, key: String, label: String, selected: bool) -> El {
    let (ink, fill, border) = if selected {
        (
            k.c.text_base,
            k.alpha(k.c.text_base, 0.08),
            k.c.border_strong,
        )
    } else {
        (k.c.text_muted, Color::TRANSPARENT, k.c.border_muted)
    };
    text(label)
        .key(key)
        .font(TextStyle::new(11.5, 480.0).lh(15.0))
        .color(ink)
        .px(8.0)
        .py(4.0)
        .radius(6.0)
        .continuous_corners()
        .fill(fill)
        .border(1.0, border)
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

fn error_card(k: &Kit, message: &str) -> El {
    compact(k)
        .child(
            icon(&icons::WARNING, 16.0)
                .key("mend-error-mark")
                .color(k.c.warning.icon),
        )
        .child(
            col()
                .gap(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(message.to_string())
                        .key("mend-error")
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(
                    text("Select the text again and retry")
                        .font(k.ty.caption())
                        .color(k.c.text_muted),
                ),
        )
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
        let issues = Checker::new().check(SAMPLE, Format::Plain);
        let review = Review::new(SAMPLE, issues);
        let body = diff(&review, k).text;
        assert!(body.starts_with("I have am 25 years old and"), "{body}");
        assert!(!body.starts_with(' '), "no leading gap: {body:?}");
        assert!(body.contains("people is are very excited"), "{body}");
        assert!(body.contains("make ask a question"), "{body}");
        assert!(body.contains("go went to the meetup"), "{body}");
        assert!(body.contains("alot a lot of devs"), "{body}");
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
