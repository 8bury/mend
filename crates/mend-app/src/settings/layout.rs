use rune::{Color, El, Icon, TextStyle, col, el, icon, row, text};
use rune_kit::Kit;

pub const GUTTER: f32 = 32.0;
pub const ROW_PX: f32 = 16.0;
pub const SECTION_GAP: f32 = 20.0;
pub const LABEL_GAP: f32 = 8.0;
pub const LABEL_LINE: f32 = 16.0;
pub const ROW_H: f32 = 48.0;
pub const ROW_H_DESCRIBED: f32 = 60.0;
pub const ROW_H_COMPACT: f32 = 28.0;
pub const HEADER_H: f32 = 52.0;
pub const NAV_GAP: f32 = 4.0;
pub const SIDEBAR_W: f32 = 210.0;
pub const DESCRIPTION: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0);

#[derive(Clone, Copy)]
pub struct Paint {
    pub k: &'static Kit,
    pub hair: f32,
}

impl Paint {
    pub fn new(dark: bool, scale: f32) -> Self {
        Paint {
            k: rune_theme_opencode::kit(dark),
            hair: 1.0 / scale.max(1.0),
        }
    }

    pub fn text(self) -> Color {
        self.k.c.text_base
    }

    pub fn muted(self) -> Color {
        self.k.c.text_muted
    }

    pub fn faint(self) -> Color {
        self.k.c.text_faint
    }

    pub fn success(self) -> Color {
        self.k.c.success.fg
    }

    pub fn warning(self) -> Color {
        self.k.c.warning.fg
    }

    pub fn danger(self) -> Color {
        self.k.c.danger.fg
    }

    pub fn label(self) -> TextStyle {
        self.k.ty.ui_medium.lh(LABEL_LINE)
    }

    pub fn title(self) -> TextStyle {
        self.k.ty.body_medium
    }
}

pub fn page(key: &str) -> El {
    col().key(key).w_full().px(GUTTER - ROW_PX).gap(SECTION_GAP)
}

pub fn section_label(p: Paint, title: &str) -> El {
    text(title)
        .key("header")
        .role("heading")
        .level(2)
        .font(p.label())
        .color(p.muted())
}

pub fn section(p: Paint, key: &str, title: &str, rows: Vec<El>) -> El {
    col()
        .key(key)
        .w_full()
        .gap(LABEL_GAP)
        .child(section_label(p, title).mx(ROW_PX))
        .child(card(p, "card", rows))
}

pub fn card(p: Paint, key: &str, rows: Vec<El>) -> El {
    let fill = if p.k.dark {
        p.k.c.layer_01
    } else {
        p.k.c.layer_02
    };
    let mut surface = col()
        .key(key)
        .w_full()
        .fill(fill)
        .radius(p.k.radius.lg)
        .border(p.hair, p.k.c.border_weak);
    for shadow in &p.k.elevation.raised {
        surface = surface.box_shadow(*shadow);
    }
    let mut children: Vec<El> = Vec::with_capacity(rows.len() * 2);
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            children.push(separator(p, index - 1));
        }
        children.push(row);
    }
    surface.children(children)
}

fn separator(p: Paint, index: usize) -> El {
    el().key(format!("separator-{index}"))
        .w_full()
        .px(ROW_PX)
        .child(
            el().key("rule")
                .w_full()
                .h(p.hair)
                .fill(p.k.c.border_muted)
                .a11y_hidden(),
        )
        .a11y_hidden()
}

pub fn setting_row(p: Paint, key: &str, name: &str, lead: El, lines: Vec<El>, control: El) -> El {
    let described = !lines.is_empty();
    let height = if described { ROW_H_DESCRIBED } else { ROW_H };
    let copy = col()
        .key("copy")
        .min_w(100.0)
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .child(lead)
        .children(lines);
    let slot = if described {
        row()
            .key("control")
            .h(p.k.ty.ui.line_px())
            .center_y()
            .child(control)
    } else {
        row().key("control").child(control)
    };
    let row = row()
        .key(key)
        .w_full()
        .min_h(height)
        .px(ROW_PX)
        .py(8.0)
        .gaps(8.0, 24.0)
        .justify_between()
        .flex_wrap()
        .radius(p.k.radius.md)
        .label(name)
        .child(copy)
        .child(slot);
    if described {
        row.items_start()
    } else {
        row.center_y()
    }
}

pub fn plain_row(p: Paint, key: &str, title: &str, lines: Vec<El>, control: El) -> El {
    setting_row(p, key, title, title_text(p, title), lines, control)
}

pub fn title_text(p: Paint, words: &str) -> El {
    text(words)
        .key("label")
        .font(p.k.ty.ui)
        .color(p.text())
        .truncate()
        .a11y_hidden()
}

pub fn icon_title(p: Paint, glyph: &'static Icon, color: Color, words: &str) -> El {
    row()
        .key("title")
        .w_full()
        .gap(6.0)
        .items_start()
        .child(
            row()
                .key("icon-slot")
                .h(p.k.ty.ui.line_px())
                .center_y()
                .child(icon(glyph, 13.0).key("icon").color(color).a11y_hidden()),
        )
        .child(
            text(words)
                .key("label")
                .font(p.k.ty.ui)
                .color(p.text())
                .wrap()
                .grow(1.0)
                .shrink()
                .a11y_hidden(),
        )
}

pub fn description(p: Paint, words: impl Into<String>) -> El {
    text(words.into())
        .key("description")
        .font(DESCRIPTION)
        .color(p.muted())
        .wrap()
        .a11y_hidden()
}

pub fn error_text(paint: Color, words: impl Into<String>) -> El {
    text(words.into())
        .key("error")
        .role("alert")
        .font(DESCRIPTION)
        .color(paint)
        .wrap()
}

pub fn mono(p: Paint, words: impl Into<String>) -> El {
    text(words.into())
        .key("code")
        .font(p.k.ty.mono)
        .color(p.text())
        .wrap()
}

pub fn stack(key: &str, children: Vec<El>) -> El {
    col()
        .key(key)
        .w_full()
        .px(ROW_PX)
        .py(12.0)
        .gap(8.0)
        .children(children)
}

#[cfg(test)]
mod tests {
    use crate::settings::{Pane, Ui, view};
    use rune::{Env, Runtime};

    fn frame(dark: bool) -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::About;
        state.dark = Some(dark);
        let mut rt = Runtime::new(
            state,
            view,
            (860.0, 620.0),
            Env {
                system_dark: dark,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        rt
    }

    fn rect(rt: &Runtime<Ui>, key: &str) -> [f32; 4] {
        rt.presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    #[test]
    fn a_card_sits_on_a_surface_apart_from_the_pane_in_both_themes() {
        for dark in [true, false] {
            let rt = frame(dark);
            let k = rune_theme_opencode::kit(dark);
            let card = rect(&rt, "mend/card");
            let panel = rect(&rt, "panel");
            assert!(card[2] < panel[2], "the card is inset in the pane");
            let surface = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("card") && e.path.contains("mend"))
                .expect("the mend card paints");
            assert_eq!(
                surface.fill,
                if dark { k.c.layer_01 } else { k.c.layer_02 },
                "cards use their own surface"
            );
            assert_ne!(surface.fill, k.c.bg_base, "and not the panel's");
            assert_eq!(
                surface.border_color,
                Some(k.c.border_weak),
                "with a hairline of their own"
            );
        }
    }

    #[test]
    fn a_control_shares_the_title_line_of_a_described_row() {
        let rt = frame(true);
        let title = rect(&rt, "credit-0/copy/label");
        let control = rect(&rt, "credit-0/control/licence");
        let described = rect(&rt, "credit-0/copy/description");
        assert!(
            described[1] > title[1] + title[3],
            "the row has a description under its title"
        );
        let (title_centre, control_centre) =
            (title[1] + title[3] / 2.0, control[1] + control[3] / 2.0);
        assert!(
            (title_centre - control_centre).abs() < 1.5,
            "the control sits on the title line: {title_centre} vs {control_centre}"
        );
        assert!(
            control_centre < described[1] + described[3] / 2.0,
            "and not between the title and its description"
        );
    }
}
