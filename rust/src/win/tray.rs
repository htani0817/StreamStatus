//! 通知領域（タスクバー右下）のアイコン。

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HICON, RegisterWindowMessageW, WM_APP, WM_CONTEXTMENU,
};
use windows::core::w;

use super::copy_to_wide;

pub const CALLBACK_MESSAGE: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;

pub enum TrayEvent {
    /// 左クリック、またはキーボードで選択された。
    Invoked,
    /// 右クリック。メニューを出す位置（物理ピクセル）。
    ContextMenu(POINT),
}

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    pub taskbar_created: u32,
}

impl Tray {
    /// アイコンはリソースから読んだ共有アイコン（破棄しない）を渡す。
    pub fn new(hwnd: HWND, icon: HICON) -> Tray {
        // SAFETY: 名前は静的な文字列
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let mut tray = Tray {
            hwnd,
            icon,
            added: false,
            taskbar_created,
        };
        tray.add();
        tray
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK_MESSAGE,
            hIcon: self.icon,
            ..Default::default()
        };
        copy_to_wide(&mut data.szTip, "StreamStatus for Twitch");
        data
    }

    fn add(&mut self) {
        let mut data = self.data();
        // SAFETY: cbSize を入れた構造体を渡している
        unsafe {
            if !self.added {
                self.added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            } else {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    /// エクスプローラーが再起動してタスクバーが作り直されたとき。
    pub fn on_taskbar_created(&mut self) {
        self.added = false;
        self.add();
    }

    /// コールバックのメッセージを読む（NOTIFYICON_VERSION_4: lParam の下位ワードがイベント、wParam が位置）。
    pub fn translate(&self, wparam: WPARAM, lparam: LPARAM) -> Option<TrayEvent> {
        match (lparam.0 as u32) & 0xFFFF {
            NIN_SELECT | NIN_KEYSELECT => Some(TrayEvent::Invoked),
            WM_CONTEXTMENU => Some(TrayEvent::ContextMenu(POINT {
                x: (wparam.0 & 0xFFFF) as i16 as i32,
                y: ((wparam.0 >> 16) & 0xFFFF) as i16 as i32,
            })),
            _ => None,
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if self.added {
            let data = self.data();
            // SAFETY: 追加したアイコンを消す
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }
}
