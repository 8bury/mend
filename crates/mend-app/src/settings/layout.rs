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
    let mut surface = col()
        .key(key)
        .w_full()
        .fill(p.k.c.bg_base)
        .radius(p.k.radius.lg);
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
    let height = if lines.is_empty() {
        ROW_H
    } else {
        ROW_H_DESCRIBED
    };
    let copy = col()
        .key("copy")
        .min_w(100.0)
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .child(lead)
        .children(lines);
    row()
        .key(key)
        .w_full()
        .min_h(height)
        .px(ROW_PX)
        .py(8.0)
        .gaps(8.0, 24.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .radius(p.k.radius.md)
        .label(name)
        .child(copy)
        .child(control)
}

pub fn plain_row(p: Paint, key: &str, title: &str, lines: Vec<El>, control: El) -> El {
    setting_row(p, key, title, title_text(p, title), lines, control)
}

pub fn title_text(p: Paint, words: &str) -> El {
    text(words)
        .key("label")
        .font(p.k.ty.ui)
        .color(p.text())
        .a11y_hidden()
}

pub fn icon_title(p: Paint, glyph: &'static Icon, color: Color, words: &str) -> El {
    row()
        .key("title")
        .gap(6.0)
        .center_y()
        .child(icon(glyph, 13.0).key("icon").color(color).a11y_hidden())
        .child(
            text(words)
                .key("label")
                .font(p.k.ty.ui)
                .color(p.text())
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

pub fn tinted(paint: Color, words: impl Into<String>) -> El {
    text(words.into())
        .key("description")
        .font(DESCRIPTION)
        .color(paint)
        .wrap()
        .a11y_hidden()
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
