//! 画面の色。Tauri 版（ui/app.css）と同じ値にそろえる。
//! 面は無彩色（graphite）で、色はタリーランプのアンバー1色だけ。

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub type Color = D2D1_COLOR_F;

/// 0xRRGGBB と不透明度から色を作る。
pub const fn rgba(rgb: u32, a: f32) -> Color {
    Color {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a,
    }
}

pub const fn rgb(rgb: u32) -> Color {
    rgba(rgb, 1.0)
}

/// GDI 用（0x00BBGGRR）。
pub fn colorref(c: Color) -> u32 {
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    to(c.r) | (to(c.g) << 8) | (to(c.b) << 16)
}

/// 色を不透明度つきで重ねたときの見た目（不透明の色にする。EDIT の地に使う）。
pub fn over(top: Color, bottom: Color) -> Color {
    let a = top.a;
    Color {
        r: top.r * a + bottom.r * (1.0 - a),
        g: top.g * a + bottom.g * (1.0 - a),
        b: top.b * a + bottom.b * (1.0 - a),
        a: 1.0,
    }
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub deep: Color,
    pub card: Color,
    pub raised: Color,
    pub raised2: Color,
    pub hair: Color,
    pub hair_strong: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub lamp: Color,
    pub accent_ink: Color,
    pub focus: Color,
    pub primary: Color,
    pub primary_hover: Color,
    pub primary_ink: Color,
    pub danger: Color,
    pub backdrop: Color,
    pub shadow: Color,
}

impl Theme {
    pub fn new(dark: bool) -> Theme {
        if dark {
            Theme {
                dark,
                bg: rgb(0x141415),
                deep: rgb(0x0f0f10),
                card: rgb(0x19191b),
                raised: rgb(0x232325),
                raised2: rgb(0x2b2b2e),
                hair: rgba(0xededed, 0.08),
                hair_strong: rgba(0xededed, 0.14),
                text: rgb(0xededed),
                text2: rgb(0xa1a1a6),
                text3: rgb(0x85858b),
                lamp: rgb(0xf0a43a),
                accent_ink: rgb(0xf0a43a),
                focus: rgb(0xf0a43a),
                primary: rgb(0xededed),
                primary_hover: rgb(0xffffff),
                primary_ink: rgb(0x141415),
                danger: rgb(0xe5484d),
                backdrop: rgba(0x000000, 0.55),
                shadow: rgba(0x000000, 0.4),
            }
        } else {
            Theme {
                dark,
                bg: rgb(0xfafafa),
                deep: rgb(0xf4f4f5),
                card: rgb(0xffffff),
                raised: rgb(0xf4f4f5),
                raised2: rgb(0xebebec),
                hair: rgba(0x171717, 0.08),
                hair_strong: rgba(0x171717, 0.14),
                text: rgb(0x171717),
                text2: rgb(0x525252),
                text3: rgb(0x6e6e6e),
                lamp: rgb(0xe8930c),
                accent_ink: rgb(0x9a5b00),
                focus: rgb(0xc27612),
                primary: rgb(0x171717),
                primary_hover: rgb(0x000000),
                primary_ink: rgb(0xffffff),
                danger: rgb(0xdc2626),
                backdrop: rgba(0x000000, 0.25),
                shadow: rgba(0x000000, 0.1),
            }
        }
    }
}
