//! シート（編集・設定・ログイン・確認）。画面の真ん中に浮かぶ面で、後ろを暗くする。
//! 見た目は Tauri 版の dialog.sheet に合わせる。高さは前回描いた中身の高さで決め、
//! 変わったら描き直す。入りきらない分はホイールで動かす。

use windows::Win32::Foundation::HWND;

use super::edit::{self, Edits, Opts};
use super::gfx::{self, Align, Para, Rect, mono, ts};
use super::view::{Frame, counter_text};
use super::widgets::{
    BODY, BODY_MED, Btn, HINT, Kind, META, P, R_SHEET, R_TAG, R_UI, SMALL, SMALL_MED, glyph,
};
use super::{Field, Hit};
use crate::app::{App, Login, TOKENS};
use crate::core::model::{Category, ChannelInfo, Preset, now_ms, now_secs};
use crate::core::{announce, text};

/// カテゴリの候補を一度に見せる数。
pub const LIST_ROWS: usize = 6;
const ROW_H: f32 = 40.0;

pub enum Search {
    Idle,
    Searching,
    Found(Vec<Category>),
    Error(String),
}

/// 編集中のプリセット（入力欄の中身もここに写して持つ）。
pub struct Editor {
    pub id: Option<String>,
    pub from_channel: bool,
    pub title: String,
    pub count: String,
    pub category: Option<Category>,
    pub search: String,
    pub results: Search,
    pub list_open: bool,
    /// 矢印キーで選んでいる候補。
    pub active: usize,
    /// 一覧の先頭に見せている候補。
    pub list_top: usize,
    /// 検索の通し番号（古い結果を捨てる）。
    pub seq: u64,
    pub tags: Vec<String>,
    pub tag_text: String,
    pub tag_problem: Option<String>,
    pub memo: String,
    pub error: Option<String>,
    /// 次に描いたあとでフォーカスを置く入力欄。
    pub focus: Option<Field>,
}

impl Editor {
    fn base(title: String, category: Option<Category>, tags: Vec<String>) -> Editor {
        Editor {
            id: None,
            from_channel: false,
            title,
            count: "0".into(),
            category,
            search: String::new(),
            results: Search::Idle,
            list_open: false,
            active: 0,
            list_top: 0,
            seq: 0,
            tags,
            tag_text: String::new(),
            tag_problem: None,
            memo: String::new(),
            error: None,
            focus: Some(Field::Title),
        }
    }

    pub fn empty() -> Editor {
        Editor::base(String::new(), None, Vec::new())
    }

    pub fn from_preset(p: &Preset) -> Editor {
        let mut ed = Editor::base(p.title.clone(), p.category.clone(), p.tags.clone());
        ed.id = Some(p.id.clone());
        ed.count = p.count.to_string();
        ed.memo = p.memo.clone();
        ed
    }

    pub fn from_channel(ch: &ChannelInfo) -> Editor {
        let mut ed = Editor::base(ch.title.clone(), ch.category.clone(), ch.tags.clone());
        ed.from_channel = true;
        ed
    }

    /// 配信回数の欄の値（読めなければ 0）。
    pub fn count_value(&self) -> u32 {
        self.count.trim().parse::<u32>().unwrap_or(0).min(99_999)
    }
}

pub struct SettingsState {
    pub template: String,
    /// ひな形を打ったが、まだ保存していない。
    pub dirty: bool,
}

impl SettingsState {
    pub fn new(template: &str) -> SettingsState {
        SettingsState {
            template: template.to_string(),
            dirty: false,
        }
    }
}

pub enum SheetKind {
    Editor(Box<Editor>),
    Settings(SettingsState),
    Login,
}

pub struct Sheet {
    pub kind: SheetKind,
    pub scroll: f32,
    /// 前回描いた中身の高さ（0 はまだ描いていない）。
    pub content_h: f32,
    pub max_scroll: f32,
}

impl Sheet {
    pub fn new(kind: SheetKind) -> Sheet {
        Sheet {
            kind,
            scroll: 0.0,
            content_h: 0.0,
            max_scroll: 0.0,
        }
    }
}

type Action = Box<dyn FnOnce(&mut App)>;

/// 確かめる画面（削除・置き換え）。
pub struct Confirm {
    pub title: String,
    pub text: String,
    pub ok: String,
    pub action: Option<Action>,
    pub content_h: f32,
}

impl Confirm {
    pub fn new(
        title: &str,
        text: impl Into<String>,
        ok: &str,
        action: impl FnOnce(&mut App) + 'static,
    ) -> Confirm {
        Confirm {
            title: title.into(),
            text: text.into(),
            ok: ok.into(),
            action: Some(Box::new(action)),
            content_h: 0.0,
        }
    }
}

/// 入力欄（EDIT）を置く道具。見えている所に入りきるときだけ出す。
struct Placer<'a> {
    hwnd: HWND,
    edits: &'a mut Edits<Field>,
    scale: f32,
    dpi: u32,
    view: Rect,
    /// 候補の一覧が重なる所（入力欄は一覧より上に出てしまうので隠す）。
    blocked: Option<Rect>,
    hidden: bool,
}

impl Placer<'_> {
    fn place(&mut self, field: Field, r: Rect, initial: &str, placeholder: &str, opts: Opts) {
        let visible = !self.hidden
            && r.y >= self.view.y
            && r.bottom() <= self.view.bottom()
            && self.blocked.is_none_or(|b| b.intersect(&r).is_none());
        self.edits.place(
            self.hwnd,
            field,
            r.to_px(self.scale),
            visible,
            initial,
            placeholder,
            self.dpi,
            opts,
        );
    }
}

const fn opts(send: u32, limit: u32) -> Opts {
    Opts {
        multiline: false,
        number: false,
        mono: false,
        limit,
        send,
    }
}

/// 後ろの暗い幕とシートの面を描き、中身を draw で描く。中身の高さを返す。
fn frame(
    p: &mut P,
    f: &Frame,
    width: f32,
    content_h: f32,
    scroll: f32,
    backdrop: Hit,
    draw: impl FnOnce(&mut P, Rect, f32) -> f32,
) -> (f32, Rect) {
    let t = *p.t;
    let all = Rect::new(0.0, 0.0, f.w, f.h);
    p.c.fill(all, t.backdrop);
    p.region(all, backdrop, None);
    let w = width.min(f.w - 32.0).max(200.0);
    let h = if content_h > 0.0 {
        content_h.min(f.h - 48.0)
    } else {
        f.h - 48.0
    }
    .max(80.0);
    let r = Rect::new(((f.w - w) / 2.0).round(), ((f.h - h) / 2.0).round(), w, h);
    p.c.shadow(r, R_SHEET, t.shadow);
    p.c.fill_round(r, R_SHEET, t.card);
    p.region(r, Hit::SheetBody, None);
    p.c.push_clip(r);
    p.ui.clip = Some(r);
    let used = draw(p, r, r.y - scroll);
    p.ui.clip = None;
    p.c.pop_clip();
    p.c.stroke_round(r, R_SHEET, t.hair_strong, 1.0);
    (used, r)
}

/// 見出しと閉じるボタン。
fn head(p: &mut P, r: Rect, y: f32, title: &str) {
    p.text(
        Rect::new(r.x + 24.0, y, r.w - 48.0 - 32.0, 24.0),
        title,
        ts(16.0, 500),
        p.t.text,
    );
    p.icon_button(
        Rect::new(r.right() - 24.0 - 32.0 + 8.0, y - 4.0, 32.0, 32.0),
        glyph::CLOSE,
        Hit::CloseSheet,
        "閉じる",
        true,
    );
}

/// 欄の名前と、右の文字数（超えたら赤）。
fn label(p: &P, x: f32, y: f32, w: f32, name: &str, count: Option<(usize, usize)>) {
    p.text(Rect::new(x, y, w, 20.0), name, SMALL_MED, p.t.text2);
    if let Some((n, max)) = count {
        let color = if n > max { p.t.danger } else { p.t.text3 };
        p.text_right(Rect::new(x, y, w, 20.0), &format!("{n}/{max}"), META, color);
    }
}

/// 小さい説明文。描いた高さを返す。
fn hint(p: &P, r: Rect, text: &str, error: bool) -> f32 {
    let color = if error { p.t.danger } else { p.t.text3 };
    p.para(r, text, &Para::new(HINT, 18.0), color)
}

/// 開いているシートを描く。
pub fn paint_sheet(app: &mut App, p: &mut P, f: &Frame) {
    let Some(mut sheet) = app.sheet.take() else {
        app.list_rect = None;
        return;
    };
    let hidden = app.confirm.is_some();
    let (width, backdrop) = match &sheet.kind {
        SheetKind::Editor(_) => (560.0, Hit::Inert),
        SheetKind::Settings(_) => (640.0, Hit::Backdrop),
        SheetKind::Login => (560.0, Hit::Backdrop),
    };
    let scroll = sheet.scroll;
    let content_h = sheet.content_h;
    let mut list_rect = None;
    let (used, r) = frame(p, f, width, content_h, scroll, backdrop, |p, r, top| {
        let mut pl = Placer {
            hwnd: app.hwnd,
            edits: &mut app.edits,
            scale: f.scale,
            dpi: f.dpi,
            view: r,
            blocked: None,
            hidden,
        };
        match &mut sheet.kind {
            SheetKind::Editor(ed) => {
                let signed_in = app.user.is_some();
                let (h, list) = editor(p, &mut pl, r, top, ed, signed_in, &app.images);
                list_rect = list;
                h
            }
            SheetKind::Settings(st) => {
                // 入力欄を借りているので、ほかは項目ごとに読む
                let a = AppView {
                    user: app.user.as_ref(),
                    channel: app.channel.as_ref(),
                    first: app.store.data.presets.first(),
                    theme: &app.store.data.settings.theme,
                    close_to_tray: app.store.data.settings.close_to_tray,
                    images: &app.images,
                };
                settings(p, &mut pl, r, top, st, a)
            }
            SheetKind::Login => login(p, r, top, &app.login),
        }
    });
    if (used - sheet.content_h).abs() > 0.5 {
        sheet.content_h = used;
        app.invalidate();
    }
    let visible_h = r.h;
    sheet.max_scroll = (sheet.content_h - visible_h).max(0.0);
    sheet.scroll = sheet.scroll.clamp(0.0, sheet.max_scroll);
    app.list_rect = list_rect;
    app.sheet = Some(sheet);
}

/// 設定の画面に要る、App の中身（読むだけ）。
struct AppView<'a> {
    user: Option<&'a crate::core::model::UserView>,
    channel: Option<&'a ChannelInfo>,
    first: Option<&'a Preset>,
    theme: &'a str,
    close_to_tray: bool,
    images: &'a std::collections::HashMap<String, crate::net::image::Image>,
}

// ---- 編集 ----

fn editor(
    p: &mut P,
    pl: &mut Placer,
    r: Rect,
    top: f32,
    ed: &mut Editor,
    signed_in: bool,
    images: &std::collections::HashMap<String, crate::net::image::Image>,
) -> (f32, Option<Rect>) {
    let t = *p.t;
    let x = r.x + 24.0;
    let w = r.w - 48.0;
    let mut y = top + 20.0;
    let title = if ed.id.is_some() {
        "プリセットを編集"
    } else if ed.from_channel {
        "いまの配信をプリセットにする"
    } else {
        "プリセットを追加"
    };
    head(p, r, y, title);
    y += 24.0 + 16.0;

    // タイトル
    let n = ed.count_value();
    let counter = text::has_counter(&ed.title);
    let filled_len = text::char_count(&text::fill_counter(ed.title.trim(), n));
    label(p, x, y, w, "タイトル", Some((filled_len, text::TITLE_MAX)));
    y += 28.0;
    let fr = Rect::new(x, y, w, 36.0);
    input(
        p,
        pl,
        fr,
        Field::Title,
        &ed.title,
        "",
        opts(edit::SEND_ENTER, 200),
    );
    y += 44.0;
    if counter {
        let lead = "反映されるタイトル: ";
        let (filled, mut chips) = counter_text(ed.title.trim(), n);
        let shift = lead.encode_utf16().count() as u32;
        for c in &mut chips {
            c.0 += shift;
        }
        let all = format!("{lead}{filled}");
        let para = Para {
            chips: &chips,
            ..Para::new(SMALL, 20.0)
        };
        y += p.para(Rect::new(x, y, w, 200.0), &all, &para, t.text2);
    } else {
        let para = Para {
            chips: &[(0, 3)],
            ..Para::new(HINT, 18.0)
        };
        y += p.para(
            Rect::new(x, y, w, 100.0),
            "{n} を入れると、その場所に配信回数が入ります",
            &para,
            t.text3,
        );
    }
    y += 16.0;

    // 配信回数
    if counter {
        label(p, x, y, w, "配信回数", None);
        y += 28.0;
        let fr = Rect::new(x, y, 96.0, 36.0);
        let o = Opts {
            number: true,
            mono: true,
            ..opts(edit::SEND_ENTER, 5)
        };
        input(p, pl, fr, Field::Count, &ed.count, "", o);
        let hr = Rect::new(x + 108.0, y, w - 108.0, 36.0);
        let hh = gfx::para_height(
            "「適用」はこの回数、「加算して適用」は1つ進めた回数で反映します",
            &Para::new(HINT, 18.0),
            hr.w,
        );
        hint(
            p,
            Rect::new(hr.x, y + ((36.0 - hh) / 2.0).max(0.0), hr.w, hh),
            "「適用」はこの回数、「加算して適用」は1つ進めた回数で反映します",
            false,
        );
        y += 36.0f32.max(hh) + 16.0;
    }

    // カテゴリ
    label(p, x, y, w, "カテゴリ", None);
    y += 28.0;
    let mut list = None;
    if let Some(c) = &ed.category {
        let br = Rect::new(x, y, w, 44.0);
        p.c.fill_round(br, R_UI, t.raised);
        p.c.stroke_round(br, R_UI, t.hair, 1.0);
        let ar = Rect::new(x + 8.0, y + 6.0, 24.0, 32.0);
        match images.get(&format!("arts:{}", c.id)) {
            Some(img) => p.c.image(ar, img, 3.0),
            None => p.c.fill_round(ar, 3.0, t.raised2),
        }
        p.text(
            Rect::new(x + 42.0, y, w - 42.0 - 44.0, 44.0),
            &c.name,
            BODY,
            t.text,
        );
        p.icon_button(
            Rect::new(br.right() - 4.0 - 32.0, y + 6.0, 32.0, 32.0),
            glyph::CLOSE,
            Hit::EdClearCategory,
            "カテゴリを外す",
            true,
        );
        y += 44.0;
    } else {
        let fr = Rect::new(x, y, w, 36.0);
        if signed_in {
            let focused = pl.edits.is_focused(&Field::Search);
            let hover = p.ui.is_hover(&Hit::EdField(Field::Search));
            p.input_frame(fr, focused, hover);
            p.region(fr, Hit::EdField(Field::Search), None);
            p.c.glyph(
                Rect::new(x + 10.0, y, 16.0, 36.0),
                glyph::SEARCH,
                14.0,
                t.text3,
            );
            pl.place(
                Field::Search,
                Rect::new(x + 36.0, y + 8.0, w - 48.0, 20.0),
                &ed.search,
                "カテゴリを検索",
                opts(edit::SEND_ENTER | edit::SEND_ARROWS, 100),
            );
            if ed.list_open && !ed.search.trim().is_empty() {
                let rows = match &ed.results {
                    Search::Found(l) if !l.is_empty() => l.len().min(LIST_ROWS),
                    _ => 1,
                };
                let lr = Rect::new(x, y + 40.0, w, rows as f32 * ROW_H + 8.0);
                list = Some(lr);
                pl.blocked = Some(lr);
            }
        } else {
            let old = p.c.alpha;
            p.c.alpha = 0.6;
            p.input_frame(fr, false, false);
            p.c.glyph(
                Rect::new(x + 10.0, y, 16.0, 36.0),
                glyph::SEARCH,
                14.0,
                t.text3,
            );
            p.text(
                Rect::new(x + 36.0, y, w - 48.0, 36.0),
                "ログインすると検索できます",
                BODY,
                t.text3,
            );
            p.c.alpha = old;
        }
        y += 36.0;
    }
    y += 16.0;

    // タグ
    label(p, x, y, w, "タグ", Some((ed.tags.len(), text::TAGS_MAX)));
    y += 28.0;
    y += tag_box(p, pl, Rect::new(x, y, w, 0.0), ed);
    y += 8.0;
    let tag_hint = ed
        .tag_problem
        .clone()
        .unwrap_or_else(|| "Enter かカンマで追加。空白と半角記号は使えません".into());
    y += hint(
        p,
        Rect::new(x, y, w, 100.0),
        &tag_hint,
        ed.tag_problem.is_some(),
    );
    y += 16.0;

    // メモ
    label(
        p,
        x,
        y,
        w,
        "メモ",
        Some((text::char_count(&ed.memo), text::MEMO_MAX)),
    );
    y += 28.0;
    let fr = Rect::new(x, y, w, 58.0);
    let o = Opts {
        multiline: true,
        ..opts(0, 600)
    };
    input(p, pl, fr, Field::Memo, &ed.memo, "", o);
    y += 66.0;
    y += hint(
        p,
        Rect::new(x, y, w, 100.0),
        "自分用の覚え書き。Twitch には送りません",
        false,
    );
    y += 16.0;

    if let Some(e) = &ed.error {
        y += p.para(
            Rect::new(x, y, w, 200.0),
            e,
            &Para::new(SMALL, 20.0),
            t.danger,
        );
        y += 16.0;
    }

    // 下のボタン
    y += 4.0;
    if ed.id.is_some() {
        let b = Btn::new(Kind::DangerQuiet);
        p.button(
            Rect::new(x, y, b.width("削除"), 36.0),
            "削除",
            b,
            Hit::EdDelete,
            None,
        );
    }
    let save = if ed.id.is_some() { "保存" } else { "追加" };
    let bs = Btn::new(Kind::Primary);
    let sw = bs.width(save);
    let bc = Btn::new(Kind::Secondary);
    let cw = bc.width("キャンセル");
    p.button(
        Rect::new(x + w - sw, y, sw, 36.0),
        save,
        bs,
        Hit::EdSave,
        None,
    );
    p.button(
        Rect::new(x + w - sw - 8.0 - cw, y, cw, 36.0),
        "キャンセル",
        bc,
        Hit::CloseSheet,
        None,
    );
    y += 36.0 + 24.0;

    // 候補の一覧（ほかの物より上に描く）
    if let Some(lr) = list {
        combo_list(p, lr, ed, images);
    }
    (y - top, list)
}

/// 入力欄の枠と、その中の EDIT。
fn input(p: &mut P, pl: &mut Placer, fr: Rect, field: Field, initial: &str, ph: &str, o: Opts) {
    let focused = pl.edits.is_focused(&field);
    let hover = p.ui.is_hover(&Hit::EdField(field));
    p.input_frame(fr, focused, hover);
    p.region(fr, Hit::EdField(field), None);
    let er = if o.multiline {
        fr.inset(12.0, 8.0, 12.0, 8.0)
    } else {
        Rect::new(fr.x + 12.0, fr.y + 8.0, fr.w - 24.0, 20.0)
    };
    pl.place(field, er, initial, ph, o);
}

/// タグの入力枠（付けたタグのチップと、打つ欄）。高さを返す。
fn tag_box(p: &mut P, pl: &mut Placer, r: Rect, ed: &Editor) -> f32 {
    let t = *p.t;
    let inner_w = r.w - 16.0;
    // 並びを先に決める
    let mut rects = Vec::with_capacity(ed.tags.len());
    let (mut cx, mut row) = (0.0f32, 0usize);
    for tag in &ed.tags {
        let cw = 8.0 + gfx::measure(tag, SMALL).ceil() + 2.0 + 20.0 + 2.0;
        let cw = cw.min(inner_w);
        if cx > 0.0 && cx + cw > inner_w {
            cx = 0.0;
            row += 1;
        }
        rects.push((cx, row, cw));
        cx += cw + 6.0;
    }
    let full = ed.tags.len() >= text::TAGS_MAX;
    let input_at = if full {
        None
    } else if inner_w - cx >= 120.0 {
        Some((cx, row, inner_w - cx))
    } else {
        Some((0.0, row + 1, inner_w))
    };
    let rows = input_at
        .map_or(row, |(_, r, _)| r)
        .max(if ed.tags.is_empty() { 0 } else { row })
        + 1;
    let h = (8.0 + rows as f32 * 26.0 + (rows - 1) as f32 * 6.0).max(36.0);
    let br = Rect::new(r.x, r.y, r.w, h);
    let focused = pl.edits.is_focused(&Field::Tag);
    let hover = p.ui.is_hover(&Hit::EdField(Field::Tag));
    p.input_frame(br, focused, hover);
    p.region(br, Hit::EdField(Field::Tag), None);
    let row_y = |row: usize| {
        r.y + 4.0
            + row as f32 * 32.0
            + ((h - 8.0 - rows as f32 * 26.0 - (rows - 1) as f32 * 6.0) / 2.0).max(0.0)
    };
    for (i, (tag, (cx, row, cw))) in ed.tags.iter().zip(rects).enumerate() {
        let cr = Rect::new(r.x + 8.0 + cx, row_y(row), cw, 26.0);
        p.c.fill_round(cr, R_TAG, t.raised2);
        p.text(
            Rect::new(cr.x + 8.0, cr.y, cw - 8.0 - 24.0, 26.0),
            tag,
            SMALL,
            t.text,
        );
        let xr = Rect::new(cr.right() - 22.0, cr.y + 3.0, 20.0, 20.0);
        let hit = Hit::EdTagRemove(i);
        if p.ui.is_hover(&hit) {
            p.c.fill_round(xr, 4.0, t.raised);
        }
        p.c.glyph(
            xr,
            glyph::CLOSE,
            10.0,
            if p.ui.is_hover(&hit) { t.text } else { t.text3 },
        );
        p.region(xr, hit, Some(&format!("{tag} を外す")));
    }
    match input_at {
        Some((ix, row, iw)) => {
            let placeholder = if ed.tags.is_empty() {
                "タグを入力"
            } else {
                ""
            };
            let er = Rect::new(r.x + 8.0 + ix + 4.0, row_y(row) + 3.0, iw - 8.0, 20.0);
            pl.place(
                Field::Tag,
                er,
                &ed.tag_text,
                placeholder,
                opts(
                    edit::SEND_ENTER | edit::SEND_BACK_EMPTY | edit::SEND_COMMA,
                    100,
                ),
            );
        }
        None => {
            // 10 個そろったら打つ欄は出さない（描かなければ消える）
        }
    }
    h
}

/// カテゴリの候補の一覧。
fn combo_list(
    p: &mut P,
    lr: Rect,
    ed: &Editor,
    images: &std::collections::HashMap<String, crate::net::image::Image>,
) {
    let t = *p.t;
    p.c.shadow(lr, 12.0, t.shadow);
    p.c.fill_round(lr, 12.0, t.card);
    p.c.stroke_round(lr, 12.0, t.hair_strong, 1.0);
    p.region(lr, Hit::Inert, None);
    let note = |p: &mut P, text: &str, color| {
        p.text(
            Rect::new(lr.x + 16.0, lr.y + 4.0, lr.w - 32.0, ROW_H),
            text,
            SMALL,
            color,
        );
    };
    match &ed.results {
        Search::Idle | Search::Searching => note(p, "検索しています", t.text3),
        Search::Error(m) => note(p, m, t.danger),
        Search::Found(l) if l.is_empty() => note(p, "見つかりませんでした", t.text3),
        Search::Found(l) => {
            for (k, c) in l.iter().enumerate().skip(ed.list_top).take(LIST_ROWS) {
                let row = (k - ed.list_top) as f32;
                let rr = Rect::new(lr.x + 4.0, lr.y + 4.0 + row * ROW_H, lr.w - 8.0, ROW_H);
                let hit = Hit::EdOption(k);
                if k == ed.active || p.ui.is_hover(&hit) {
                    p.c.fill_round(rr, R_UI, t.raised);
                }
                let ar = Rect::new(rr.x + 8.0, rr.y + 4.0, 24.0, 32.0);
                match images.get(&format!("arts:{}", c.id)) {
                    Some(img) => p.c.image(ar, img, 3.0),
                    None => p.c.fill_round(ar, 3.0, t.raised2),
                }
                p.text(
                    Rect::new(rr.x + 44.0, rr.y, rr.w - 52.0, ROW_H),
                    &c.name,
                    BODY,
                    t.text,
                );
                p.region(rr, hit, None);
            }
        }
    }
}

// ---- 設定 ----

fn settings(
    p: &mut P,
    pl: &mut Placer,
    r: Rect,
    top: f32,
    st: &mut SettingsState,
    a: AppView,
) -> f32 {
    let t = *p.t;
    let x = r.x + 24.0;
    let w = r.w - 48.0;
    let mut y = top + 20.0;
    head(p, r, y, "設定");
    y += 24.0 + 20.0;

    let section = |p: &mut P, y: &mut f32, first: bool, name: &str| {
        if !first {
            p.hair(x, *y, w);
            *y += 1.0 + 20.0;
        }
        p.h3(Rect::new(x, *y, w, 20.0), name);
        *y += 20.0 + 8.0;
    };

    // アカウント
    section(p, &mut y, true, "アカウント");
    match a.user {
        Some(u) => {
            let av = Rect::new(x, y, 36.0, 36.0);
            match a.images.get(&format!("av:{}", u.profile_image_url)) {
                Some(img) => p.c.image(av, img, 18.0),
                None => p.c.circle((x + 18.0, y + 18.0), 18.0, t.raised2),
            }
            let b = Btn::new(Kind::Secondary);
            let bw = b.width("ログアウト");
            let who_w = w - 48.0 - bw - 12.0;
            p.text(
                Rect::new(x + 48.0, y, who_w, 18.0),
                &u.display_name,
                BODY_MED,
                t.text,
            );
            p.text(
                Rect::new(x + 48.0, y + 18.0, who_w, 18.0),
                &u.login,
                SMALL,
                t.text2,
            );
            p.button(
                Rect::new(x + w - bw, y, bw, 36.0),
                "ログアウト",
                b,
                Hit::SetLogout,
                None,
            );
        }
        None => {
            let b = Btn::new(Kind::Primary);
            let bw = b.width("Twitch でログイン");
            p.text(
                Rect::new(x, y, w - bw - 12.0, 36.0),
                "ログインしていません",
                BODY,
                t.text,
            );
            p.button(
                Rect::new(x + w - bw, y, bw, 36.0),
                "Twitch でログイン",
                b,
                Hit::SetLogin,
                None,
            );
        }
    }
    y += 36.0 + 20.0;

    // 表示モード
    section(p, &mut y, false, "表示モード");
    let names = ["OS に合わせる", "ライト", "ダーク"];
    let style = ts(13.0, 500);
    let widths: Vec<f32> = names
        .iter()
        .map(|n| gfx::measure(n, style).ceil() + 28.0)
        .collect();
    let seg = Rect::new(x, y, widths.iter().sum::<f32>() + 4.0, 34.0);
    p.c.fill_round(seg, 10.0, t.raised);
    let current = ["system", "light", "dark"]
        .iter()
        .position(|v| *v == a.theme)
        .unwrap_or(0);
    let mut sx = x + 2.0;
    for (k, name) in names.iter().enumerate() {
        let ir = Rect::new(sx, y + 2.0, widths[k], 30.0);
        let hit = Hit::SetTheme(k as u8);
        let checked = k == current;
        if checked {
            p.c.fill_round(ir, 8.0, t.card);
            p.c.stroke_round(ir, 8.0, t.hair_strong, 1.0);
        }
        let color = if checked || p.ui.is_hover(&hit) {
            t.text
        } else {
            t.text2
        };
        p.c.text(ir, name, style, color, Align::Center);
        p.region(ir, hit, None);
        sx += widths[k];
    }
    y += 34.0 + 20.0;

    // ウィンドウ
    section(p, &mut y, false, "ウィンドウ");
    let label_text = "× を押したらタスクトレイにしまう";
    let lw = gfx::measure(label_text, BODY).ceil() + 1.0;
    let row = Rect::new(x, y, 26.0 + lw, 22.0);
    let box_r = Rect::new(x, y + 3.0, 16.0, 16.0);
    if a.close_to_tray {
        p.c.fill_round(box_r, 4.0, t.primary);
        p.c.glyph(box_r, glyph::CHECK, 11.0, t.primary_ink);
    } else {
        p.c.fill_round(box_r, 4.0, t.card);
        let border = if p.ui.is_hover(&Hit::SetTray) {
            t.text2
        } else {
            t.hair_strong
        };
        p.c.stroke_round(box_r, 4.0, border, 1.0);
    }
    p.text(Rect::new(x + 26.0, y, lw, 22.0), label_text, BODY, t.text);
    p.region(row, Hit::SetTray, None);
    y += 22.0 + 8.0;
    y += hint(
        p,
        Rect::new(x, y, w, 100.0),
        "しまったあとは、タスクトレイのアイコンから開くか終了できます",
        false,
    );
    y += 20.0;

    // 告知文のひな形
    section(p, &mut y, false, "告知文のひな形");
    let fr = Rect::new(x, y, w, 98.0);
    let o = Opts {
        multiline: true,
        ..opts(0, 1000)
    };
    input(p, pl, fr, Field::Template, &st.template, "", o);
    y += 98.0 + 8.0;
    let mut tx = x;
    for (k, (token, name)) in TOKENS.iter().enumerate() {
        let tw = gfx::measure(token, mono(12.0)).ceil();
        let nw = gfx::measure(name, HINT).ceil();
        let cw = 8.0 + tw + 6.0 + nw + 8.0;
        if tx > x && tx + cw > x + w {
            tx = x;
            y += 26.0 + 6.0;
        }
        let cr = Rect::new(tx, y, cw, 26.0);
        let hit = Hit::Token(k);
        let hover = p.ui.is_hover(&hit);
        p.c.fill_round(cr, R_TAG, if hover { t.raised2 } else { t.raised });
        p.c.stroke_round(cr, R_TAG, t.hair, 1.0);
        p.text(
            Rect::new(tx + 8.0, y, tw + 1.0, 26.0),
            token,
            mono(12.0),
            t.text2,
        );
        p.text(
            Rect::new(tx + 8.0 + tw + 6.0, y, nw + 1.0, 26.0),
            name,
            HINT,
            t.text3,
        );
        p.region(cr, hit, Some(&format!("{name}を差し込む")));
        tx += cw + 6.0;
    }
    y += 26.0 + 8.0;
    // 見本
    let preview = preview_text(&st.template, &a);
    let pp = Para::new(SMALL, 20.0);
    let ph = gfx::para_height(&preview, &pp, w - 24.0);
    let br = Rect::new(x, y, w, 12.0 + 16.0 + 4.0 + ph + 12.0);
    p.c.fill_round(br, R_UI, t.deep);
    p.c.stroke_round(br, R_UI, t.hair, 1.0);
    p.text(
        Rect::new(x + 12.0, y + 12.0, w - 24.0, 16.0),
        "いまの内容で作ると",
        META,
        t.text3,
    );
    p.para(
        Rect::new(x + 12.0, y + 32.0, w - 24.0, ph + 4.0),
        &preview,
        &pp,
        t.text,
    );
    y += br.h + 20.0;

    // バックアップ
    section(p, &mut y, false, "バックアップ");
    let buttons = [
        (Some(glyph::DOWNLOAD), "すべて書き出す", Hit::ExportAll),
        (Some(glyph::UPLOAD), "読み込んで追加", Hit::ImportAdd),
        (None, "読み込んで置き換え", Hit::ImportReplace),
    ];
    let mut bx = x;
    for (g, name, hit) in buttons {
        let mut b = Btn::new(Kind::Secondary);
        if let Some(g) = g {
            b = b.lead(g);
        }
        let bw = b.width(name);
        if bx > x && bx + bw > x + w {
            bx = x;
            y += 36.0 + 8.0;
        }
        p.button(Rect::new(bx, y, bw, 36.0), name, b, hit, None);
        bx += bw + 8.0;
    }
    y += 36.0 + 8.0;
    y += hint(
        p,
        Rect::new(x, y, w, 100.0),
        "1件は .tsp、すべては .tsb で保存します。どちらも読み込めます",
        false,
    );
    y += 20.0;

    // このアプリ
    section(p, &mut y, false, "このアプリ");
    let name = "StreamStatus for Twitch";
    let nw = gfx::measure(name, BODY).ceil() + 1.0;
    p.text(Rect::new(x, y, nw, 22.0), name, BODY, t.text);
    p.text(
        Rect::new(x + nw + 8.0, y + 1.0, 120.0, 22.0),
        concat!("v", env!("CARGO_PKG_VERSION")),
        META,
        t.text3,
    );
    y += 22.0 + 8.0;
    y += hint(
        p,
        Rect::new(x, y, w, 100.0),
        "プリセットと設定は %APPDATA%\\StreamStatus、ログイン情報は Windows の資格情報マネージャーに保存しています",
        false,
    );
    y += 24.0;
    y - top
}

/// いまの配信、なければ先頭のプリセットで告知文の見本を作る。
fn preview_text(template: &str, a: &AppView) -> String {
    let sample_tags = vec!["日本語".to_string(), "雑談".to_string()];
    let (title, category, tags, n): (String, String, &[String], Option<u32>) =
        match (a.channel, a.first) {
            (Some(ch), _) => (
                ch.title.clone(),
                ch.category
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
                &ch.tags,
                None,
            ),
            (None, Some(p)) => (
                text::fill_counter(&p.title, p.count),
                p.category
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
                &p.tags,
                text::has_counter(&p.title).then_some(p.count),
            ),
            (None, None) => (
                "雑談しながらマシュマロを読む #12".into(),
                "Just Chatting".into(),
                &sample_tags,
                Some(12),
            ),
        };
    let out = announce::render(
        template,
        &announce::Vars {
            title: &title,
            category: &category,
            tags,
            login: a.user.map(|u| u.login.as_str()).unwrap_or("your_channel"),
            name: a
                .user
                .map(|u| u.display_name.as_str())
                .unwrap_or("あなたの表示名"),
            n,
        },
    );
    if out.is_empty() {
        "（空です）".into()
    } else {
        out
    }
}

// ---- ログイン ----

fn login(p: &mut P, r: Rect, top: f32, state: &Login) -> f32 {
    let t = *p.t;
    let x = r.x + 24.0;
    let w = r.w - 48.0;
    let mut y = top + 20.0;
    head(p, r, y, "Twitch にログイン");
    y += 24.0 + 20.0;
    let lead = Para::new(BODY, 22.0);
    match state {
        Login::Idle | Login::Starting => {
            y += p.para(
                Rect::new(x, y, w, 100.0),
                "コードを用意しています",
                &lead,
                t.text2,
            );
        }
        Login::Waiting {
            user_code,
            deadline,
            ..
        } => {
            y += p.para(
                Rect::new(x, y, w, 100.0),
                "ブラウザで Twitch の認証ページを開きました。次のコードを入れて、許可してください",
                &lead,
                t.text2,
            );
            y += 16.0;
            // コード（キーキャップ）
            let chars: Vec<char> = user_code.chars().collect();
            let half = chars.len().div_ceil(2);
            let mut kx = x;
            for (i, ch) in chars.iter().enumerate() {
                if i == half && chars.len() > 6 {
                    kx += 6.0;
                }
                let kr = Rect::new(kx, y, 36.0, 44.0);
                p.c.fill_round(kr, 8.0, t.raised);
                p.c.stroke_round(kr, 8.0, t.hair_strong, 1.0);
                p.c.fill(
                    Rect::new(kr.x + 6.0, kr.bottom() - 2.0, kr.w - 12.0, 1.5),
                    t.hair_strong,
                );
                let mut buf = [0u8; 4];
                p.c.text(
                    kr,
                    ch.encode_utf8(&mut buf),
                    mono(20.0),
                    t.text,
                    Align::Center,
                );
                kx += 36.0 + 6.0;
            }
            p.icon_button(
                Rect::new(kx - 6.0 + 12.0, y + 6.0, 32.0, 32.0),
                glyph::COPY,
                Hit::LoginCopy,
                "コードをコピー",
                true,
            );
            y += 44.0 + 16.0;
            // 許可を待っている
            let phase = (now_ms() % 1600) as f32 / 1600.0;
            let alpha = 1.0 - 0.65 * (1.0 - (2.0 * phase - 1.0).abs());
            p.lamp((x + 4.0, y + 10.0), 4.0, true, alpha);
            let wait = "許可を待っています";
            let ww = gfx::measure(wait, SMALL).ceil() + 1.0;
            p.text(Rect::new(x + 16.0, y, ww, 20.0), wait, SMALL, t.text2);
            let s = deadline.saturating_sub(now_secs());
            p.text(
                Rect::new(x + 16.0 + ww + 8.0, y, 120.0, 20.0),
                &format!("残り {}:{:02}", s / 60, s % 60),
                META,
                t.text3,
            );
            y += 20.0 + 16.0;
            let b = Btn::new(Kind::Secondary).lead(glyph::OPEN);
            let bw = b.width("ブラウザでもう一度開く");
            p.button(
                Rect::new(x, y, bw, 36.0),
                "ブラウザでもう一度開く",
                b,
                Hit::LoginReopen,
                None,
            );
            let q = Btn::new(Kind::Quiet);
            p.button(
                Rect::new(x + bw + 8.0, y, q.width("キャンセル"), 36.0),
                "キャンセル",
                q,
                Hit::CloseSheet,
                None,
            );
            y += 36.0 + 16.0;
            y += p.para(
                Rect::new(x, y, w, 100.0),
                "パスワードはこのアプリに入力しません。このアプリが使うのは、配信タイトル・カテゴリ・タグの変更だけです",
                &Para::new(HINT, 16.0),
                t.text3,
            );
        }
        Login::Error(m) => {
            let m = if m.is_empty() {
                "ログインできませんでした"
            } else {
                m
            };
            y += p.para(
                Rect::new(x, y, w, 100.0),
                m,
                &Para::new(SMALL, 20.0),
                t.danger,
            );
            y += 16.0;
            let b = Btn::new(Kind::Primary);
            let bw = b.width("もう一度試す");
            p.button(
                Rect::new(x, y, bw, 36.0),
                "もう一度試す",
                b,
                Hit::LoginRetry,
                None,
            );
            let q = Btn::new(Kind::Quiet);
            p.button(
                Rect::new(x + bw + 8.0, y, q.width("閉じる"), 36.0),
                "閉じる",
                q,
                Hit::CloseSheet,
                None,
            );
            y += 36.0;
        }
    }
    y += 24.0;
    y - top
}

// ---- 確認 ----

pub fn paint_confirm(app: &mut App, p: &mut P, f: &Frame) {
    let Some(mut c) = app.confirm.take() else {
        return;
    };
    let t = *p.t;
    let (used, _) = frame(p, f, 420.0, c.content_h, 0.0, Hit::Inert, |p, r, top| {
        let x = r.x + 24.0;
        let w = r.w - 48.0;
        let mut y = top + 20.0;
        y += p.para(
            Rect::new(x, y, w, 100.0),
            &c.title,
            &Para::new(ts(16.0, 500), 24.0),
            t.text,
        );
        y += 12.0;
        y += p.para(
            Rect::new(x, y, w, 300.0),
            &c.text,
            &Para::new(BODY, 22.0),
            t.text2,
        );
        y += 12.0 + 12.0;
        let ok = Btn::new(Kind::Danger);
        let ow = ok.width(&c.ok).min(w);
        p.button(
            Rect::new(x + w - ow, y, ow, 36.0),
            &c.ok,
            ok,
            Hit::ConfirmOk,
            None,
        );
        let cancel = Btn::new(Kind::Secondary);
        let cw = cancel.width("キャンセル");
        p.button(
            Rect::new(x + w - ow - 8.0 - cw, y, cw, 36.0),
            "キャンセル",
            cancel,
            Hit::ConfirmCancel,
            None,
        );
        y += 36.0 + 24.0;
        y - top
    });
    if (used - c.content_h).abs() > 0.5 {
        c.content_h = used;
        app.invalidate();
    }
    app.confirm = Some(c);
}
