//! ボタン・入力枠・ランプなど（見た目は Tauri 版の app.css に合わせる）。

use super::Hit;
use super::gfx::{self, Align, Canvas, Para, Rect, TextStyle, mono, ts};
use super::surface::Ui;
use super::theme::{Color, Theme, with_alpha};

pub const R_TAG: f32 = 6.0;
pub const R_UI: f32 = 8.0;
pub const R_CARD: f32 = 12.0;
pub const R_SHEET: f32 = 16.0;

pub const BODY: TextStyle = ts(14.0, 400);
pub const BODY_MED: TextStyle = ts(14.0, 500);
pub const SMALL: TextStyle = ts(13.0, 400);
pub const SMALL_MED: TextStyle = ts(13.0, 500);
pub const HINT: TextStyle = ts(12.0, 400);
pub const META: TextStyle = mono(12.0);

pub mod glyph {
    pub const REFRESH: char = '\u{E72C}';
    pub const SETTINGS: char = '\u{E713}';
    pub const MORE: char = '\u{E712}';
    pub const EDIT: char = '\u{E70F}';
    pub const COPY: char = '\u{E8C8}';
    pub const ADD: char = '\u{E710}';
    pub const SEARCH: char = '\u{E721}';
    pub const CLOSE: char = '\u{E711}';
    /// 保存（プリセットに保存）。
    pub const BOOKMARK: char = '\u{E74E}';
    pub const CHECK: char = '\u{E73E}';
    pub const ERROR: char = '\u{E783}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const UPLOAD: char = '\u{E898}';
    pub const OPEN: char = '\u{E8A7}';
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Quiet,
    Danger,
    DangerQuiet,
}

/// ボタンの見た目の指定。
#[derive(Clone, Copy)]
pub struct Btn<'a> {
    pub kind: Kind,
    pub small: bool,
    pub lead: Option<char>,
    /// 文字の後ろに付ける回数チップ。
    pub chip: Option<&'a str>,
    pub enabled: bool,
    /// 通信中（文字の代わりに回る印を出す）。
    pub busy: bool,
}

impl<'a> Btn<'a> {
    pub const fn new(kind: Kind) -> Btn<'a> {
        Btn {
            kind,
            small: false,
            lead: None,
            chip: None,
            enabled: true,
            busy: false,
        }
    }
    pub const fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub const fn lead(mut self, g: char) -> Self {
        self.lead = Some(g);
        self
    }
    pub const fn chip(mut self, c: &'a str) -> Self {
        self.chip = Some(c);
        self
    }
    pub const fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
    pub const fn busy(mut self, b: bool) -> Self {
        self.busy = b;
        self
    }

    fn style(&self) -> TextStyle {
        if self.small {
            ts(13.0, 500)
        } else {
            ts(14.0, 500)
        }
    }

    /// 中身に合わせた幅。
    pub fn width(&self, text: &str) -> f32 {
        let pad = match (self.kind, self.small) {
            (Kind::DangerQuiet, _) | (_, true) => 12.0,
            _ => 16.0,
        };
        let mut w = pad * 2.0 + gfx::measure(text, self.style()).ceil();
        if self.lead.is_some() {
            w += 16.0 + 8.0;
        }
        if let Some(c) = self.chip {
            w += 8.0 + chip_width(c, self.style().size);
        }
        w
    }
}

pub fn chip_width(text: &str, size: f32) -> f32 {
    (gfx::measure(text, mono(size * 0.9)).ceil() + 8.0).max(size * 0.9 * 1.2 + 8.0)
}

/// 描くときに持ち回る道具。
pub struct P<'a> {
    pub c: &'a mut Canvas,
    pub ui: &'a mut Ui<Hit>,
    pub t: &'a Theme,
    /// 回る印の角度（0〜1）。
    pub spin: f32,
}

impl P<'_> {
    pub fn region(&mut self, r: Rect, hit: Hit, tip: Option<&str>) {
        self.ui.add(self.c, r, hit, tip);
    }

    pub fn text(&self, r: Rect, text: &str, style: TextStyle, color: Color) {
        self.c.text(r, text, style, color, Align::Left);
    }

    pub fn text_right(&self, r: Rect, text: &str, style: TextStyle, color: Color) {
        self.c.text(r, text, style, color, Align::Right);
    }

    /// 折り返す文。描いた高さを返す。
    pub fn para(&self, r: Rect, text: &str, p: &Para, color: Color) -> f32 {
        let chip = (!p.chips.is_empty()).then_some((self.t.raised, self.t.hair));
        self.c.para(r, text, p, color, chip)
    }

    pub fn hair(&self, x: f32, y: f32, w: f32) {
        self.c.fill(Rect::new(x, y, w, 1.0), self.t.hair);
    }

    /// 枠と地のある面（カード）。
    pub fn card(&self, r: Rect, border: Color) {
        self.c.fill_round(r, R_CARD, self.t.card);
        self.c.stroke_round(r, R_CARD, border, 1.0);
    }

    /// タリーランプ（アンバーの点）。glow は外側の淡い輪。
    pub fn lamp(&self, center: (f32, f32), radius: f32, glow: bool, alpha: f32) {
        if glow {
            self.c
                .circle(center, radius + 3.0, with_alpha(self.t.lamp, 0.18 * alpha));
        }
        self.c
            .circle(center, radius, with_alpha(self.t.lamp, alpha));
    }

    /// 回数チップ（単独で描くとき）。
    pub fn chip(&self, r: Rect, text: &str, size: f32, color: Color, plain: bool) {
        if !plain {
            self.c.fill_round(r, 4.0, self.t.raised);
            self.c.stroke_round(r, 4.0, self.t.hair, 1.0);
        }
        self.c.text(r, text, mono(size * 0.9), color, Align::Center);
    }

    /// 回る印（通信中のボタン）。
    pub fn spinner(&self, center: (f32, f32), color: Color) {
        let n = 8;
        for i in 0..n {
            let a = (i as f32 / n as f32 + self.spin) * std::f32::consts::TAU;
            let p = (center.0 + a.cos() * 6.0, center.1 + a.sin() * 6.0);
            let alpha = 0.15 + 0.85 * (i as f32 / (n - 1) as f32);
            self.c.circle(p, 1.4, with_alpha(color, color.a * alpha));
        }
    }

    pub fn button(&mut self, r: Rect, text: &str, b: Btn, hit: Hit, tip: Option<&str>) {
        let t = *self.t;
        let hover = b.enabled && self.ui.is_hover(&hit);
        let pressed = b.enabled && self.ui.is_pressed(&hit);
        let (fill, ink, border) = match b.kind {
            Kind::Primary => (
                Some(if hover { t.primary_hover } else { t.primary }),
                t.primary_ink,
                None,
            ),
            Kind::Secondary => (
                Some(if hover { t.raised2 } else { t.raised }),
                t.text,
                Some(if hover { t.hair_strong } else { t.hair }),
            ),
            Kind::Quiet => (
                hover.then_some(t.raised),
                if hover { t.text } else { t.text2 },
                None,
            ),
            Kind::Danger => (
                Some(if hover {
                    super::theme::over(super::theme::rgba(0xFFFFFF, 0.08), t.danger)
                } else {
                    t.danger
                }),
                super::theme::rgb(0xFFFFFF),
                None,
            ),
            Kind::DangerQuiet => (hover.then_some(t.raised), t.danger, None),
        };
        let old = self.c.alpha;
        if !b.enabled {
            self.c.alpha = 0.45;
        }
        // 押している間は少し縮める（CSS の scale(0.98)）
        let r = if pressed {
            r.inset(r.w * 0.01, r.h * 0.01, r.w * 0.01, r.h * 0.01)
        } else {
            r
        };
        if let Some(f) = fill {
            self.c.fill_round(r, R_UI, f);
        }
        if let Some(bd) = border {
            self.c.stroke_round(r, R_UI, bd, 1.0);
        }
        if b.busy {
            self.spinner((r.x + r.w / 2.0, r.y + r.h / 2.0), ink);
        } else {
            let style = b.style();
            let mut w = gfx::measure(text, style).ceil();
            if b.lead.is_some() {
                w += 24.0;
            }
            if let Some(c) = b.chip {
                w += 8.0 + chip_width(c, style.size);
            }
            let mut x = r.x + ((r.w - w) / 2.0).max(0.0);
            if let Some(g) = b.lead {
                let icon_color = if matches!(b.kind, Kind::Secondary | Kind::Quiet) {
                    t.text2
                } else {
                    ink
                };
                self.c
                    .glyph(Rect::new(x, r.y, 16.0, r.h), g, 14.0, icon_color);
                x += 24.0;
            }
            let tw = gfx::measure(text, style).ceil() + 1.0;
            self.c.text(
                Rect::new(x, r.y, tw.min(r.right() - x), r.h),
                text,
                style,
                ink,
                Align::Left,
            );
            x += tw - 1.0;
            if let Some(c) = b.chip {
                x += 8.0;
                let cw = chip_width(c, style.size);
                let ch = 20.0;
                let plain = b.kind == Kind::Primary;
                self.chip(
                    Rect::new(x, r.y + (r.h - ch) / 2.0, cw, ch),
                    c,
                    style.size,
                    ink,
                    plain,
                );
            }
        }
        self.c.alpha = old;
        if b.enabled {
            self.region(r, hit, tip);
        } else if let Some(tip) = tip {
            // 押せないボタンにも、理由のツールチップは出す
            self.region(r, Hit::Inert, Some(tip));
        }
    }

    /// 枠なしのアイコンボタン（32×32）。
    pub fn icon_button(&mut self, r: Rect, glyph: char, hit: Hit, tip: &str, enabled: bool) {
        let t = *self.t;
        let hover = enabled && (self.ui.is_hover(&hit) || self.ui.is_pressed(&hit));
        if hover {
            self.c.fill_round(r, R_UI, t.raised);
        }
        let old = self.c.alpha;
        if !enabled {
            self.c.alpha = 0.4;
        }
        self.c
            .glyph(r, glyph, 14.0, if hover { t.text } else { t.text3 });
        self.c.alpha = old;
        if enabled {
            self.region(r, hit, Some(tip));
        }
    }

    /// 入力欄の枠（中の EDIT は別に置く）。
    pub fn input_frame(&self, r: Rect, focused: bool, hover: bool) {
        let t = self.t;
        self.c
            .fill_round(r, R_UI, if focused { t.card } else { t.raised });
        let border = if focused {
            t.focus
        } else if hover {
            with_alpha(t.text, 0.22)
        } else {
            t.hair_strong
        };
        self.c.stroke_round(r, R_UI, border, 1.0);
    }

    /// 見出し（h2）。
    pub fn h2(&self, r: Rect, text: &str) {
        self.text(r, text, BODY_MED, self.t.text);
    }

    /// 小見出し（h3）。
    pub fn h3(&self, r: Rect, text: &str) {
        self.text(r, text, SMALL_MED, self.t.text2);
    }

    /// 縦に 3 個 × 横に 2 列の点（並び替えのつまみ）。
    pub fn grip(&mut self, r: Rect, hit: Hit, active: bool) {
        let t = *self.t;
        let hover = self.ui.is_hover(&hit) || active;
        if hover {
            self.c.fill_round(r, 6.0, t.raised);
        }
        let color = with_alpha(t.text3, if hover { 1.0 } else { 0.6 });
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        for dx in [-3.0, 3.0] {
            for dy in [-5.0, 0.0, 5.0] {
                self.c.circle((cx + dx, cy + dy), 1.2, color);
            }
        }
        self.region(r, hit, Some("ドラッグで並び替え"));
    }

    /// タグの並び（#付き）。折り返して描き、高さを返す。nowrap なら 1 行で切る。
    pub fn tags(&self, r: Rect, tags: &[String], nowrap: bool) -> f32 {
        let t = self.t;
        let (mut x, mut y) = (r.x, r.y);
        let hash_w = gfx::measure("#", SMALL).ceil();
        for tag in tags {
            let w = hash_w + gfx::measure(tag, SMALL).ceil();
            if x > r.x && x + w > r.right() {
                if nowrap {
                    break;
                }
                x = r.x;
                y += 24.0;
            }
            if nowrap && x + w > r.right() {
                // 1 個目から入りきらないときは切って描く
                self.text(Rect::new(x, y, hash_w, 20.0), "#", SMALL, t.text3);
                self.text(
                    Rect::new(x + hash_w, y, (r.right() - x - hash_w).max(0.0), 20.0),
                    tag,
                    SMALL,
                    t.text2,
                );
                break;
            }
            self.text(Rect::new(x, y, hash_w, 20.0), "#", SMALL, t.text3);
            self.text(
                Rect::new(x + hash_w, y, w - hash_w + 1.0, 20.0),
                tag,
                SMALL,
                t.text2,
            );
            x += w + 8.0;
        }
        if tags.is_empty() { 0.0 } else { y - r.y + 20.0 }
    }
}

/// タグの並びの高さ（描かずに測る）。
pub fn tags_height(tags: &[String], width: f32) -> f32 {
    if tags.is_empty() {
        return 0.0;
    }
    let hash_w = gfx::measure("#", SMALL).ceil();
    let (mut x, mut rows) = (0.0f32, 1);
    for tag in tags {
        let w = hash_w + gfx::measure(tag, SMALL).ceil();
        if x > 0.0 && x + w > width {
            x = 0.0;
            rows += 1;
        }
        x += w + 8.0;
    }
    (rows - 1) as f32 * 24.0 + 20.0
}
