//! アプリ全体の状態と、ウィンドウのメッセージの振り分け。
//!
//! 状態（App）は UI スレッドの RefCell に 1 つだけ置く。メッセージの処理中に Windows が別のメッセージを
//! 同期で送ってくることがあるので、借りられないときは既定の処理に回し、メニューやファイルの画面のように
//! 中でメッセージを回すもの（モーダル）は、借りを返してから defer で動かす。
//! Twitch との通信は裏のスレッドで行い、結果は post で UI スレッドへ戻す。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, InvalidateRect, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F5, VK_RETURN, VK_SHIFT,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, HICON, IMAGE_ICON, IsIconic, KillTimer,
    LR_DEFAULTCOLOR, LoadImageW, MINMAXINFO, PostMessageW, PostQuitMessage, SM_CXSMICON,
    SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER,
    WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

use crate::core::model::{
    Category, ChannelInfo, Preset, Settings, UserView, new_id, now_ms, now_secs,
};
use crate::core::store::{self, Store};
use crate::core::{announce, backup, text};
use crate::net::http;
use crate::net::image::{self, Image};
use crate::twitch::{DeviceStart, PollOutcome, Res, Twitch};
use crate::ui::edit::{self, Edits, KEY_COMMA};
use crate::ui::gfx::Rect;
use crate::ui::sheets::{Confirm, Editor, Search, Sheet, SheetKind};
use crate::ui::surface::{Pointer, Surface};
use crate::ui::theme::Theme;
use crate::ui::{self, Field, Hit, view};
use crate::win;
use crate::win::menu::{Align, Menu};
use crate::win::tray::{self, Tray, TrayEvent};

pub const WM_APP_RUN: u32 = WM_APP + 2;
pub const WM_APP_REPAINT: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 通信中の回る印（くり返し）。
const TIMER_SPIN: usize = 1;
/// ログインの確かめ直し（1 時間ごと。Twitch の決まり）。
const TIMER_VALIDATE: usize = 2;
/// ログインの残り時間とランプの点滅（くり返し）。
const TIMER_LOGIN: usize = 3;
/// カテゴリ検索の待ち（打ち終わってから 300 ms）。
const TIMER_SEARCH: usize = 4;
/// 告知文のひな形の保存の待ち（600 ms）。
const TIMER_TEMPLATE: usize = 5;
/// later() の番号はここから。
const TIMER_LATER: usize = 1000;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
type Job = Box<dyn FnOnce(&mut App) + Send>;
/// later() で待たせる処理（UI スレッドの中だけで使うので Send は要らない）。
type LaterJob = Box<dyn FnOnce(&mut App)>;
static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// 裏のスレッドから UI スレッドへ処理を頼む。
pub fn post(job: impl FnOnce(&mut App) + Send + 'static) {
    if let Ok(mut queue) = QUEUE.lock() {
        queue.push(Box::new(job));
    }
    let hwnd = HWND(MAIN_HWND.load(Ordering::Acquire) as *mut _);
    // SAFETY: メインのウィンドウへ知らせるだけ
    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_RUN, WPARAM(0), LPARAM(0)) };
}

/// App を借りていない所で動かす（メニューやファイルの画面など、中でメッセージを回すもの）。
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push(Box::new(f)));
}

/// App を借りて処理する。すでに借りられていれば何もしない。
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

fn run_deferred() {
    loop {
        // 外側で App を借りている最中なら、借りを返したあとに回す
        let free = APP.with(|cell| cell.try_borrow_mut().is_ok());
        if !free {
            return;
        }
        let Some(next) = DEFERRED.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_empty() {
                None
            } else {
                Some(d.remove(0))
            }
        }) else {
            return;
        };
        next();
    }
}

/// メニューを出し、選ばれた項目を App を借りて実行する。
pub fn show_menu(menu: Menu, owner: HWND, at: POINT, align: Align) {
    defer(move || {
        if let Some(action) = menu.show(owner, at, align) {
            with_app(action);
        }
    });
}

pub fn install(app: App) {
    APP.with(|cell| *cell.borrow_mut() = Some(app));
}

pub fn uninstall() -> Option<App> {
    APP.with(|cell| cell.borrow_mut().take())
}

/// 裏のスレッドで動かす（通信）。
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn(f);
}

enum Outcome {
    Handled(Option<LRESULT>),
    Busy,
}

pub unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CTLCOLOREDIT {
        return edit::on_ctlcolor(wparam, lparam);
    }
    let outcome = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => Outcome::Handled(
            guard
                .as_mut()
                .and_then(|app| app.handle(msg, wparam, lparam)),
        ),
        Err(_) => Outcome::Busy,
    });
    run_deferred();
    match outcome {
        Outcome::Handled(Some(result)) => result,
        Outcome::Busy if msg == WM_PAINT => {
            // 描けなかったので、あとで描き直す
            // SAFETY: 自分のウィンドウ
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_REPAINT, WPARAM(0), LPARAM(0));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        Outcome::Busy if msg == WM_APP_RUN || msg == WM_APP_REPAINT => {
            // あとでもう一度
            // SAFETY: 自分のウィンドウ
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, wparam, lparam);
            }
            LRESULT(0)
        }
        // SAFETY: 既定の処理
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// いまの配信の読み込みの状態。
#[derive(Clone, PartialEq)]
pub enum ChannelStatus {
    Idle,
    Loading,
    Ok,
    Error(String),
}

/// ログイン（Device Code Flow）の進み具合。
pub enum Login {
    Idle,
    Starting,
    Waiting {
        user_code: String,
        uri: String,
        deadline: u64,
    },
    Error(String),
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
}

/// つまみで並び替えている最中。
pub struct Drag {
    pub index: usize,
    pub moved: bool,
}

pub struct App {
    pub hwnd: HWND,
    pub surface: Option<Surface<Hit>>,
    pub edits: Edits<Field>,
    tray: Option<Tray>,
    pub store: Store,
    pub twitch: Arc<Twitch>,
    pub user: Option<UserView>,
    pub channel: Option<ChannelInfo>,
    /// いまの配信を読んだ時刻（HH:MM）。
    pub fetched_label: String,
    pub channel_status: ChannelStatus,
    /// 反映中のプリセット（「{id}:set」「{id}:inc」）。
    pub busy: HashSet<String>,
    /// 画像のバイト列（None は読み込み中、空は失敗）。隠しても残す。
    raw: HashMap<String, Option<Vec<u8>>>,
    /// 描ける画素。隠したときに捨てる（出したときにバイト列から作り直す）。
    pub images: HashMap<String, Image>,
    pub scroll: f32,
    pub max_scroll: f32,
    pub sheet: Option<Sheet>,
    pub confirm: Option<Confirm>,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub drag: Option<Drag>,
    /// 前回描いたカードの位置（並び替えの落とし先を決める）と列の数。
    pub card_rects: Vec<Rect>,
    pub grid_cols: usize,
    /// カテゴリの候補の一覧の位置（ホイールで動かす）。
    pub list_rect: Option<Rect>,
    pub theme: Theme,
    pub login: Login,
    login_cancel: Option<Arc<AtomicBool>>,
    login_gen: u64,
    /// 見た目の確認用の起動（--preview-*）。保存とトレイを使わない。
    pub preview: bool,
    theme_override: Option<String>,
    pub spin: f32,
    spinning: bool,
    login_ticking: bool,
    /// 最後に押した所（メニューを出す位置に使う）。
    pressed_rect: Rect,
    visible: bool,
    later_jobs: HashMap<usize, LaterJob>,
    next_later: usize,
}

fn shift_down() -> bool {
    // SAFETY: 値を返すだけ
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

fn ctrl_down() -> bool {
    // SAFETY: 値を返すだけ
    unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 }
}

/// いまの時刻（HH:MM）。
fn now_hhmm() -> String {
    // SAFETY: 値を返すだけ
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// 今日の日付（YYYYMMDD。書き出すファイル名に使う）。
fn today() -> String {
    // SAFETY: 値を返すだけ
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay)
}

fn is_twitch_url(url: &str) -> bool {
    url.starts_with("https://www.twitch.tv/") || url.starts_with("https://twitch.tv/")
}

/// 入力中のタグの問題（Tauri 版の tagProblem と同じ）。
fn tag_problem(tag: &str) -> Option<String> {
    if tag.is_empty() {
        return Some("空のタグは追加できません".into());
    }
    if tag.chars().count() > text::TAG_MAX_CHARS {
        return Some(format!("タグは{}文字までです", text::TAG_MAX_CHARS));
    }
    if tag
        .chars()
        .any(|c| c.is_whitespace() || c.is_ascii_punctuation())
    {
        return Some("タグに空白や半角記号は使えません".into());
    }
    None
}

/// 告知文のひな形に差し込める印。
pub const TOKENS: [(&str, &str); 6] = [
    ("{title}", "タイトル"),
    ("{category}", "カテゴリ"),
    ("{tags}", "タグ"),
    ("{url}", "チャンネル URL"),
    ("{name}", "表示名"),
    ("{n}", "配信回数"),
];

impl App {
    pub fn new(preview: bool, theme_override: Option<String>) -> App {
        ui::register_class(Some(wndproc));
        let (work, scale) = win::monitor_at(win::cursor_pos());
        // Tauri 版と同じく、内側（枠とタイトルバーを除く）を 960×680 にする
        let mut outer = RECT {
            left: 0,
            top: 0,
            right: (960.0 * scale).round() as i32,
            bottom: (680.0 * scale).round() as i32,
        };
        // SAFETY: 受け取り先は手元の変数
        let _ = unsafe {
            AdjustWindowRectExForDpi(
                &mut outer,
                WS_OVERLAPPEDWINDOW,
                false,
                WINDOW_EX_STYLE(0),
                (scale * 96.0).round() as u32,
            )
        };
        let w = outer.right - outer.left;
        let h = outer.bottom - outer.top;
        let x = work.left + ((work.right - work.left - w) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - h) / 2).max(0);
        // SAFETY: 登録したクラス
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                ui::CLASS,
                w!("StreamStatus for Twitch"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                x,
                y,
                w,
                h,
                None,
                None,
                None,
                None,
            )
            .unwrap_or_default()
        };
        MAIN_HWND.store(hwnd.0 as isize, Ordering::Release);

        let store = Store::open(&store::data_dir());
        let twitch = Arc::new(Twitch::new(crate::secrets::load()));
        let user = twitch.user();
        let mut app = App {
            hwnd,
            surface: Some(Surface::new(hwnd)),
            edits: Edits::default(),
            tray: None,
            store,
            twitch,
            user,
            channel: None,
            fetched_label: String::new(),
            channel_status: ChannelStatus::Idle,
            busy: HashSet::new(),
            raw: HashMap::new(),
            images: HashMap::new(),
            scroll: 0.0,
            max_scroll: 0.0,
            sheet: None,
            confirm: None,
            toasts: Vec::new(),
            next_toast: 1,
            drag: None,
            card_rects: Vec::new(),
            grid_cols: 1,
            list_rect: None,
            theme: Theme::new(false),
            login: Login::Idle,
            login_cancel: None,
            login_gen: 0,
            preview,
            theme_override,
            spin: 0.0,
            spinning: false,
            login_ticking: false,
            pressed_rect: Rect::default(),
            visible: false,
            later_jobs: HashMap::new(),
            next_later: TIMER_LATER,
        };
        app.apply_theme();
        if !preview {
            app.tray = Some(Tray::new(hwnd, small_icon()));
        }
        app.start_timer(TIMER_VALIDATE, 60 * 60 * 1000);
        // 確認用の起動では通信しない
        if app.user.is_some() && !preview {
            app.channel_status = ChannelStatus::Loading;
            let tw = app.twitch.clone();
            // 起動したらログインを確かめ、いまの配信を静かに読む
            spawn(move || {
                let r = tw.validate();
                post(move |app| match r {
                    Err(e) if e.signs_out() => app.signed_out(Some(e.message)),
                    _ => app.refresh_channel(true),
                });
            });
        }
        app
    }

    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_APP_RUN => {
                let jobs = QUEUE
                    .lock()
                    .map(|mut q| std::mem::take(&mut *q))
                    .unwrap_or_default();
                for job in jobs {
                    job(self);
                }
                Some(LRESULT(0))
            }
            WM_APP_REPAINT => {
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_PAINT => {
                self.paint();
                Some(LRESULT(0))
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_SIZE => {
                self.invalidate();
                None
            }
            WM_GETMINMAXINFO => {
                // SAFETY: WM_GETMINMAXINFO の lParam は MINMAXINFO
                unsafe {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    let s = GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0;
                    info.ptMinTrackSize = POINT {
                        x: (720.0 * s) as i32,
                        y: (520.0 * s) as i32,
                    };
                }
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED の lParam は勧められた位置
                unsafe {
                    let r = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.invalidate();
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEWHEEL => {
                self.on_mouse(msg, wparam, lparam);
                Some(LRESULT(0))
            }
            WM_KEYDOWN => self.on_key(wparam.0 as u16).then_some(LRESULT(0)),
            WM_COMMAND => {
                self.on_command(wparam);
                None
            }
            edit::WM_EDIT_KEY => {
                if let Some(field) = self.edits.key(lparam.0 as u16) {
                    self.on_edit_key(field, wparam.0);
                }
                Some(LRESULT(0))
            }
            WM_TIMER => {
                self.on_timer(wparam.0);
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                // OS の明暗が変わったかもしれない
                self.apply_theme();
                None
            }
            WM_CLOSE => {
                self.close_requested();
                Some(LRESULT(0))
            }
            tray::CALLBACK_MESSAGE => {
                match self.tray.as_ref().and_then(|t| t.translate(wparam, lparam)) {
                    Some(TrayEvent::Invoked) => self.show_window(),
                    Some(TrayEvent::ContextMenu(at)) => self.tray_menu(at),
                    None => {}
                }
                Some(LRESULT(0))
            }
            _ => {
                if let Some(tray) = &mut self.tray
                    && msg == tray.taskbar_created
                {
                    // エクスプローラーが再起動した
                    tray.on_taskbar_created();
                }
                None
            }
        }
    }

    // ---- 描画 ----

    pub fn invalidate(&self) {
        // SAFETY: 自分のウィンドウ
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn paint(&mut self) {
        self.ensure_images();
        let Some(mut surface) = self.surface.take() else {
            return;
        };
        let scale = surface.scale();
        let dpi = surface.dpi();
        let (w, h) = surface.size();
        let mut drawn = false;
        self.edits.begin();
        surface.paint(|c, ui| {
            drawn = true;
            let frame = view::Frame { w, h, scale, dpi };
            view::paint(self, c, ui, &frame);
        });
        if drawn {
            self.edits.end();
        }
        self.surface = Some(surface);
        // 開いたばかりのシートの入力欄にフォーカスを置く（入力欄は描いたときに作られる）
        let want = match self.sheet.as_mut().map(|s| &mut s.kind) {
            Some(SheetKind::Editor(ed)) => ed.focus.take(),
            _ => None,
        };
        if let Some(field) = want {
            self.edits.focus(&field);
        }
    }

    pub fn apply_theme(&mut self) {
        let name = self
            .theme_override
            .clone()
            .unwrap_or_else(|| self.store.data.settings.theme.clone());
        let dark = win::resolve_dark(&name);
        self.theme = Theme::new(dark);
        ui::set_dark(dark);
        edit::set_colors(&self.theme);
        self.edits.set_dark(dark);
        win::set_menu_theme(&name);
        ui::apply_frame(self.hwnd, dark, self.theme.deep);
        // 入力欄（子ウィンドウ）の地の色も描き直す
        // SAFETY: 自分のウィンドウ
        let _ = unsafe {
            RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            )
        };
    }

    // ---- 画像 ----

    /// 描くのに要る画像を集め、まだ無いものを読み込む。
    fn ensure_images(&mut self) {
        if !self.visible {
            return;
        }
        let mut want: Vec<(String, String)> = Vec::new();
        let mut add_category = |c: &Category| {
            if !c.box_art_url.is_empty() {
                let url = text::box_art(&text::box_art_template(&c.box_art_url), 144, 192);
                want.push((format!("art:{}", c.id), url));
            }
        };
        for p in &self.store.data.presets {
            if let Some(c) = &p.category {
                add_category(c);
            }
        }
        if let Some(c) = self.channel.as_ref().and_then(|ch| ch.category.as_ref()) {
            add_category(c);
        }
        if let Some(Sheet {
            kind: SheetKind::Editor(ed),
            ..
        }) = &self.sheet
        {
            if let Some(c) = &ed.category {
                add_category(c);
            }
            if let Search::Found(list) = &ed.results {
                for c in list {
                    add_category(c);
                }
            }
        }
        if let Some(u) = &self.user
            && !u.profile_image_url.is_empty()
        {
            want.push((
                format!("av:{}", u.profile_image_url),
                u.profile_image_url.clone(),
            ));
        }
        for (key, url) in want {
            match self.raw.get(&key) {
                None => {
                    self.raw.insert(key.clone(), None);
                    spawn(move || {
                        let bytes = http::request("GET", &url, &[], None)
                            .ok()
                            .filter(|r| r.ok())
                            .map(|r| r.body)
                            .unwrap_or_default();
                        post(move |app| {
                            app.raw.insert(key, Some(bytes));
                            app.invalidate();
                        });
                    });
                }
                Some(Some(bytes)) if !bytes.is_empty() && !self.images.contains_key(&key) => {
                    let decoded = if let Some(rest) = key.strip_prefix("art:") {
                        let small = format!("arts:{rest}");
                        image::decode(bytes, 144, 192).inspect(|_| {
                            if let Some(s) = image::decode(bytes, 48, 64) {
                                self.images.insert(small, s);
                            }
                        })
                    } else {
                        image::decode(bytes, 72, 72)
                    };
                    match decoded {
                        Some(img) => {
                            self.images.insert(key, img);
                        }
                        // 読めない画像は二度と試さない
                        None => {
                            self.raw.insert(key, Some(Vec::new()));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // ---- ウィンドウ ----

    pub fn show_window(&mut self) {
        // SAFETY: 自分のウィンドウ
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.visible = true;
        self.invalidate();
    }

    /// タスクトレイにしまう。描画先と画素を捨ててメモリを返す。
    fn hide_to_tray(&mut self) {
        // SAFETY: 自分のウィンドウ
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        self.visible = false;
        if let Some(s) = self.surface.as_mut() {
            s.release();
        }
        self.images.clear();
        self.card_rects.clear();
    }

    fn close_requested(&mut self) {
        if self.store.data.settings.close_to_tray && self.tray.is_some() {
            self.hide_to_tray();
        } else {
            self.quit();
        }
    }

    pub fn quit(&mut self) {
        self.cancel_login();
        self.flush_template();
        // SAFETY: メッセージループを終える
        unsafe { PostQuitMessage(0) };
    }

    fn tray_menu(&mut self, at: POINT) {
        let mut m = Menu::default();
        m.add("開く", |app| app.show_window());
        m.separator();
        m.add("終了", |app| app.quit());
        show_menu(m, self.hwnd, at, Align::BottomRight);
    }

    fn focus_main(&self) {
        // SAFETY: 自分のウィンドウ
        let _ = unsafe { SetFocus(Some(self.hwnd)) };
    }

    /// 画面の中の点（DIP）を、画面全体の座標（物理ピクセル）にする。
    fn screen_point(&self, x: f32, y: f32) -> POINT {
        let s = self.surface.as_ref().map(|s| s.scale()).unwrap_or(1.0);
        let mut pt = POINT {
            x: (x * s).round() as i32,
            y: (y * s).round() as i32,
        };
        // SAFETY: 受け取り先は手元の変数
        let _ = unsafe { ClientToScreen(self.hwnd, &mut pt) };
        pt
    }

    // ---- タイマー ----

    fn start_timer(&self, id: usize, ms: u32) {
        // SAFETY: 自分のウィンドウ
        unsafe { SetTimer(Some(self.hwnd), id, ms, None) };
    }

    fn kill_timer(&self, id: usize) {
        // SAFETY: 自分のタイマー
        let _ = unsafe { KillTimer(Some(self.hwnd), id) };
    }

    /// ms ミリ秒あとに UI スレッドで動かす。
    pub fn later(&mut self, ms: u32, job: impl FnOnce(&mut App) + 'static) {
        let id = self.next_later;
        self.next_later = if self.next_later >= TIMER_LATER + 100_000 {
            TIMER_LATER
        } else {
            self.next_later + 1
        };
        self.later_jobs.insert(id, Box::new(job));
        self.start_timer(id, ms);
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_SPIN => {
                self.spin = (self.spin + 0.07) % 1.0;
                self.update_spin();
                self.invalidate();
            }
            TIMER_LOGIN => {
                if matches!(self.login, Login::Waiting { .. }) {
                    self.invalidate();
                } else {
                    self.kill_timer(TIMER_LOGIN);
                    self.login_ticking = false;
                }
            }
            TIMER_VALIDATE => {
                if self.user.is_some() {
                    let tw = self.twitch.clone();
                    spawn(move || {
                        let r = tw.validate();
                        post(move |app| {
                            if let Err(e) = r
                                && e.signs_out()
                            {
                                app.signed_out(Some(e.message));
                            }
                        });
                    });
                }
            }
            _ => {
                // 1 回だけのタイマー
                self.kill_timer(id);
                match id {
                    TIMER_SEARCH => self.run_search(),
                    TIMER_TEMPLATE => self.flush_template(),
                    _ => {
                        if let Some(job) = self.later_jobs.remove(&id) {
                            job(self);
                        }
                    }
                }
            }
        }
    }

    /// 通信中の回る印を、要るときだけ動かす。
    fn update_spin(&mut self) {
        let need = !self.busy.is_empty() || matches!(self.login, Login::Starting);
        if need && !self.spinning {
            self.start_timer(TIMER_SPIN, 60);
            self.spinning = true;
        } else if !need && self.spinning {
            self.kill_timer(TIMER_SPIN);
            self.spinning = false;
        }
    }

    // ---- 通知 ----

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            text: text.into(),
            error,
        });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
        self.later(if error { 6000 } else { 2800 }, move |app| {
            app.toasts.retain(|t| t.id != id);
            app.invalidate();
        });
        self.invalidate();
    }

    /// ログインし直しが要るエラーなら、ログアウトの状態にする。
    fn track<T>(&mut self, r: &Res<T>) {
        if let Err(e) = r
            && e.signs_out()
        {
            self.signed_out(Some(e.message.clone()));
        }
    }

    fn signed_out(&mut self, message: Option<String>) {
        let was = self.user.take().is_some();
        self.channel = None;
        self.channel_status = ChannelStatus::Idle;
        if was && let Some(m) = message {
            self.toast(m, true);
        }
        self.invalidate();
    }

    fn save_store(&mut self) -> bool {
        if self.preview {
            return true;
        }
        match self.store.save() {
            Ok(()) => true,
            Err(m) => {
                self.toast(m, true);
                false
            }
        }
    }

    // ---- いまの配信 ----

    pub fn refresh_channel(&mut self, quiet: bool) {
        if self.user.is_none() {
            return;
        }
        self.channel_status = ChannelStatus::Loading;
        self.invalidate();
        let tw = self.twitch.clone();
        spawn(move || {
            let r = tw.channel();
            post(move |app| app.on_channel(r, quiet));
        });
    }

    fn on_channel(&mut self, r: Res<ChannelInfo>, quiet: bool) {
        self.track(&r);
        if self.user.is_none() {
            return;
        }
        match r {
            Ok(ch) => {
                self.channel = Some(ch);
                self.fetched_label = now_hhmm();
                self.channel_status = ChannelStatus::Ok;
            }
            Err(e) => {
                if !quiet {
                    self.toast(e.message.clone(), true);
                }
                self.channel_status = ChannelStatus::Error(e.message);
            }
        }
        self.invalidate();
    }

    // ---- 反映 ----

    pub fn apply(&mut self, index: usize, increment: bool) {
        if !self.busy.is_empty() || self.user.is_none() {
            return;
        }
        let Some(p) = self.store.data.presets.get(index).cloned() else {
            return;
        };
        if increment && !text::has_counter(&p.title) {
            self.toast("このプリセットのタイトルには {n} がありません", true);
            return;
        }
        let n = if increment {
            p.count.saturating_add(1)
        } else {
            p.count
        };
        let title = match text::check_title(&p.title, n) {
            Ok(t) => t,
            Err(m) => {
                self.toast(m, true);
                return;
            }
        };
        let key = format!("{}:{}", p.id, if increment { "inc" } else { "set" });
        self.busy.insert(key.clone());
        self.update_spin();
        self.invalidate();
        let tw = self.twitch.clone();
        spawn(move || {
            let r = tw.modify(&title, p.category.as_ref(), &p.tags);
            // 反映後の状態を読み直す（読めなければ送った内容で代用する）
            let ch = if r.is_ok() { Some(tw.channel()) } else { None };
            post(move |app| app.on_applied(key, p, increment, n, title, r, ch));
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn on_applied(
        &mut self,
        key: String,
        p: Preset,
        increment: bool,
        n: u32,
        title: String,
        r: Res<()>,
        ch: Option<Res<ChannelInfo>>,
    ) {
        self.busy.remove(&key);
        self.update_spin();
        self.track(&r);
        if let Err(e) = r {
            self.toast(e.message, true);
            self.invalidate();
            return;
        }
        // 反映できたときだけ回数を進める
        if increment {
            if let Some(stored) = self.store.data.presets.iter_mut().find(|x| x.id == p.id) {
                stored.count = n;
                stored.updated_at = now_ms();
            }
            self.save_store();
        }
        let channel = match ch {
            Some(Ok(ch)) => ch,
            _ => ChannelInfo {
                login: self
                    .user
                    .as_ref()
                    .map(|u| u.login.clone())
                    .unwrap_or_default(),
                name: self
                    .user
                    .as_ref()
                    .map(|u| u.display_name.clone())
                    .unwrap_or_default(),
                title,
                category: p.category.clone(),
                tags: p.tags.clone(),
                fetched_at: now_ms(),
            },
        };
        self.channel = Some(channel);
        self.fetched_label = now_hhmm();
        self.channel_status = ChannelStatus::Ok;
        self.toast(
            if increment {
                format!("配信回数を {n} にして反映しました")
            } else {
                "Twitch に反映しました".into()
            },
            false,
        );
    }

    // ---- プリセット ----

    fn index_of(&self, id: &str) -> Option<usize> {
        self.store.data.presets.iter().position(|p| p.id == id)
    }

    pub fn delete_preset(&mut self, id: &str) {
        self.store.data.presets.retain(|p| p.id != id);
        if self.save_store() {
            self.toast("削除しました", false);
        }
        self.invalidate();
    }

    fn confirm_delete(&mut self, id: String, title: &str) {
        self.confirm = Some(Confirm::new(
            "プリセットを削除しますか",
            format!("「{title}」を削除します。元に戻せません"),
            "削除",
            move |app| {
                app.delete_preset(&id);
                app.close_sheet();
            },
        ));
        self.focus_main();
        self.invalidate();
    }

    fn duplicate(&mut self, id: &str) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        let mut copy = self.store.data.presets[i].clone();
        copy.id = new_id();
        copy.updated_at = now_ms();
        self.store.data.presets.insert(i + 1, copy);
        if self.save_store() {
            self.toast("複製しました", false);
        }
        self.invalidate();
    }

    fn move_by(&mut self, id: &str, delta: isize) {
        let Some(i) = self.index_of(id) else {
            return;
        };
        let j = i as isize + delta;
        if j < 0 || j as usize >= self.store.data.presets.len() {
            return;
        }
        self.store.data.presets.swap(i, j as usize);
        self.save_store();
        self.invalidate();
    }

    fn preset_menu(&mut self, index: usize) {
        let Some(p) = self.store.data.presets.get(index) else {
            return;
        };
        let n = self.store.data.presets.len();
        let (id, title) = (p.id.clone(), p.title.clone());
        let mut m = Menu::default();
        let i = id.clone();
        m.add("X で投稿画面を開く", move |app| app.post_x(Some(i)));
        let i = id.clone();
        m.add("複製", move |app| app.duplicate(&i));
        let i = id.clone();
        m.add("このプリセットを書き出す", move |app| {
            app.export(Some(vec![i]))
        });
        m.separator();
        let i = id.clone();
        m.add_item("上へ移動", false, index > 0, move |app| {
            app.move_by(&i, -1)
        });
        let i = id.clone();
        m.add_item("下へ移動", false, index + 1 < n, move |app| {
            app.move_by(&i, 1)
        });
        m.separator();
        m.add("削除", move |app| app.confirm_delete(id, &title));
        let r = self.pressed_rect;
        let at = self.screen_point(r.right(), r.bottom() + 4.0);
        show_menu(m, self.hwnd, at, Align::TopRight);
    }

    // ---- 並び替え ----

    fn drag_to(&mut self, p: (f32, f32)) {
        let Some(from) = self.drag.as_ref().map(|d| d.index) else {
            return;
        };
        let Some(i) = self.card_rects.iter().position(|r| r.contains(p)) else {
            return;
        };
        if i == from || from >= self.store.data.presets.len() {
            return;
        }
        let r = self.card_rects[i];
        // 複数列なら左右、1 列なら上下の半分で前か後ろかを決める
        let before = if self.grid_cols > 1 {
            p.0 < r.x + r.w / 2.0
        } else {
            p.1 < r.y + r.h / 2.0
        };
        let to = match (before, from < i) {
            (true, true) => i - 1,
            (true, false) => i,
            (false, true) => i,
            (false, false) => i + 1,
        };
        if to == from || to >= self.store.data.presets.len() {
            return;
        }
        let item = self.store.data.presets.remove(from);
        self.store.data.presets.insert(to, item);
        if let Some(d) = self.drag.as_mut() {
            d.index = to;
            d.moved = true;
        }
        self.invalidate();
    }

    fn drag_end(&mut self) {
        if self.drag.take().is_some_and(|d| d.moved) {
            self.save_store();
        }
        self.invalidate();
    }

    // ---- 告知文 ----

    /// id が無ければ「いまの配信」から、あればそのプリセットから告知文を作る。
    fn announce_text(&self, id: Option<&str>) -> Result<String, String> {
        let login = self
            .user
            .as_ref()
            .map(|u| u.login.clone())
            .unwrap_or_default();
        let name = self
            .user
            .as_ref()
            .map(|u| u.display_name.clone())
            .unwrap_or_default();
        let (title, category, tags, n) = match id {
            Some(id) => {
                let p = self
                    .store
                    .find(id)
                    .ok_or_else(|| "プリセットが見つかりません".to_string())?;
                let n = text::has_counter(&p.title).then_some(p.count);
                (
                    text::fill_counter(&p.title, p.count),
                    p.category
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                    p.tags.clone(),
                    n,
                )
            }
            None => {
                let ch = self
                    .channel
                    .as_ref()
                    .ok_or_else(|| "先にいまの配信情報を読み込んでください".to_string())?;
                (
                    ch.title.clone(),
                    ch.category
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                    ch.tags.clone(),
                    None,
                )
            }
        };
        Ok(announce::render(
            &self.store.data.settings.announce_template,
            &announce::Vars {
                title: &title,
                category: &category,
                tags: &tags,
                login: &login,
                name: &name,
                n,
            },
        ))
    }

    fn copy_announce(&mut self, id: Option<String>) {
        match self.announce_text(id.as_deref()) {
            Ok(text) => {
                if win::set_clipboard(self.hwnd, &text) {
                    self.toast("告知文をコピーしました", false);
                } else {
                    self.toast("コピーできませんでした", true);
                }
            }
            Err(m) => self.toast(m, true),
        }
    }

    fn post_x(&mut self, id: Option<String>) {
        match self.announce_text(id.as_deref()) {
            Ok(text) => {
                if !win::open_uri(&announce::x_intent_url(&text)) {
                    self.toast("ブラウザを開けませんでした", true);
                }
            }
            Err(m) => self.toast(m, true),
        }
    }

    // ---- バックアップ ----

    fn export(&mut self, ids: Option<Vec<String>>) {
        let presets: Vec<Preset> = match &ids {
            Some(ids) => self
                .store
                .data
                .presets
                .iter()
                .filter(|p| ids.contains(&p.id))
                .cloned()
                .collect(),
            None => self.store.data.presets.clone(),
        };
        if presets.is_empty() {
            self.toast("書き出すプリセットがありません", true);
            return;
        }
        let single = ids.as_ref().is_some_and(|i| i.len() == 1);
        let (label, ext, file_name) = if single {
            (
                "StreamStatus プリセット",
                "tsp",
                format!("{}.tsp", text::safe_file_name(&presets[0].title)),
            )
        } else {
            (
                "StreamStatus バックアップ",
                "tsb",
                format!("streamstatus-backup-{}.tsb", today()),
            )
        };
        let owner = self.hwnd;
        defer(move || {
            let pattern = format!("*.{ext}");
            let Some(path) = win::save_dialog(
                owner,
                "プリセットを書き出す",
                &file_name,
                ext,
                (label, &pattern),
            ) else {
                return;
            };
            let r = std::fs::write(&path, backup::to_json(&presets));
            with_app(|app| match r {
                Ok(()) => app.toast("書き出しました", false),
                Err(e) => app.toast(format!("書き出せませんでした: {e}"), true),
            });
        });
    }

    fn import(&mut self, replace: bool) {
        let owner = self.hwnd;
        defer(move || {
            let Some(path) = win::open_dialog(
                owner,
                "プリセットを読み込む",
                ("StreamStatus プリセット", "*.tsp;*.tsb"),
            ) else {
                return;
            };
            let read = || -> Result<backup::Parsed, String> {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if size > backup::MAX_FILE_BYTES {
                    return Err("ファイルが大きすぎます".into());
                }
                let json = std::fs::read_to_string(&path)
                    .map_err(|e| format!("読み込めませんでした: {e}"))?;
                backup::parse(&json)
            };
            let r = read();
            with_app(|app| match r {
                Ok(parsed) => {
                    let added = parsed.presets.len();
                    if replace {
                        app.store.data.presets = parsed.presets;
                    } else {
                        app.store.data.presets.extend(parsed.presets);
                    }
                    if app.save_store() {
                        let skipped = if parsed.skipped > 0 {
                            format!("（読めなかったもの {} 件）", parsed.skipped)
                        } else {
                            String::new()
                        };
                        app.toast(format!("{added} 件を読み込みました{skipped}"), false);
                    }
                    app.invalidate();
                }
                Err(m) => app.toast(m, true),
            });
        });
    }

    // ---- 設定 ----

    fn save_settings(&mut self, next: Settings) {
        if !["system", "light", "dark"].contains(&next.theme.as_str()) {
            self.toast("表示モードの値が正しくありません", true);
            return;
        }
        if next.announce_template.chars().count() > 1000 {
            self.toast("告知文のひな形は1000文字までです", true);
            return;
        }
        self.store.data.settings = next;
        self.save_store();
        self.apply_theme();
        self.invalidate();
    }

    /// 告知文のひな形を、変わっていれば保存する。
    fn flush_template(&mut self) {
        self.kill_timer(TIMER_TEMPLATE);
        let template = match self.sheet.as_mut().map(|s| &mut s.kind) {
            Some(SheetKind::Settings(st)) if st.dirty => {
                st.dirty = false;
                st.template.clone()
            }
            _ => return,
        };
        if template != self.store.data.settings.announce_template {
            let mut next = self.store.data.settings.clone();
            next.announce_template = template;
            self.save_settings(next);
        }
    }

    // ---- シート ----

    pub fn open_editor(&mut self, index: Option<usize>, from_channel: bool) {
        if self.sheet.is_some() {
            return;
        }
        let ed = match index.and_then(|i| self.store.data.presets.get(i)) {
            Some(p) => Editor::from_preset(p),
            None => match (&self.channel, from_channel) {
                (Some(ch), true) => Editor::from_channel(ch),
                _ => Editor::empty(),
            },
        };
        self.sheet = Some(Sheet::new(SheetKind::Editor(Box::new(ed))));
        self.invalidate();
    }

    pub fn open_settings(&mut self) {
        if self.sheet.is_some() {
            return;
        }
        self.sheet = Some(Sheet::new(SheetKind::Settings(
            crate::ui::sheets::SettingsState::new(&self.store.data.settings.announce_template),
        )));
        self.focus_main();
        self.invalidate();
    }

    pub fn close_sheet(&mut self) {
        self.flush_template();
        if matches!(self.sheet.as_ref().map(|s| &s.kind), Some(SheetKind::Login)) {
            self.cancel_login();
        }
        self.sheet = None;
        self.list_rect = None;
        self.kill_timer(TIMER_SEARCH);
        self.focus_main();
        self.invalidate();
    }

    fn escape(&mut self) {
        if self.confirm.take().is_some() {
            self.invalidate();
            return;
        }
        if let Some(Sheet {
            kind: SheetKind::Editor(ed),
            ..
        }) = &mut self.sheet
            && ed.list_open
        {
            ed.list_open = false;
            self.invalidate();
            return;
        }
        if self.sheet.is_some() {
            self.close_sheet();
        }
    }

    fn editor(&mut self) -> Option<&mut Editor> {
        match self.sheet.as_mut().map(|s| &mut s.kind) {
            Some(SheetKind::Editor(ed)) => Some(ed),
            _ => None,
        }
    }

    fn submit_editor(&mut self) {
        // 打ちかけのタグがあれば先に足す
        if self
            .editor()
            .is_some_and(|ed| !ed.tag_text.trim().is_empty())
            && !self.add_tags(true)
        {
            return;
        }
        let Some(ed) = self.editor() else {
            return;
        };
        let title = ed.title.trim().to_string();
        if title.is_empty() {
            ed.error = Some("タイトルを入れてください".into());
            ed.focus = Some(Field::Title);
            self.invalidate();
            return;
        }
        let count = ed.count_value();
        let id = ed.id.clone();
        let category = ed.category.clone();
        let tags = ed.tags.clone();
        let memo = ed.memo.clone();
        match self.save_preset(id.clone(), title, category, tags, memo, count) {
            Ok(()) => {
                self.close_sheet();
                self.toast(
                    if id.is_none() {
                        "プリセットを追加しました"
                    } else {
                        "保存しました"
                    },
                    false,
                );
            }
            Err(m) => {
                if let Some(ed) = self.editor() {
                    ed.error = Some(m);
                }
                self.invalidate();
            }
        }
    }

    /// プリセットを検証して保存する（Tauri 版の save_preset と同じ）。
    fn save_preset(
        &mut self,
        id: Option<String>,
        title: String,
        category: Option<Category>,
        tags: Vec<String>,
        memo: String,
        count: u32,
    ) -> Result<(), String> {
        text::check_title(&title, count)?;
        let tags = text::normalize_tags(&tags)?;
        let memo = text::check_memo(&memo)?;
        let category = category.filter(|c| !c.id.is_empty()).map(|c| Category {
            box_art_url: text::box_art_template(&c.box_art_url),
            ..c
        });
        let existing = id
            .as_ref()
            .and_then(|id| self.store.data.presets.iter_mut().find(|p| &p.id == id));
        match existing {
            Some(p) => {
                p.title = title;
                p.category = category;
                p.tags = tags;
                p.memo = memo;
                p.count = count;
                p.updated_at = now_ms();
            }
            None => self.store.data.presets.push(Preset {
                id: new_id(),
                title,
                category,
                tags,
                memo,
                count,
                updated_at: now_ms(),
            }),
        }
        if self.preview {
            return Ok(());
        }
        self.store.save()
    }

    /// 入力中のタグを足す。問題があれば false。
    fn add_tags(&mut self, from_enter: bool) -> bool {
        let Some(ed) = self.editor() else {
            return false;
        };
        let raw = ed.tag_text.clone();
        let parts: Vec<String> = raw
            .split([',', '、', '，'])
            .map(text::clean_tag)
            .filter(|t| !t.is_empty())
            .collect();
        let mut problem = None;
        let mut rest: Vec<String> = Vec::new();
        if parts.is_empty() && from_enter && !raw.is_empty() {
            problem = tag_problem("");
        }
        for (k, tag) in parts.iter().enumerate() {
            if ed.tags.len() >= text::TAGS_MAX {
                problem = Some(format!("タグは{}個までです", text::TAGS_MAX));
                rest = parts[k..].to_vec();
                break;
            }
            if let Some(m) = tag_problem(tag) {
                problem = Some(m);
                rest = parts[k..].to_vec();
                break;
            }
            let lower = tag.to_lowercase();
            if !ed.tags.iter().any(|t| t.to_lowercase() == lower) {
                ed.tags.push(tag.clone());
            }
        }
        let left = rest.join("、");
        ed.tag_text = left.clone();
        ed.tag_problem = problem.clone();
        self.edits.set_text(&Field::Tag, &left);
        self.invalidate();
        problem.is_none()
    }

    fn run_search(&mut self) {
        if self.user.is_none() {
            return;
        }
        let Some(ed) = self.editor() else {
            return;
        };
        let q = ed.search.trim().to_string();
        if q.is_empty() {
            return;
        }
        ed.results = Search::Searching;
        ed.list_open = true;
        ed.active = 0;
        ed.list_top = 0;
        let seq = ed.seq;
        self.invalidate();
        let tw = self.twitch.clone();
        spawn(move || {
            let r = tw.search_categories(&q);
            post(move |app| {
                app.track(&r);
                if let Some(ed) = app.editor()
                    && ed.seq == seq
                {
                    ed.results = match r {
                        Ok(list) => Search::Found(list),
                        Err(e) => Search::Error(e.message),
                    };
                }
                app.invalidate();
            });
        });
    }

    fn pick_option(&mut self, i: usize) {
        let Some(ed) = self.editor() else {
            return;
        };
        let Search::Found(list) = &ed.results else {
            return;
        };
        let Some(c) = list.get(i).cloned() else {
            return;
        };
        ed.category = Some(Category {
            box_art_url: text::box_art_template(&c.box_art_url),
            ..c
        });
        ed.list_open = false;
        ed.search.clear();
        ed.results = Search::Idle;
        ed.seq += 1;
        self.focus_main();
        self.invalidate();
    }

    // ---- ログイン ----

    pub fn start_login(&mut self) {
        self.cancel_login();
        if !matches!(self.sheet.as_ref().map(|s| &s.kind), Some(SheetKind::Login)) {
            self.flush_template();
            self.sheet = Some(Sheet::new(SheetKind::Login));
        }
        self.focus_main();
        self.login = Login::Starting;
        self.update_spin();
        self.invalidate();
        if self.preview {
            // 確認用の起動では通信しない（見本のコードを出す）
            self.on_login_code(
                self.login_gen,
                DeviceStart {
                    device_code: String::new(),
                    user_code: "ABCDWXYZ".into(),
                    verification_uri: String::new(),
                    expires_in: 1800,
                    interval: 5,
                },
            );
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.login_cancel = Some(cancel.clone());
        let token = self.login_gen;
        let tw = self.twitch.clone();
        spawn(move || {
            let d = match tw.device_start() {
                Ok(d) => d,
                Err(e) => {
                    post(move |app| app.on_login_error(token, e.message));
                    return;
                }
            };
            let device_code = d.device_code.clone();
            let deadline = now_secs() + d.expires_in;
            let mut interval = d.interval.max(1);
            post(move |app| app.on_login_code(token, d));
            loop {
                // 取り消しにすぐ気づけるよう、短く区切って待つ
                for _ in 0..interval * 10 {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if now_secs() > deadline {
                    post(move |app| {
                        app.on_login_error(
                            token,
                            "コードの期限が切れました。もう一度ログインしてください".into(),
                        )
                    });
                    return;
                }
                match tw.device_poll(&device_code) {
                    PollOutcome::Pending => {}
                    PollOutcome::SlowDown => interval += 5,
                    PollOutcome::Done(tok) => {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let r = tw.complete_login(tok);
                        post(move |app| match r {
                            Ok(user) => app.on_signed_in(user),
                            Err(e) => app.on_login_error(token, e.message),
                        });
                        return;
                    }
                    PollOutcome::Failed(m) => {
                        post(move |app| app.on_login_error(token, m));
                        return;
                    }
                }
            }
        });
    }

    fn on_login_code(&mut self, token: u64, d: DeviceStart) {
        if token != self.login_gen {
            return;
        }
        if is_twitch_url(&d.verification_uri) {
            win::open_uri(&d.verification_uri);
        }
        self.login = Login::Waiting {
            user_code: d.user_code,
            uri: d.verification_uri,
            deadline: now_secs() + d.expires_in,
        };
        self.update_spin();
        if !self.login_ticking {
            self.start_timer(TIMER_LOGIN, 200);
            self.login_ticking = true;
        }
        self.invalidate();
    }

    fn on_login_error(&mut self, token: u64, message: String) {
        if token != self.login_gen {
            return;
        }
        self.login = Login::Error(message);
        self.login_cancel = None;
        self.update_spin();
        self.invalidate();
    }

    fn on_signed_in(&mut self, user: UserView) {
        self.login_cancel = None;
        self.login = Login::Idle;
        self.login_gen += 1;
        self.update_spin();
        if matches!(self.sheet.as_ref().map(|s| &s.kind), Some(SheetKind::Login)) {
            self.sheet = None;
        }
        let name = user.display_name.clone();
        self.user = Some(user);
        self.toast(format!("{name} でログインしました"), false);
        self.refresh_channel(false);
    }

    fn cancel_login(&mut self) {
        if let Some(c) = self.login_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.login_gen += 1;
        self.login = Login::Idle;
        self.update_spin();
    }

    fn logout(&mut self) {
        self.cancel_login();
        let tw = self.twitch.clone();
        spawn(move || tw.logout());
        self.user = None;
        self.channel = None;
        self.channel_status = ChannelStatus::Idle;
        self.invalidate();
    }

    // ---- 入力 ----

    fn on_mouse(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) {
        let Some(event) = self
            .surface
            .as_mut()
            .and_then(|s| s.pointer(msg, wparam, lparam))
        else {
            return;
        };
        match event {
            Pointer::Down(hit, rect) => {
                self.pressed_rect = rect;
                match &hit {
                    Hit::EdField(f) => self.edits.focus(f),
                    // 候補を選ぶ間は検索欄のフォーカスを外さない（外すと一覧が閉じる）
                    Hit::EdOption(_) => {}
                    _ => self.focus_main(),
                }
                if let Hit::Grip(i) = hit {
                    if let Some(s) = self.surface.as_mut() {
                        s.ui.drag = Some((hit.clone(), rect));
                    }
                    self.drag = Some(Drag {
                        index: i,
                        moved: false,
                    });
                }
            }
            Pointer::DownOutside => self.focus_main(),
            Pointer::Click(hit) => self.on_click(hit),
            Pointer::Drag(p) => self.drag_to(p),
            Pointer::Release(_) => self.drag_end(),
            Pointer::Wheel(_, delta) => self.on_wheel(delta),
        }
    }

    fn on_wheel(&mut self, delta: i32) {
        let step = -(delta as f32) / 120.0 * 80.0;
        if self.confirm.is_some() {
            return;
        }
        // カテゴリの候補の上なら、候補を動かす
        let mouse = self.surface.as_ref().and_then(|s| s.ui.mouse);
        if let (Some(r), Some(m)) = (self.list_rect, mouse)
            && r.contains(m)
            && let Some(ed) = self.editor()
            && let Search::Found(list) = &ed.results
        {
            let max = list.len().saturating_sub(crate::ui::sheets::LIST_ROWS);
            ed.list_top = if delta < 0 {
                (ed.list_top + 1).min(max)
            } else {
                ed.list_top.saturating_sub(1)
            };
            self.invalidate();
            return;
        }
        if let Some(sheet) = self.sheet.as_mut() {
            sheet.scroll = (sheet.scroll + step).clamp(0.0, sheet.max_scroll);
        } else {
            self.scroll = (self.scroll + step).clamp(0.0, self.max_scroll);
        }
        self.invalidate();
    }

    fn on_click(&mut self, hit: Hit) {
        let id_at = |app: &App, i: usize| app.store.data.presets.get(i).map(|p| p.id.clone());
        match hit {
            Hit::Inert | Hit::SheetBody | Hit::Grip(_) | Hit::EdField(_) => {}
            Hit::Account | Hit::OpenSettings => self.open_settings(),
            Hit::TopLogin | Hit::NowLogin | Hit::SetLogin | Hit::LoginRetry => self.start_login(),
            Hit::Refresh | Hit::NowRetry => self.refresh_channel(false),
            Hit::SaveFromChannel => self.open_editor(None, true),
            Hit::CopyNow => self.copy_announce(None),
            Hit::PostNow => self.post_x(None),
            Hit::AddPreset | Hit::EmptyAdd => self.open_editor(None, false),
            Hit::Apply(i) => self.apply(i, false),
            Hit::ApplyInc(i) => self.apply(i, true),
            Hit::CopyPreset(i) => {
                if let Some(id) = id_at(self, i) {
                    self.copy_announce(Some(id));
                }
            }
            Hit::EditPreset(i) => self.open_editor(Some(i), false),
            Hit::More(i) => self.preset_menu(i),
            Hit::Backdrop => {
                // 外側を押して閉じるのは設定とログインだけ（編集中の内容は消さない）
                if matches!(
                    self.sheet.as_ref().map(|s| &s.kind),
                    Some(SheetKind::Settings(_) | SheetKind::Login)
                ) {
                    self.close_sheet();
                }
            }
            Hit::CloseSheet => self.close_sheet(),
            Hit::EdSave => self.submit_editor(),
            Hit::EdDelete => {
                if let Some(ed) = self.editor()
                    && let Some(id) = ed.id.clone()
                {
                    let title = ed.title.clone();
                    self.confirm_delete(id, &title);
                }
            }
            Hit::EdClearCategory => {
                if let Some(ed) = self.editor() {
                    ed.category = None;
                    ed.focus = Some(Field::Search);
                }
                self.invalidate();
            }
            Hit::EdOption(i) => self.pick_option(i),
            Hit::EdTagRemove(i) => {
                if let Some(ed) = self.editor()
                    && i < ed.tags.len()
                {
                    ed.tags.remove(i);
                    ed.tag_problem = None;
                }
                self.invalidate();
            }
            Hit::SetLogout => self.logout(),
            Hit::SetTheme(k) => {
                let mut next = self.store.data.settings.clone();
                next.theme = ["system", "light", "dark"][k as usize % 3].into();
                self.theme_override = None;
                self.save_settings(next);
            }
            Hit::SetTray => {
                let mut next = self.store.data.settings.clone();
                next.close_to_tray = !next.close_to_tray;
                self.save_settings(next);
            }
            Hit::Token(i) => {
                if let Some((token, _)) = TOKENS.get(i) {
                    self.edits.insert(&Field::Template, token);
                    // 入れたときの変更の知らせは、借りている最中に届くので自分で読み直す
                    self.on_edit_change(Field::Template);
                }
            }
            Hit::ExportAll => self.export(None),
            Hit::ImportAdd => self.import(false),
            Hit::ImportReplace => {
                let n = self.store.data.presets.len();
                self.confirm = Some(Confirm::new(
                    "プリセットを置き換えますか",
                    format!(
                        "いまのプリセット {n} 件を消して、選んだファイルの内容に入れ替えます。先に「すべて書き出す」で控えを取っておくと安心です"
                    ),
                    "ファイルを選んで置き換える",
                    |app| app.import(true),
                ));
                self.invalidate();
            }
            Hit::LoginCopy => {
                if let Login::Waiting { user_code, .. } = &self.login {
                    let code = user_code.clone();
                    if win::set_clipboard(self.hwnd, &code) {
                        self.toast("コードをコピーしました", false);
                    }
                }
            }
            Hit::LoginReopen => {
                if let Login::Waiting { uri, .. } = &self.login
                    && is_twitch_url(uri)
                {
                    win::open_uri(uri);
                }
            }
            Hit::ConfirmOk => {
                if let Some(mut c) = self.confirm.take()
                    && let Some(action) = c.action.take()
                {
                    action(self);
                }
                self.invalidate();
            }
            Hit::ConfirmCancel => {
                self.confirm = None;
                self.invalidate();
            }
        }
    }

    /// メインのウィンドウにフォーカスがあるときのキー。処理したら true。
    fn on_key(&mut self, vk: u16) -> bool {
        let open = self.sheet.is_some() || self.confirm.is_some();
        if vk == VK_ESCAPE.0 {
            self.escape();
            return true;
        }
        if vk == VK_TAB.0 && self.sheet.is_some() && self.confirm.is_none() {
            self.edits.focus_next(shift_down());
            return true;
        }
        if open {
            return false;
        }
        let ctrl = ctrl_down();
        if vk == VK_F5.0 || (ctrl && vk == b'R' as u16) {
            self.refresh_channel(false);
            return true;
        }
        if ctrl && vk == b'N' as u16 {
            self.open_editor(None, false);
            return true;
        }
        false
    }

    fn on_command(&mut self, wparam: WPARAM) {
        let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
        let id = (wparam.0 & 0xFFFF) as u16;
        let Some(field) = self.edits.key(id) else {
            return;
        };
        match code {
            edit::EN_CHANGE => self.on_edit_change(field),
            edit::EN_SETFOCUS => self.invalidate(),
            edit::EN_KILLFOCUS => {
                if field == Field::Search {
                    // 候補を押す間に閉じないよう、少し待ってから閉じる
                    self.later(150, |app| {
                        let focused = app.edits.is_focused(&Field::Search);
                        if let Some(ed) = app.editor()
                            && !focused
                        {
                            ed.list_open = false;
                        }
                        app.invalidate();
                    });
                }
                self.invalidate();
            }
            _ => {}
        }
    }

    fn on_edit_change(&mut self, field: Field) {
        let text = self.edits.text(&field).unwrap_or_default();
        if field == Field::Template {
            if let Some(SheetKind::Settings(st)) = self.sheet.as_mut().map(|s| &mut s.kind) {
                st.template = text;
                st.dirty = true;
            }
            self.start_timer(TIMER_TEMPLATE, 600);
            self.invalidate();
            return;
        }
        let mut search = None;
        if let Some(ed) = self.editor() {
            match field {
                Field::Title => ed.title = text,
                Field::Count => ed.count = text,
                Field::Memo => ed.memo = text,
                Field::Tag => {
                    ed.tag_text = text;
                    ed.tag_problem = None;
                }
                Field::Search => {
                    ed.seq += 1;
                    let empty = text.trim().is_empty();
                    ed.search = text;
                    if empty {
                        ed.list_open = false;
                        ed.results = Search::Idle;
                    }
                    search = Some(!empty);
                }
                Field::Template => {}
            }
        }
        match search {
            Some(true) => self.start_timer(TIMER_SEARCH, 300),
            Some(false) => self.kill_timer(TIMER_SEARCH),
            None => {}
        }
        self.invalidate();
    }

    fn on_edit_key(&mut self, field: Field, key: usize) {
        if key == KEY_COMMA {
            if field == Field::Tag {
                self.add_tags(false);
            }
            return;
        }
        let vk = key as u16;
        if vk == VK_ESCAPE.0 {
            self.escape();
        } else if vk == VK_TAB.0 {
            self.edits.focus_next(shift_down());
        } else if vk == VK_RETURN.0 {
            match field {
                Field::Title | Field::Count => self.submit_editor(),
                Field::Tag => {
                    self.add_tags(true);
                }
                Field::Search => {
                    let active = self.editor().and_then(|ed| {
                        (ed.list_open && matches!(&ed.results, Search::Found(l) if !l.is_empty()))
                            .then_some(ed.active)
                    });
                    if let Some(i) = active {
                        self.pick_option(i);
                    }
                }
                _ => {}
            }
        } else if (vk == VK_UP.0 || vk == VK_DOWN.0) && field == Field::Search {
            if let Some(ed) = self.editor()
                && let Search::Found(list) = &ed.results
                && !list.is_empty()
            {
                let n = list.len();
                ed.active = if vk == VK_DOWN.0 {
                    (ed.active + 1) % n
                } else {
                    (ed.active + n - 1) % n
                };
                // 選んでいる候補が見える位置まで一覧を動かす
                let rows = crate::ui::sheets::LIST_ROWS;
                if ed.active < ed.list_top {
                    ed.list_top = ed.active;
                } else if ed.active >= ed.list_top + rows {
                    ed.list_top = ed.active + 1 - rows;
                }
                ed.list_open = true;
            }
            self.invalidate();
        } else if vk == VK_BACK.0 && field == Field::Tag {
            if let Some(ed) = self.editor() {
                ed.tags.pop();
                ed.tag_problem = None;
            }
            self.invalidate();
        }
    }
}

/// 通知領域のアイコン（exe に埋め込んだアイコンを小さい大きさで読む。共有なので破棄しない）。
fn small_icon() -> HICON {
    // SAFETY: リソース番号 1 のアイコン
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        LoadImageW(
            Some(instance.into()),
            crate::win::int_resource(1),
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    }
}
