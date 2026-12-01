//! 画面。メインのウィンドウ 1 枚に、一覧と各シート（編集・設定・ログイン・確認）を描く。

pub mod edit;
pub mod gfx;
pub mod sheets;
pub mod surface;
pub mod theme;
pub mod view;
pub mod widgets;

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, IDC_ARROW, LoadCursorW, LoadIconW, RegisterClassExW, WNDCLASSEXW,
    WNDPROC,
};
use windows::core::{BOOL, PCWSTR, w};

pub const CLASS: PCWSTR = w!("StreamStatus.Window");

static DARK: AtomicBool = AtomicBool::new(false);

/// いまダークで描いているか（ツールチップの見た目に使う）。
pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// 押せる所（描くときに記録し、クリックで引く）。
#[derive(Clone, PartialEq, Debug)]
pub enum Hit {
    /// 何も起きない（押せないボタンのツールチップ用）。
    Inert,
    // 上の帯
    Account,
    TopLogin,
    OpenSettings,
    // いまの配信
    Refresh,
    NowLogin,
    NowRetry,
    SaveFromChannel,
    CopyNow,
    PostNow,
    // プリセット
    AddPreset,
    EmptyAdd,
    Grip(usize),
    Apply(usize),
    ApplyInc(usize),
    CopyPreset(usize),
    EditPreset(usize),
    More(usize),
    // シート共通
    Backdrop,
    SheetBody,
    CloseSheet,
    // 編集
    EdSave,
    EdDelete,
    EdClearCategory,
    EdOption(usize),
    EdTagRemove(usize),
    EdField(Field),
    // 設定
    SetLogout,
    SetLogin,
    SetTheme(u8),
    SetTray,
    Token(usize),
    ExportAll,
    ImportAdd,
    ImportReplace,
    // ログイン
    LoginCopy,
    LoginReopen,
    LoginRetry,
    // 確認
    ConfirmOk,
    ConfirmCancel,
}

/// 入力欄（EDIT）の種類。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Title,
    Count,
    Search,
    Tag,
    Memo,
    Template,
}

pub fn register_class(proc: WNDPROC) {
    // SAFETY: 静的な名前とアプリのアイコン（リソース番号 1）
    unsafe {
        let instance =
            windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: proc,
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), crate::win::int_resource(1))
                .unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// 枠の見た目（ダークのタイトルバーと、タイトルバーの色）。
pub fn apply_frame(hwnd: HWND, dark: bool, caption: theme::Color) {
    // SAFETY: 値はこの関数の中の変数
    unsafe {
        let value = BOOL::from(dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const _ as _,
            4,
        );
        let color = theme::colorref(caption);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &color as *const _ as _, 4);
    }
}
