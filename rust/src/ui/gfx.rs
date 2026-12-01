//! Direct2D と DirectWrite で描く小さな道具。
//! GPU のドライバーを読み込むとそれだけで数十 MB 増えるので、描画はソフトウェア（CPU）で行う。
//! 画面は小さいので CPU で十分に速い。

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_BRUSH_PROPERTIES,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1BitmapBrush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_HIT_TEST_METRICS, DWRITE_LINE_SPACING_METHOD_UNIFORM,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_EMERGENCY_BREAK, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteInlineObject, IDWriteTextFormat, IDWriteTextLayout, IDWriteTextLayout1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC;
use windows::core::{BOOL, Interface, PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

use super::theme::Color;
use crate::net::image::Image;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }

    pub fn inset(&self, left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        Rect::new(
            self.x + left,
            self.y + top,
            (self.w - left - right).max(0.0),
            (self.h - top - bottom).max(0.0),
        )
    }

    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// 重なる部分。重ならなければ None。
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (r > x && b > y).then(|| Rect::new(x, y, r - x, b - y))
    }

    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }

    /// 拡大率を掛けて、物理ピクセルの RECT にする。
    pub fn to_px(self, scale: f32) -> RECT {
        RECT {
            left: (self.x * scale).round() as i32,
            top: (self.y * scale).round() as i32,
            right: (self.right() * scale).round() as i32,
            bottom: (self.bottom() * scale).round() as i32,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Text,
    Icon,
    Mono,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub font: Font,
}

pub const fn ts(size: f32, weight: u16) -> TextStyle {
    TextStyle {
        size,
        weight,
        font: Font::Text,
    }
}

pub const fn mono(size: f32) -> TextStyle {
    TextStyle {
        size,
        weight: 400,
        font: Font::Mono,
    }
}

pub const fn icon(size: f32) -> TextStyle {
    TextStyle {
        size,
        weight: 400,
        font: Font::Icon,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 文字の書式の使い回し（フォント・大きさ・太さ → 書式と「…」で切るための部品）。
type FormatCache = HashMap<(Font, u32, u16), (IDWriteTextFormat, IDWriteInlineObject)>;

struct Factories {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    /// Segoe Fluent Icons（Windows 11）があるか。無ければ Segoe MDL2 Assets を使う。
    fluent: bool,
    formats: RefCell<FormatCache>,
}

fn font_exists(dwrite: &IDWriteFactory, name: PCWSTR) -> bool {
    // SAFETY: 受け取り先は手元の変数
    unsafe {
        let mut coll = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else {
            return false;
        };
        let mut index = 0u32;
        let mut exists = BOOL(0);
        coll.FindFamilyName(name, &mut index, &mut exists).is_ok() && exists.as_bool()
    }
}

thread_local! {
    static FACTORIES: Factories = {
        // SAFETY: UI スレッドだけで使う
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("D2D1CreateFactory");
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DWriteCreateFactory");
            let fluent = font_exists(&dwrite, w!("Segoe Fluent Icons"));
            Factories { d2d, dwrite, fluent, formats: RefCell::default() }
        }
    };
}

/// 回数チップなどに使う等幅の字体。
const MONO_FAMILY: PCWSTR = w!("Cascadia Mono");

fn with_format<R>(
    style: TextStyle,
    f: impl FnOnce(&IDWriteFactory, &IDWriteTextFormat, &IDWriteInlineObject) -> R,
) -> R {
    FACTORIES.with(|fx| {
        let key = (style.font, (style.size * 10.0) as u32, style.weight);
        let mut formats = fx.formats.borrow_mut();
        let (format, ellipsis) = formats.entry(key).or_insert_with(|| {
            let family = match style.font {
                Font::Icon if fx.fluent => w!("Segoe Fluent Icons"),
                Font::Icon => w!("Segoe MDL2 Assets"),
                Font::Mono => MONO_FAMILY,
                Font::Text if style.size >= 20.0 => w!("Segoe UI Variable Display"),
                Font::Text => w!("Segoe UI Variable Text"),
            };
            // SAFETY: 文字列は静的
            unsafe {
                let format = fx
                    .dwrite
                    .CreateTextFormat(
                        family,
                        None,
                        DWRITE_FONT_WEIGHT(style.weight as i32),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        style.size,
                        w!("ja-JP"),
                    )
                    .expect("CreateTextFormat");
                let ellipsis = fx
                    .dwrite
                    .CreateEllipsisTrimmingSign(&format)
                    .expect("CreateEllipsisTrimmingSign");
                (format, ellipsis)
            }
        });
        f(&fx.dwrite, format, ellipsis)
    })
}

/// 折り返す文の書き方。
#[derive(Clone, Copy)]
pub struct Para<'a> {
    pub style: TextStyle,
    /// 行の高さ（0 なら字体の既定）。
    pub line: f32,
    /// 行数の上限（0 なら無し）。超えた分は「…」にする。
    pub max_lines: u32,
    /// 回数チップにする範囲（UTF-16 の位置と長さ）。
    pub chips: &'a [(u32, u32)],
}

impl Para<'_> {
    pub const fn new(style: TextStyle, line: f32) -> Para<'static> {
        Para {
            style,
            line,
            max_lines: 0,
            chips: &[],
        }
    }
}

/// 文字の並びを作る。wrap が false なら 1 行にして、はみ出す分を「…」にする。
fn layout(
    text: &str,
    style: TextStyle,
    width: f32,
    height: f32,
    align: Align,
    wrap: bool,
    trim: bool,
) -> Option<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    with_format(style, |dwrite, format, ellipsis| {
        // SAFETY: 引数はこの関数の中で生きている
        unsafe {
            let layout = dwrite
                .CreateTextLayout(&wide, format, width.max(0.0), height.max(0.0))
                .ok()?;
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if wrap {
                // 長い英数字の並び（URL など）も枠の中で折り返す
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK);
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            } else {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            if trim {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let _ = layout.SetTrimming(&trimming, ellipsis);
            }
            Some(layout)
        }
    })
}

fn para_layout(text: &str, p: &Para, width: f32) -> Option<IDWriteTextLayout> {
    let max_h = if p.max_lines > 0 && p.line > 0.0 {
        p.line * p.max_lines as f32 + 0.5
    } else {
        100_000.0
    };
    let l = layout(
        text,
        p.style,
        width,
        max_h,
        Align::Left,
        true,
        p.max_lines > 0,
    )?;
    // SAFETY: 作ったばかりの並び
    unsafe {
        if p.line > 0.0 {
            let _ = l.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, p.line, p.line * 0.78);
        }
        let l1 = l.cast::<IDWriteTextLayout1>().ok();
        for &(start, len) in p.chips {
            if len == 0 {
                continue;
            }
            let range = DWRITE_TEXT_RANGE {
                startPosition: start,
                length: len,
            };
            let _ = l.SetFontFamilyName(MONO_FAMILY, range);
            let _ = l.SetFontSize(p.style.size * 0.9, range);
            let _ = l.SetFontWeight(DWRITE_FONT_WEIGHT(400), range);
            // チップの左右の余白（CSS の padding 0 4px + margin 0 1px）
            if let Some(l1) = &l1 {
                let first = DWRITE_TEXT_RANGE {
                    startPosition: start,
                    length: 1,
                };
                let last = DWRITE_TEXT_RANGE {
                    startPosition: start + len - 1,
                    length: 1,
                };
                if len == 1 {
                    let _ = l1.SetCharacterSpacing(5.0, 5.0, 0.0, first);
                } else {
                    let _ = l1.SetCharacterSpacing(5.0, 0.0, 0.0, first);
                    let _ = l1.SetCharacterSpacing(0.0, 5.0, 0.0, last);
                }
            }
        }
    }
    Some(l)
}

fn metrics(layout: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
    let mut m = DWRITE_TEXT_METRICS::default();
    // SAFETY: 受け取り先は手元の変数
    let _ = unsafe { layout.GetMetrics(&mut m) };
    m
}

/// 1 行で書いたときの幅。
pub fn measure(text: &str, style: TextStyle) -> f32 {
    layout(text, style, 10000.0, 100.0, Align::Left, false, false)
        .map(|l| metrics(&l).widthIncludingTrailingWhitespace)
        .unwrap_or(0.0)
}

/// 幅を決めて折り返したときの高さ。
pub fn para_height(text: &str, p: &Para, width: f32) -> f32 {
    if text.is_empty() {
        return if p.line > 0.0 {
            p.line
        } else {
            p.style.size * 1.4
        };
    }
    para_layout(text, p, width)
        .map(|l| metrics(&l).height.ceil())
        .unwrap_or(0.0)
}

/// 描画先。ウィンドウを出している間だけ作り、隠したら捨てる（常駐中のメモリを減らすため）。
pub struct Canvas {
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// 画像の Direct2D ブラシ（画像の id で引く。描画先と一緒に捨てる）。
    images: RefCell<HashMap<u64, ID2D1BitmapBrush>>,
    /// すべての色に掛ける不透明度（押せないボタンを薄くするのに使う）。
    pub alpha: f32,
    /// 今の平行移動（スクロール）。当たり判定の位置を出すのに使う。
    pub dx: f32,
    pub dy: f32,
}

impl Canvas {
    pub fn new() -> Option<Canvas> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 0.0,
            dpiY: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        FACTORIES.with(|fx| {
            // SAFETY: プロパティは手元の変数
            unsafe {
                let rt = fx.d2d.CreateDCRenderTarget(&props).ok()?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush = rt
                    .CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)
                    .ok()?;
                Some(Canvas {
                    rt,
                    brush,
                    images: RefCell::new(HashMap::new()),
                    alpha: 1.0,
                    dx: 0.0,
                    dy: 0.0,
                })
            }
        })
    }

    /// BeginPaint の HDC に結び付けて描き始める。
    pub fn begin(&mut self, hdc: HDC, size_px: (i32, i32), dpi: u32) -> bool {
        let rect = RECT {
            left: 0,
            top: 0,
            right: size_px.0,
            bottom: size_px.1,
        };
        // SAFETY: HDC は WM_PAINT の間有効
        unsafe {
            if self.rt.BindDC(hdc, &rect).is_err() {
                return false;
            }
            self.rt.SetDpi(dpi as f32, dpi as f32);
            self.rt.BeginDraw();
        }
        self.alpha = 1.0;
        self.translate(0.0, 0.0);
        true
    }

    /// 描き終える。作り直しが必要なら false。
    pub fn end(&mut self) -> bool {
        // SAFETY: begin と対で呼ぶ
        unsafe { self.rt.EndDraw(None, None) }.is_ok()
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.dx = dx;
        self.dy = dy;
        // SAFETY: 行列は手元の変数
        unsafe { self.rt.SetTransform(&Matrix3x2::translation(dx, dy)) };
    }

    fn brush(&self, color: Color) -> &ID2D1SolidColorBrush {
        let c = D2D1_COLOR_F {
            a: color.a * self.alpha,
            ..color
        };
        // SAFETY: 色は手元の変数
        unsafe { self.brush.SetColor(&c) };
        &self.brush
    }

    pub fn clear(&self, color: Color) {
        // SAFETY: 描画中
        unsafe { self.rt.Clear(Some(&color)) };
    }

    pub fn fill(&self, r: Rect, color: Color) {
        // SAFETY: 描画中
        unsafe { self.rt.FillRectangle(&r.d2d(), self.brush(color)) };
    }

    pub fn fill_round(&self, r: Rect, radius: f32, color: Color) {
        let rr = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 描画中
        unsafe { self.rt.FillRoundedRectangle(&rr, self.brush(color)) };
    }

    /// 枠線。線の太さの半分だけ内側に描く（外にはみ出さないように）。
    pub fn stroke_round(&self, r: Rect, radius: f32, color: Color, width: f32) {
        let h = width / 2.0;
        let rr = D2D1_ROUNDED_RECT {
            rect: r.inset(h, h, h, h).d2d(),
            radiusX: (radius - h).max(0.0),
            radiusY: (radius - h).max(0.0),
        };
        // SAFETY: 描画中
        unsafe {
            self.rt
                .DrawRoundedRectangle(&rr, self.brush(color), width, None)
        };
    }

    /// 点線の枠（空のときの案内に使う）。
    pub fn stroke_dashed(&self, r: Rect, color: Color) {
        let mut x = r.x + 12.0;
        while x < r.right() - 12.0 {
            let w = 4.0f32.min(r.right() - 12.0 - x);
            self.fill(Rect::new(x, r.y, w, 1.0), color);
            self.fill(Rect::new(x, r.bottom() - 1.0, w, 1.0), color);
            x += 7.0;
        }
        let mut y = r.y + 12.0;
        while y < r.bottom() - 12.0 {
            let h = 4.0f32.min(r.bottom() - 12.0 - y);
            self.fill(Rect::new(r.x, y, 1.0, h), color);
            self.fill(Rect::new(r.right() - 1.0, y, 1.0, h), color);
            y += 7.0;
        }
        // 角は丸めた実線で描く
        for (cx, cy) in [
            (r.x, r.y),
            (r.right() - 12.0, r.y),
            (r.x, r.bottom() - 12.0),
            (r.right() - 12.0, r.bottom() - 12.0),
        ] {
            self.push_clip(Rect::new(cx, cy, 12.0, 12.0));
            self.stroke_round(r, 12.0, color, 1.0);
            self.pop_clip();
        }
    }

    /// ふわっとした影（浮いている面の下に敷く）。
    pub fn shadow(&self, r: Rect, radius: f32, color: Color) {
        for (i, spread) in [16.0f32, 10.0, 5.0].iter().enumerate() {
            let a = color.a * [0.18, 0.28, 0.4][i];
            self.fill_round(
                Rect::new(
                    r.x - spread,
                    r.y - spread + 8.0,
                    r.w + spread * 2.0,
                    r.h + spread * 2.0,
                ),
                radius + spread,
                Color { a, ..color },
            );
        }
    }

    pub fn circle(&self, center: (f32, f32), radius: f32, color: Color) {
        let e = D2D1_ELLIPSE {
            point: Vector2::new(center.0, center.1),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 描画中
        unsafe { self.rt.FillEllipse(&e, self.brush(color)) };
    }

    /// 1 行の文字。枠の高さの中で縦に真ん中へ置き、はみ出す分は「…」にする。
    pub fn text(&self, r: Rect, text: &str, style: TextStyle, color: Color, align: Align) {
        if let Some(l) = layout(text, style, r.w, r.h, align, false, true) {
            self.draw_layout(r.x, r.y, &l, color);
        }
    }

    fn draw_layout(&self, x: f32, y: f32, l: &IDWriteTextLayout, color: Color) {
        // SAFETY: 描画中
        unsafe {
            self.rt.DrawTextLayout(
                Vector2::new(x, y),
                l,
                self.brush(color),
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            )
        };
    }

    /// 折り返す文字。回数チップがあれば地と枠を先に描く。描いた高さを返す。
    pub fn para(
        &self,
        r: Rect,
        text: &str,
        p: &Para,
        color: Color,
        chip: Option<(Color, Color)>,
    ) -> f32 {
        let Some(l) = para_layout(text, p, r.w) else {
            return 0.0;
        };
        if let Some((fill, stroke)) = chip {
            for &(start, len) in p.chips {
                let mut buf = [DWRITE_HIT_TEST_METRICS::default(); 4];
                let mut n = 0u32;
                // SAFETY: 受け取り先は手元の配列
                let ok =
                    unsafe { l.HitTestTextRange(start, len, r.x, r.y, Some(&mut buf), &mut n) }
                        .is_ok();
                if !ok {
                    continue;
                }
                for m in buf.iter().take(n as usize) {
                    // 左右の余白 5 のうち 1 は外の間（margin）にする
                    let cr = Rect::new(m.left + 1.0, m.top + 1.0, m.width - 2.0, m.height - 2.0);
                    self.fill_round(cr, 4.0, fill);
                    self.stroke_round(cr, 4.0, stroke, 1.0);
                }
            }
        }
        self.draw_layout(r.x, r.y, &l, color);
        metrics(&l).height.ceil()
    }

    /// アイコンを枠の真ん中に描く。
    pub fn glyph(&self, r: Rect, glyph: char, size: f32, color: Color) {
        let mut buf = [0u8; 4];
        self.text(
            r,
            glyph.encode_utf8(&mut buf),
            icon(size),
            color,
            Align::Center,
        );
    }

    /// 画像を枠いっぱいに描く（角を radius で丸める。円にするなら幅の半分）。
    pub fn image(&self, r: Rect, img: &Image, radius: f32) {
        let mut cache = self.images.borrow_mut();
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(img.id) {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let brush_props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            // SAFETY: 画素は w×h×4 バイト
            let made = unsafe {
                self.rt
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: img.w,
                            height: img.h,
                        },
                        Some(img.px.as_ptr() as *const _),
                        img.w * 4,
                        &props,
                    )
                    .and_then(|b| self.rt.CreateBitmapBrush(&b, Some(&brush_props), None))
            };
            let Ok(brush) = made else {
                return;
            };
            slot.insert(brush);
        }
        let Some(brush) = cache.get(&img.id) else {
            return;
        };
        let m = Matrix3x2 {
            M11: r.w / img.w as f32,
            M12: 0.0,
            M21: 0.0,
            M22: r.h / img.h as f32,
            M31: r.x,
            M32: r.y,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 描画中
        unsafe {
            brush.SetTransform(&m);
            brush.SetOpacity(self.alpha);
            self.rt.FillRoundedRectangle(&rr, brush);
        }
    }

    pub fn push_clip(&self, r: Rect) {
        // SAFETY: pop_clip と対で呼ぶ
        unsafe {
            self.rt
                .PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn pop_clip(&self) {
        // SAFETY: push_clip と対で呼ぶ
        unsafe { self.rt.PopAxisAlignedClip() };
    }
}

/// ウィンドウの DPI。
pub fn dpi_of(hwnd: HWND) -> u32 {
    // SAFETY: 値を返すだけ
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}
