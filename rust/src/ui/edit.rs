//! 文字の入力欄。日本語入力（IME）やコピー・貼り付けをそのまま使えるよう、Windows 標準の EDIT を置く。
//! 枠は自分で描き、EDIT はその内側に枠なしで重ねる。

use std::cell::Cell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, RDW_ERASE,
    RDW_FRAME, RDW_INVALIDATE, RedrawWindow, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, SetFocus, VK_BACK, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_NUMBER,
    ES_WANTRETURN, GetParent, GetWindowTextLengthW, GetWindowTextW, HMENU, PostMessageW,
    SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOZORDER, SendMessageW,
    SetWindowPos, SetWindowTextW, ShowWindow, WINDOW_STYLE,
    GWL_STYLE, GetWindowLongPtrW, WM_CHAR, WM_KEYDOWN, WM_PASTE, WM_SETFONT, WS_CHILD,
    WS_TABSTOP,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::theme::{Theme, colorref};

/// 入力欄で特別なキーが押されたとき親へ送る（wParam = キー、lParam = 入力欄の ID）。
pub const WM_EDIT_KEY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 20;
/// タグの区切り（, 、 ，）が打たれたときに WM_EDIT_KEY で送るキーの値。
pub const KEY_COMMA: usize = 0x1_0000;
const EM_SETCUEBANNER: u32 = 0x1501;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_LIMITTEXT: u32 = 0x00C5;
pub const EN_SETFOCUS: u32 = 0x0100;
pub const EN_KILLFOCUS: u32 = 0x0200;
pub const EN_CHANGE: u32 = 0x0300;

/// 親へ送るキー（入力欄ごとに選ぶ）。
pub const SEND_ENTER: u32 = 1;
pub const SEND_ARROWS: u32 = 2;
/// 空のときの Backspace。
pub const SEND_BACK_EMPTY: u32 = 4;
pub const SEND_COMMA: u32 = 8;

#[derive(Clone, Copy, Default)]
pub struct Opts {
    pub multiline: bool,
    pub number: bool,
    pub mono: bool,
    /// 入れられる文字数（0 なら EDIT の既定）。
    pub limit: u32,
    pub send: u32,
}

thread_local! {
    /// (地, 文字, 地のブラシ, フォーカス中の地, フォーカス中のブラシ)
    static COLORS: Cell<(u32, u32, isize, u32, isize)> = const { Cell::new((0xFFFFFF, 0, 0, 0xFFFFFF, 0)) };
}

/// テーマが変わったときに入力欄の色を変える。
pub fn set_colors(theme: &Theme) {
    let bg = colorref(theme.raised);
    let focus = colorref(theme.card);
    let fg = colorref(theme.text);
    let (_, _, old, _, old_focus) = COLORS.get();
    // SAFETY: 古いブラシは使い終わっている（描き直しで新しいものを返す）
    unsafe {
        let brush = CreateSolidBrush(COLORREF(bg));
        let brush_focus = CreateSolidBrush(COLORREF(focus));
        COLORS.set((bg, fg, brush.0 as isize, focus, brush_focus.0 as isize));
        for b in [old, old_focus] {
            if b != 0 {
                let _ = DeleteObject(HBRUSH(b as *mut _).into());
            }
        }
    }
}

/// WM_CTLCOLOREDIT の返事（App を借りずに答えられるように、色はスレッドローカルに置く）。
/// フォーカスのある入力欄は地を明るくする（Tauri 版の :focus と同じ）。
pub fn on_ctlcolor(wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (bg, fg, brush, focus_bg, focus_brush) = COLORS.get();
    let hdc = HDC(wparam.0 as *mut _);
    // SAFETY: 値を返すだけ
    let focused = unsafe { GetFocus() }.0 as isize == lparam.0;
    let (bg, brush) = if focused {
        (focus_bg, focus_brush)
    } else {
        (bg, brush)
    };
    // SAFETY: WM_CTLCOLOREDIT の HDC
    unsafe {
        SetTextColor(hdc, COLORREF(fg));
        SetBkColor(hdc, COLORREF(bg));
    }
    LRESULT(brush)
}

fn send(hwnd: HWND, key: usize, id: usize) {
    // SAFETY: 親は生きている（入力欄は親より先に消える）
    unsafe {
        if let Ok(parent) = GetParent(hwnd) {
            let _ = PostMessageW(
                Some(parent),
                WM_EDIT_KEY,
                WPARAM(key),
                LPARAM(id as isize),
            );
        }
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let id = data & 0xFFFF;
    let flags = (data >> 16) as u32;
    let vk = wparam.0 as u16;
    match msg {
        WM_KEYDOWN if vk == VK_ESCAPE.0 || vk == VK_TAB.0 => {
            send(hwnd, vk as usize, id);
            LRESULT(0)
        }
        WM_KEYDOWN if vk == VK_RETURN.0 && flags & SEND_ENTER != 0 => {
            send(hwnd, vk as usize, id);
            LRESULT(0)
        }
        WM_KEYDOWN if (vk == VK_UP.0 || vk == VK_DOWN.0) && flags & SEND_ARROWS != 0 => {
            send(hwnd, vk as usize, id);
            LRESULT(0)
        }
        WM_KEYDOWN
            if vk == VK_BACK.0
                && flags & SEND_BACK_EMPTY != 0
                // SAFETY: 値を返すだけ
                && unsafe { GetWindowTextLengthW(hwnd) } == 0 =>
        {
            send(hwnd, vk as usize, id);
            LRESULT(0)
        }
        // Tab・Esc（と親へ送った Enter）の「ポン」という音を鳴らさない
        WM_CHAR if wparam.0 == 0x09 || wparam.0 == 0x1B => LRESULT(0),
        WM_CHAR if wparam.0 == 0x0D && flags & SEND_ENTER != 0 => LRESULT(0),
        WM_CHAR
            if flags & SEND_COMMA != 0
                && matches!(wparam.0 as u32, 0x2C | 0x3001 | 0xFF0C) =>
        {
            send(hwnd, KEY_COMMA, id);
            LRESULT(0)
        }
        // 複数行の入力欄は改行が CRLF でないと 1 行につながるので、貼り付ける文の改行を直す
        WM_PASTE if is_multiline(hwnd) => {
            if let Some(text) = crate::win::get_clipboard(hwnd) {
                let fixed = text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
                let wide = crate::win::to_wide(&fixed);
                // SAFETY: 文字列は呼び出しの間生きている。wParam = 1 で元に戻せる
                unsafe {
                    SendMessageW(
                        hwnd,
                        EM_REPLACESEL,
                        Some(WPARAM(1)),
                        Some(LPARAM(wide.as_ptr() as isize)),
                    );
                }
            }
            LRESULT(0)
        }
        // SAFETY: 既定の処理へ渡す
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

fn is_multiline(hwnd: HWND) -> bool {
    // SAFETY: 値を返すだけ
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    style & ES_MULTILINE as u32 != 0
}

pub fn text(hwnd: HWND) -> String {
    // SAFETY: バッファの長さを渡している
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}

struct Item<K> {
    key: K,
    hwnd: HWND,
    id: u16,
    used: bool,
    rect: RECT,
    visible: bool,
    mono: bool,
}

/// 画面に置いている入力欄。描くたびに place で位置を合わせ、描かなかったものは消す。
pub struct Edits<K> {
    items: Vec<Item<K>>,
    next_id: u16,
    /// (DPI, 文字の字体, 等幅の字体)
    fonts: Option<(u32, HFONT, HFONT)>,
    dark: bool,
}

impl<K> Default for Edits<K> {
    fn default() -> Self {
        Edits {
            items: Vec::new(),
            next_id: 100,
            fonts: None,
            dark: false,
        }
    }
}

fn make_font(dpi: u32, face: PCWSTR) -> HFONT {
    // SAFETY: 名前は静的な文字列
    unsafe {
        CreateFontW(
            -(((14 * dpi + 48) / 96) as i32),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0 as u32,
            face,
        )
    }
}

impl<K: Clone + PartialEq> Edits<K> {
    pub fn begin(&mut self) {
        for item in &mut self.items {
            item.used = false;
        }
    }

    fn font(&mut self, dpi: u32, mono: bool) -> HFONT {
        if self.fonts.is_none_or(|(d, _, _)| d != dpi) {
            let text = make_font(dpi, w!("Segoe UI Variable Text"));
            let fixed = make_font(dpi, w!("Cascadia Mono"));
            // SAFETY: 古いフォントは入力欄に付け替えてから消す
            unsafe {
                for item in &self.items {
                    let f = if item.mono { fixed } else { text };
                    SendMessageW(
                        item.hwnd,
                        WM_SETFONT,
                        Some(WPARAM(f.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
                if let Some((_, a, b)) = self.fonts.replace((dpi, text, fixed)) {
                    let _ = DeleteObject(a.into());
                    let _ = DeleteObject(b.into());
                }
            }
        }
        let (_, text, fixed) = self.fonts.unwrap_or_default();
        if mono { fixed } else { text }
    }

    /// 明暗が変わったとき（複数行の入力欄のスクロールバーの色に使う）。
    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
        for item in &self.items {
            // SAFETY: 自分で作った入力欄
            let _ = unsafe {
                SetWindowTheme(
                    item.hwnd,
                    if dark {
                        w!("DarkMode_Explorer")
                    } else {
                        w!("Explorer")
                    },
                    None,
                )
            };
        }
    }

    /// 入力欄を置く。rect は物理ピクセル（EDIT 本体の位置）。initial は作ったときだけ入れる。
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        parent: HWND,
        key: K,
        rect: RECT,
        visible: bool,
        initial: &str,
        placeholder: &str,
        dpi: u32,
        opts: Opts,
    ) -> HWND {
        let font = self.font(dpi, opts.mono);
        if let Some(item) = self.items.iter_mut().find(|i| i.key == key) {
            item.used = true;
            // SAFETY: 自分で作った入力欄
            unsafe {
                if item.rect != rect {
                    // 古い絵を持っていかない（SWP_NOCOPYBITS）。前の場所の文字が残って見えるのを防ぐ
                    let _ = SetWindowPos(
                        item.hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS,
                    );
                    let _ = RedrawWindow(
                        Some(item.hwnd),
                        None,
                        None,
                        RDW_INVALIDATE | RDW_ERASE | RDW_FRAME,
                    );
                    item.rect = rect;
                }
                if item.visible != visible {
                    let _ = ShowWindow(item.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
                    item.visible = visible;
                }
            }
            return item.hwnd;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(100);
        let mut style = WS_CHILD | WS_TABSTOP;
        if opts.multiline {
            // スクロールバーは出さない（Tauri 版の textarea と同じ見た目。ホイールとキーでは動く）
            style |= WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
        } else {
            style |= WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        }
        if opts.number {
            style |= WINDOW_STYLE(ES_NUMBER as u32);
        }
        // 複数行の入力欄は改行を CRLF で持つ
        let initial = if opts.multiline {
            initial.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            initial.to_string()
        };
        // SAFETY: 親は自分のウィンドウ
        unsafe {
            let Ok(hwnd) = CreateWindowExW(
                Default::default(),
                w!("EDIT"),
                &HSTRING::from(initial),
                style,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                Some(parent),
                Some(HMENU(id as usize as *mut _)),
                None,
                None,
            ) else {
                return HWND::default();
            };
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            if opts.limit > 0 {
                SendMessageW(hwnd, EM_LIMITTEXT, Some(WPARAM(opts.limit as usize)), None);
            }
            if !placeholder.is_empty() {
                let cue = crate::win::to_wide(placeholder);
                SendMessageW(
                    hwnd,
                    EM_SETCUEBANNER,
                    Some(WPARAM(1)),
                    Some(LPARAM(cue.as_ptr() as isize)),
                );
            }
            if self.dark {
                let _ = SetWindowTheme(hwnd, w!("DarkMode_Explorer"), None);
            }
            let data = id as usize | ((opts.send as usize) << 16);
            let _ = SetWindowSubclass(hwnd, Some(subclass), 1, data);
            if visible {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
            self.items.push(Item {
                key,
                hwnd,
                id,
                used: true,
                rect,
                visible,
                mono: opts.mono,
            });
            hwnd
        }
    }

    /// 今回描かなかった入力欄を消す。
    pub fn end(&mut self) {
        self.items.retain(|item| {
            if !item.used {
                // SAFETY: 自分で作った入力欄
                let _ = unsafe { DestroyWindow(item.hwnd) };
            }
            item.used
        });
    }

    pub fn clear(&mut self) {
        self.begin();
        self.end();
    }

    pub fn key(&self, id: u16) -> Option<K> {
        self.items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.key.clone())
    }

    pub fn hwnd(&self, key: &K) -> Option<HWND> {
        self.items.iter().find(|i| &i.key == key).map(|i| i.hwnd)
    }

    /// 入力欄の文字（複数行の改行は LF にそろえる）。無ければ None。
    pub fn text(&self, key: &K) -> Option<String> {
        self.hwnd(key).map(|h| text(h).replace("\r\n", "\n"))
    }

    pub fn focused_key(&self) -> Option<K> {
        // SAFETY: 値を返すだけ
        let focus = unsafe { GetFocus() };
        self.items
            .iter()
            .find(|i| i.hwnd == focus)
            .map(|i| i.key.clone())
    }

    pub fn is_focused(&self, key: &K) -> bool {
        // SAFETY: 値を返すだけ
        let focus = unsafe { GetFocus() };
        self.hwnd(key).is_some_and(|h| h == focus)
    }

    pub fn focus(&self, key: &K) {
        if let Some(h) = self.hwnd(key) {
            // SAFETY: 自分で作った入力欄
            let _ = unsafe { SetFocus(Some(h)) };
        }
    }

    /// 次（back なら前）の入力欄へフォーカスを移す（Tab キー）。
    pub fn focus_next(&self, back: bool) {
        let visible: Vec<&Item<K>> = self.items.iter().filter(|i| i.visible).collect();
        if visible.is_empty() {
            return;
        }
        // 画面の上から順に並べる
        let mut order: Vec<&Item<K>> = visible;
        order.sort_by_key(|i| (i.rect.top, i.rect.left));
        // SAFETY: 値を返すだけ
        let focus = unsafe { GetFocus() };
        let n = order.len();
        let pos = order.iter().position(|i| i.hwnd == focus);
        let next = match (pos, back) {
            (Some(p), false) => (p + 1) % n,
            (Some(p), true) => (p + n - 1) % n,
            (None, false) => 0,
            (None, true) => n - 1,
        };
        // SAFETY: 自分で作った入力欄
        unsafe {
            let _ = SetFocus(Some(order[next].hwnd));
            SendMessageW(order[next].hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    /// 中身を入れ替える（カーソルは末尾へ）。
    pub fn set_text(&self, key: &K, text: &str) {
        if let Some(hwnd) = self.hwnd(key) {
            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
            // SAFETY: 自分で作った入力欄
            unsafe {
                let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(usize::MAX >> 1)), Some(LPARAM(-1)));
            }
        }
    }

    /// カーソルの位置に文字を入れる（告知文のひな形に {title} などを入れる）。
    pub fn insert(&self, key: &K, text: &str) {
        if let Some(hwnd) = self.hwnd(key) {
            let wide = crate::win::to_wide(text);
            // SAFETY: 自分で作った入力欄。文字列は呼び出しの間生きている
            unsafe {
                let _ = SetFocus(Some(hwnd));
                SendMessageW(
                    hwnd,
                    EM_REPLACESEL,
                    Some(WPARAM(1)),
                    Some(LPARAM(wide.as_ptr() as isize)),
                );
            }
        }
    }
}

impl<K> Drop for Edits<K> {
    fn drop(&mut self) {
        // SAFETY: 自分で作ったもの
        unsafe {
            for item in &self.items {
                let _ = DestroyWindow(item.hwnd);
            }
            if let Some((_, a, b)) = self.fonts.take() {
                let _ = DeleteObject(a.into());
                let _ = DeleteObject(b.into());
            }
        }
    }
}
