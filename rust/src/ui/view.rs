//! メインの画面（上の帯・いまの配信・プリセットの一覧・通知）。
//! 寸法は Tauri 版の app.css に合わせる。スクロールは描く位置をずらして表す。

use super::Hit;
use super::gfx::{self, Canvas, Para, Rect, ts};
use super::sheets;
use super::surface::Ui;
use super::theme::with_alpha;
use super::widgets::{self, BODY, BODY_MED, Btn, Kind, META, P, SMALL, glyph};
use crate::app::{App, ChannelStatus};
use crate::core::model::{ChannelInfo, Preset};
use crate::core::text::{self, Part};

/// 描くときの画面の大きさ（DIP）と倍率。
pub struct Frame {
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub dpi: u32,
}

const TOPBAR_H: f32 = 56.0;
const CARD_MIN: f32 = 340.0;
const GAP: f32 = 12.0;

/// {n} を回数に置き換えた文と、回数の位置（UTF-16 の位置と長さ。チップにする）。
pub fn counter_text(title: &str, n: u32) -> (String, Vec<(u32, u32)>) {
    let mut out = String::new();
    let mut chips = Vec::new();
    let mut pos = 0u32;
    for part in text::split_counter(title) {
        match part {
            Part::Text(s) => {
                out.push_str(s);
                pos += s.encode_utf16().count() as u32;
            }
            Part::Count => {
                let s = n.to_string();
                let len = s.len() as u32;
                chips.push((pos, len));
                out.push_str(&s);
                pos += len;
            }
        }
    }
    (out, chips)
}

pub fn paint(app: &mut App, c: &mut Canvas, ui: &mut Ui<Hit>, f: &Frame) {
    let t = app.theme;
    c.clear(t.bg);
    let mut p = P {
        c,
        ui,
        t: &t,
        spin: app.spin,
    };
    main_view(app, &mut p, f);
    topbar(app, &mut p, f);
    sheets::paint_sheet(app, &mut p, f);
    sheets::paint_confirm(app, &mut p, f);
    toasts(app, &mut p, f);
}

// ---- 上の帯 ----

fn topbar(app: &App, p: &mut P, f: &Frame) {
    let t = *p.t;
    p.c.fill(Rect::new(0.0, 0.0, f.w, TOPBAR_H), t.deep);
    p.hair(0.0, TOPBAR_H - 1.0, f.w);
    // 印（カードに文字の線とランプ）
    let (mx, my) = (24.0, 18.0);
    p.c.fill_round(Rect::new(mx + 1.0, my + 1.0, 18.0, 18.0), 5.0, t.raised2);
    p.c.fill_round(Rect::new(mx + 5.0, my + 9.0, 10.0, 2.0), 1.0, t.text);
    p.c.fill_round(Rect::new(mx + 5.0, my + 12.5, 6.0, 1.6), 0.8, t.text3);
    p.c.circle((mx + 14.5, my + 5.5), 1.6, t.lamp);
    let name = "StreamStatus";
    let style = ts(16.0, 600);
    let nw = gfx::measure(name, style).ceil() + 1.0;
    p.text(Rect::new(mx + 28.0, 0.0, nw, TOPBAR_H), name, style, t.text);
    p.text(
        Rect::new(mx + 28.0 + nw + 8.0, 1.0, 100.0, TOPBAR_H),
        "for Twitch",
        SMALL,
        t.text3,
    );

    let sx = f.w - 16.0 - 32.0;
    p.icon_button(
        Rect::new(sx, 12.0, 32.0, 32.0),
        glyph::SETTINGS,
        Hit::OpenSettings,
        "設定",
        true,
    );
    match &app.user {
        Some(u) => {
            let name_w = gfx::measure(&u.display_name, SMALL).ceil() + 1.0;
            let bw = 6.0 + 24.0 + 8.0 + name_w + 12.0;
            let r = Rect::new(sx - 8.0 - bw, 10.0, bw, 36.0);
            if p.ui.is_hover(&Hit::Account) {
                p.c.fill_round(r, widgets::R_UI, t.raised);
            }
            let av = Rect::new(r.x + 6.0, r.y + 6.0, 24.0, 24.0);
            match app.images.get(&format!("av:{}", u.profile_image_url)) {
                Some(img) => p.c.image(av, img, 12.0),
                None => p.c.circle((av.x + 12.0, av.y + 12.0), 12.0, t.raised2),
            }
            p.text(
                Rect::new(r.x + 38.0, r.y, name_w, 36.0),
                &u.display_name,
                SMALL,
                t.text,
            );
            let tip = format!("{}（{}）", u.display_name, u.login);
            p.region(r, Hit::Account, Some(&tip));
        }
        None => {
            let b = Btn::new(Kind::Secondary);
            let bw = b.width("ログイン");
            p.button(
                Rect::new(sx - 8.0 - bw, 10.0, bw, 36.0),
                "ログイン",
                b,
                Hit::TopLogin,
                None,
            );
        }
    }
}

// ---- 本体 ----

fn main_view(app: &mut App, p: &mut P, f: &Frame) {
    let view = Rect::new(0.0, TOPBAR_H, f.w, (f.h - TOPBAR_H).max(0.0));
    p.c.push_clip(view);
    p.ui.clip = Some(view);
    let s = app.scroll;
    let content_w = (f.w - 48.0).min(1600.0);
    let x0 = ((f.w - content_w) / 2.0).round();
    let top = TOPBAR_H + 24.0 - s;
    let total = if f.w > 760.0 {
        // 2 列（いまの配信は 320 幅で、スクロールしても上に残す）
        let ph = presets(app, p, x0 + 352.0, top, content_w - 352.0);
        let nh = now(app, p, x0, top.max(TOPBAR_H), 320.0);
        nh.max(ph)
    } else {
        let nh = now(app, p, x0, top, content_w);
        nh + 24.0 + presets(app, p, x0, top + nh + 24.0, content_w)
    };
    p.ui.clip = None;
    p.c.pop_clip();
    let max = (24.0 + total + 24.0 - view.h).max(0.0);
    if (max - app.max_scroll).abs() > 0.5 {
        app.max_scroll = max;
        if app.scroll > max {
            app.scroll = max;
            app.invalidate();
        }
    }
}

/// 見出しの行（h2 と、その横の小さい文字）。
fn section_head(p: &P, x: f32, y: f32, title: &str, meta: &str, meta_right: Option<f32>) {
    let tw = gfx::measure(title, BODY_MED).ceil() + 1.0;
    p.h2(Rect::new(x, y, tw, 32.0), title);
    if !meta.is_empty() {
        match meta_right {
            Some(right) => p.text_right(
                Rect::new(x + tw + 8.0, y, right - x - tw - 8.0, 32.0),
                meta,
                META,
                p.t.text3,
            ),
            None => p.text(
                Rect::new(x + tw + 8.0, y, 200.0, 32.0),
                meta,
                META,
                p.t.text3,
            ),
        }
    }
}

// ---- いまの配信 ----

fn now(app: &App, p: &mut P, x: f32, y: f32, w: f32) -> f32 {
    let t = *p.t;
    let loading = app.channel_status == ChannelStatus::Loading;
    let meta = if loading {
        "読み込み中".to_string()
    } else if app.channel.is_some() {
        format!("{} に取得", app.fetched_label)
    } else {
        String::new()
    };
    let signed_in = app.user.is_some();
    let right = if signed_in { x + w - 32.0 - 8.0 } else { x + w };
    section_head(p, x, y, "いまの配信", &meta, Some(right));
    if signed_in {
        p.icon_button(
            Rect::new(x + w - 32.0, y, 32.0, 32.0),
            glyph::REFRESH,
            Hit::Refresh,
            "Twitch から読み直す（F5）",
            !loading,
        );
    }
    let cy = y + 44.0;
    let ix = x + 20.0;
    let iw = w - 40.0;
    let lead = Para::new(BODY, 22.0);
    let client_ready = !crate::twitch::client_id().is_empty();
    // 先に高さを決める
    enum Body<'a> {
        SignedOut(&'static str),
        Skeleton,
        Failed(&'a str),
        Channel(&'a ChannelInfo),
    }
    let body = if !signed_in {
        Body::SignedOut(if client_ready {
            "Twitch にログインすると、いまの配信情報を読み込み、プリセットをそのまま反映できます"
        } else {
            "Client ID が入っていないため、ログインできません。README の「Client ID の登録」を見てください"
        })
    } else if let Some(ch) = &app.channel {
        Body::Channel(ch)
    } else if let ChannelStatus::Error(m) = &app.channel_status {
        Body::Failed(m)
    } else {
        Body::Skeleton
    };
    let title_para = Para::new(ts(17.0, 500), 26.0);
    let inner_h = match &body {
        Body::SignedOut(m) => {
            gfx::para_height(m, &lead, iw) + if client_ready { 16.0 + 36.0 } else { 0.0 }
        }
        Body::Skeleton => 96.0 + 16.0 + 20.0 + 8.0 + 20.0,
        Body::Failed(m) => gfx::para_height(m, &Para::new(SMALL, 20.0), iw) + 16.0 + 36.0,
        Body::Channel(ch) => {
            let title = if ch.title.is_empty() {
                "（タイトルなし）"
            } else {
                &ch.title
            };
            let tags = widgets::tags_height(&ch.tags, iw);
            96.0 + 16.0
                + gfx::para_height(title, &title_para, iw)
                + if tags > 0.0 { 12.0 + tags } else { 0.0 }
                + 16.0
                + 20.0
                + 20.0
                + 1.0
                + 20.0
                + 36.0
                + 8.0
                + 36.0
        }
    };
    let card = Rect::new(x, cy, w, inner_h + 40.0);
    p.card(card, t.hair);
    let mut y = cy + 20.0;
    match body {
        Body::SignedOut(m) => {
            y += p.para(Rect::new(ix, y, iw, 200.0), m, &lead, t.text2);
            if client_ready {
                y += 16.0;
                let b = Btn::new(Kind::Primary);
                p.button(
                    Rect::new(ix, y, b.width("Twitch でログイン"), 36.0),
                    "Twitch でログイン",
                    b,
                    Hit::NowLogin,
                    None,
                );
            }
        }
        Body::Skeleton => {
            p.c.fill_round(Rect::new(ix, y, 72.0, 96.0), 6.0, t.raised);
            let rx = ix + 88.0;
            let rw = iw - 88.0;
            p.c.fill_round(Rect::new(rx, y + 4.0, rw * 0.6, 16.0), 6.0, t.raised);
            p.c.fill_round(Rect::new(rx, y + 28.0, rw * 0.4, 12.0), 6.0, t.raised);
            y += 96.0 + 16.0;
            p.c.fill_round(Rect::new(ix, y, iw, 20.0), 6.0, t.raised);
            y += 28.0;
            p.c.fill_round(Rect::new(ix, y, iw * 0.6, 20.0), 6.0, t.raised);
        }
        Body::Failed(m) => {
            let m = if m.is_empty() {
                "読み込めませんでした"
            } else {
                m
            };
            y += p.para(
                Rect::new(ix, y, iw, 200.0),
                m,
                &Para::new(SMALL, 20.0),
                t.danger,
            );
            y += 16.0;
            let b = Btn::new(Kind::Secondary).lead(glyph::REFRESH);
            p.button(
                Rect::new(ix, y, b.width("もう一度読み込む"), 36.0),
                "もう一度読み込む",
                b,
                Hit::NowRetry,
                None,
            );
        }
        Body::Channel(ch) => {
            let art = Rect::new(ix, y, 72.0, 96.0);
            let img = ch
                .category
                .as_ref()
                .and_then(|c| app.images.get(&format!("art:{}", c.id)));
            match img {
                Some(img) => p.c.image(art, img, 6.0),
                None => {
                    p.c.fill_round(art, 6.0, t.raised);
                    p.c.text(
                        art,
                        "カテゴリなし",
                        ts(11.0, 400),
                        t.text3,
                        gfx::Align::Center,
                    );
                }
            }
            let rx = ix + 88.0;
            let rw = iw - 88.0;
            let name = ch
                .category
                .as_ref()
                .map(|c| c.name.as_str())
                .unwrap_or("カテゴリなし");
            let np = Para {
                max_lines: 2,
                ..Para::new(ts(15.0, 500), 20.0)
            };
            let nh = p.para(Rect::new(rx, y + 4.0, rw, 40.0), name, &np, t.text);
            let who = if ch.name.is_empty() {
                &ch.login
            } else {
                &ch.name
            };
            p.text(
                Rect::new(rx, y + 4.0 + nh + 4.0, rw, 18.0),
                who,
                SMALL,
                t.text2,
            );
            y += 96.0 + 16.0;
            let title = if ch.title.is_empty() {
                "（タイトルなし）"
            } else {
                &ch.title
            };
            y += p.para(Rect::new(ix, y, iw, 400.0), title, &title_para, t.text);
            if !ch.tags.is_empty() {
                y += 12.0;
                y += p.tags(Rect::new(ix, y, iw, 0.0), &ch.tags, false);
            }
            y += 16.0;
            p.lamp((ix + 4.0, y + 10.0), 4.0, true, 1.0);
            p.text(
                Rect::new(ix + 16.0, y, iw - 16.0, 20.0),
                "Twitch に出ている内容",
                SMALL,
                t.text2,
            );
            y += 20.0 + 20.0;
            p.hair(ix, y, iw);
            y += 1.0 + 20.0;
            let b = Btn::new(Kind::Secondary).lead(glyph::BOOKMARK);
            p.button(
                Rect::new(ix, y, iw, 36.0),
                "プリセットに保存",
                b,
                Hit::SaveFromChannel,
                None,
            );
            y += 36.0 + 8.0;
            let half = (iw - 8.0) / 2.0;
            let b = Btn::new(Kind::Secondary);
            p.button(
                Rect::new(ix, y, half, 36.0),
                "告知文をコピー",
                b,
                Hit::CopyNow,
                None,
            );
            p.button(
                Rect::new(ix + half + 8.0, y, half, 36.0),
                "X で投稿",
                b,
                Hit::PostNow,
                None,
            );
        }
    }
    44.0 + card.h
}

// ---- プリセット ----

/// カードの高さ（描かずに測る）。
fn card_height(p: &Preset, w: f32, live: bool) -> f32 {
    let body_w = w - 56.0;
    let (title, chips) = counter_text(&p.title, p.count);
    let para = Para {
        max_lines: 2,
        chips: &chips,
        ..Para::new(ts(15.0, 500), 22.0)
    };
    let live_w = if live { live_width() } else { 0.0 };
    let th = gfx::para_height(&title, &para, body_w - live_w).max(22.0);
    let memo = if p.memo.is_empty() { 0.0 } else { 8.0 + 20.0 };
    16.0 + th + 8.0 + 24.0 + memo + 16.0 + 56.0
}

fn live_width() -> f32 {
    8.0 + 6.0 + 6.0 + gfx::measure("反映中", ts(12.0, 400)).ceil() + 1.0
}

fn presets(app: &mut App, p: &mut P, x: f32, y: f32, w: f32) -> f32 {
    let n = app.store.data.presets.len();
    let meta = if n > 0 {
        format!("{n} 件")
    } else {
        String::new()
    };
    section_head(p, x, y, "プリセット", &meta, None);
    let b = Btn::new(Kind::Secondary).small().lead(glyph::ADD);
    let bw = b.width("プリセットを追加");
    p.button(
        Rect::new(x + w - bw, y, bw, 32.0),
        "プリセットを追加",
        b,
        Hit::AddPreset,
        None,
    );
    let gy = y + 44.0;
    app.card_rects.clear();
    if n == 0 {
        app.grid_cols = 1;
        return 44.0 + empty(p, x, gy, w);
    }

    let cols = (((w + GAP) / (CARD_MIN + GAP)).floor() as usize).max(1);
    let cw = (w - GAP * (cols - 1) as f32) / cols as f32;
    app.grid_cols = cols;
    let channel = app.channel.as_ref();
    let lives: Vec<bool> = app
        .store
        .data
        .presets
        .iter()
        .map(|pr| channel.is_some_and(|ch| text::matches_channel(pr, ch)))
        .collect();
    let heights: Vec<f32> = app
        .store
        .data
        .presets
        .iter()
        .zip(&lives)
        .map(|(pr, live)| card_height(pr, cw, *live))
        .collect();
    let signed_in = app.user.is_some();
    let any_busy = !app.busy.is_empty();
    let dragging = app.drag.as_ref().map(|d| d.index);
    let mut ry = gy;
    let mut rects = Vec::with_capacity(n);
    for (row, chunk) in heights.chunks(cols).enumerate() {
        let rh = chunk.iter().copied().fold(0.0f32, f32::max);
        for (col, _) in chunk.iter().enumerate() {
            let i = row * cols + col;
            let r = Rect::new(x + col as f32 * (cw + GAP), ry, cw, rh);
            rects.push(r);
            let pr = &app.store.data.presets[i];
            let busy_set = app.busy.contains(&format!("{}:set", pr.id));
            let busy_inc = app.busy.contains(&format!("{}:inc", pr.id));
            let old = p.c.alpha;
            if dragging == Some(i) {
                p.c.alpha = 0.4;
            }
            card(
                p,
                r,
                i,
                pr,
                &CardState {
                    live: lives[i],
                    signed_in,
                    any_busy,
                    busy_set,
                    busy_inc,
                    dragging: dragging == Some(i),
                },
                &app.images,
            );
            p.c.alpha = old;
        }
        ry += rh + GAP;
    }
    app.card_rects = rects;
    44.0 + (ry - GAP - gy)
}

struct CardState {
    live: bool,
    signed_in: bool,
    any_busy: bool,
    busy_set: bool,
    busy_inc: bool,
    dragging: bool,
}

fn card(
    p: &mut P,
    r: Rect,
    i: usize,
    pr: &Preset,
    s: &CardState,
    images: &std::collections::HashMap<String, crate::net::image::Image>,
) {
    let t = *p.t;
    let border = if s.live {
        with_alpha(t.lamp, 0.45)
    } else {
        t.hair
    };
    p.card(r, border);
    p.grip(
        Rect::new(r.x + 8.0, r.y + 16.0, 24.0, 32.0),
        Hit::Grip(i),
        s.dragging,
    );

    let bx = r.x + 40.0;
    let bw = r.w - 56.0;
    let mut y = r.y + 16.0;
    // タイトル（回数はチップ）と「反映中」
    let live_w = if s.live { live_width() } else { 0.0 };
    let (title, chips) = counter_text(&pr.title, pr.count);
    let para = Para {
        max_lines: 2,
        chips: &chips,
        ..Para::new(ts(15.0, 500), 22.0)
    };
    let tr = Rect::new(bx, y, bw - live_w, 44.0);
    let th = p.para(tr, &title, &para, t.text).max(22.0);
    p.region(Rect::new(tr.x, tr.y, tr.w, th), Hit::Inert, Some(&title));
    if s.live {
        let lx = bx + bw - live_w + 8.0;
        p.lamp((lx + 3.0, y + 11.0), 3.0, false, 1.0);
        p.text(
            Rect::new(lx + 12.0, y, live_w - 20.0, 22.0),
            "反映中",
            ts(12.0, 400),
            t.accent_ink,
        );
    }
    y += th + 8.0;

    // カテゴリとタグ
    let mut mx = bx;
    if let Some(c) = &pr.category
        && let Some(img) = images.get(&format!("arts:{}", c.id))
    {
        p.c.image(Rect::new(mx, y, 18.0, 24.0), img, 3.0);
        mx += 18.0 + 8.0;
    }
    let (cat, color) = match &pr.category {
        Some(c) => (c.name.as_str(), t.text2),
        None => ("カテゴリなし", t.text3),
    };
    let cat_w = (gfx::measure(cat, SMALL).ceil() + 1.0).min(bw * 0.5);
    p.text(Rect::new(mx, y, cat_w, 24.0), cat, SMALL, color);
    mx += cat_w + 8.0;
    if !pr.tags.is_empty() && mx < bx + bw {
        p.tags(Rect::new(mx, y + 2.0, bx + bw - mx, 20.0), &pr.tags, true);
    }
    y += 24.0;

    if !pr.memo.is_empty() {
        y += 8.0;
        let mr = Rect::new(bx, y, bw, 20.0);
        p.text(mr, &pr.memo, SMALL, t.text3);
        p.region(mr, Hit::Inert, Some(&pr.memo));
    }

    // 下の操作
    let ay = r.bottom() - 56.0;
    p.hair(r.x + 1.0, ay, r.w - 2.0);
    let by = ay + 12.0;
    let need_login = (!s.signed_in).then_some("ログインすると使えます");
    let enabled = s.signed_in && !s.any_busy;
    let b = Btn::new(Kind::Primary)
        .small()
        .enabled(enabled)
        .busy(s.busy_set);
    let aw = b.width("適用");
    p.button(
        Rect::new(r.x + 16.0, by, aw, 32.0),
        "適用",
        b,
        Hit::Apply(i),
        need_login,
    );
    let right = r.right() - 12.0;
    let more = Rect::new(right - 32.0, by, 32.0, 32.0);
    p.icon_button(more, glyph::MORE, Hit::More(i), "ほかの操作", true);
    p.icon_button(
        more.offset(-40.0, 0.0),
        glyph::EDIT,
        Hit::EditPreset(i),
        "編集",
        true,
    );
    p.icon_button(
        more.offset(-80.0, 0.0),
        glyph::COPY,
        Hit::CopyPreset(i),
        "告知文をコピー",
        true,
    );
    if text::has_counter(&pr.title) {
        let next = pr.count.saturating_add(1).to_string();
        let b = Btn::new(Kind::Secondary)
            .small()
            .chip(&next)
            .enabled(enabled)
            .busy(s.busy_inc);
        let iw = b.width("加算して適用");
        let tip = need_login
            .map(String::from)
            .unwrap_or_else(|| format!("配信回数を {next} にして反映します"));
        let ir = Rect::new(r.x + 16.0 + aw + 8.0, by, iw, 32.0);
        // 狭くて右のアイコンに重なるときは出さない
        if ir.right() <= more.x - 80.0 - 8.0 {
            p.button(ir, "加算して適用", b, Hit::ApplyInc(i), Some(&tip));
        }
    }
}

/// プリセットが無いときの案内。高さを返す。
fn empty(p: &mut P, x: f32, y: f32, w: f32) -> f32 {
    let t = *p.t;
    let iw = (w - 64.0).max(10.0);
    let text_w = iw.min(576.0);
    let msg = "よく使うタイトル・カテゴリ・タグを登録しておくと、配信前に1回押すだけで切り替えられます。タイトルに {n} を入れると、その場所に配信回数が入ります";
    let chips = msg
        .find("{n}")
        .map(|i| vec![(msg[..i].encode_utf16().count() as u32, 3)])
        .unwrap_or_default();
    let para = Para {
        chips: &chips,
        ..Para::new(BODY, 22.0)
    };
    let th = gfx::para_height(msg, &para, text_w);
    let h = 32.0 + 22.0 + 8.0 + th + 8.0 + 8.0 + 36.0 + 32.0;
    let r = Rect::new(x, y, w, h);
    p.c.stroke_dashed(r, t.hair_strong);
    let mut yy = y + 32.0;
    p.text(
        Rect::new(x + 32.0, yy, iw, 22.0),
        "プリセットはまだありません",
        ts(15.0, 500),
        t.text,
    );
    yy += 22.0 + 8.0;
    p.para(
        Rect::new(x + 32.0, yy, text_w, th + 4.0),
        msg,
        &para,
        t.text2,
    );
    yy += th + 16.0;
    let b = Btn::new(Kind::Primary);
    p.button(
        Rect::new(x + 32.0, yy, b.width("最初のプリセットを作る"), 36.0),
        "最初のプリセットを作る",
        b,
        Hit::EmptyAdd,
        None,
    );
    h
}

// ---- 通知 ----

fn toasts(app: &App, p: &mut P, f: &Frame) {
    let t = *p.t;
    let mut bottom = f.h - 24.0;
    for toast in app.toasts.iter().rev() {
        let max_w = 520.0f32.min(f.w - 32.0);
        let tw = gfx::measure(&toast.text, BODY).ceil() + 1.0;
        let w = (16.0 + 16.0 + 10.0 + tw + 16.0).min(max_w);
        let r = Rect::new(((f.w - w) / 2.0).round(), bottom - 40.0, w, 40.0);
        p.c.shadow(r, 10.0, with_alpha(t.shadow, t.shadow.a * 0.6));
        p.c.fill_round(r, 10.0, t.card);
        let border = if toast.error {
            with_alpha(t.danger, 0.5)
        } else {
            t.hair_strong
        };
        p.c.stroke_round(r, 10.0, border, 1.0);
        let (g, gc) = if toast.error {
            (glyph::ERROR, t.danger)
        } else {
            (glyph::CHECK, t.text2)
        };
        p.c.glyph(Rect::new(r.x + 16.0, r.y, 16.0, 40.0), g, 14.0, gc);
        p.text(
            Rect::new(r.x + 42.0, r.y, w - 42.0 - 16.0, 40.0),
            &toast.text,
            BODY,
            t.text,
        );
        bottom -= 40.0 + 8.0;
    }
}
