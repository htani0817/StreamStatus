//! Win32 の小さな部品（テーマ・モニターの位置・シェル・クリップボード・ファイルの選択）。

pub mod menu;
pub mod tray;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileOpenDialog, FileSaveDialog,
    IFileOpenDialog, IFileSaveDialog, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// wchar の固定長配列へ書き込む（あふれる分は切る）。
pub fn copy_to_wide(dest: &mut [u16], s: &str) {
    let mut i = 0;
    for c in s.encode_utf16() {
        if i + 1 >= dest.len() {
            break;
        }
        dest[i] = c;
        i += 1;
    }
    dest[i] = 0;
}

/// リソースを番号で指す（MAKEINTRESOURCEW と同じ。番号をそのまま文字列のポインタの値にする）。
pub fn int_resource(id: u16) -> PCWSTR {
    PCWSTR(id as usize as *const u16)
}

pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    // SAFETY: 受け取り先は手元の変数
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

/// 暗号に使える乱数（プリセットの ID に使う）。
pub fn random_bytes(buf: &mut [u8]) {
    // SAFETY: 受け取り先の長さはスライスが持っている
    let _ = unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
}

/// アプリ（ウィンドウ側）がライトテーマか。
pub fn is_app_light() -> bool {
    let mut value = 1u32;
    let mut size = 4u32;
    // SAFETY: 4 バイトの受け取り先を渡している
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as *mut _),
            Some(&mut size),
        )
    };
    value == 1
}

/// 設定のテーマ（"system" / "light" / "dark"）を、実際の明暗にする。
pub fn resolve_dark(theme: &str) -> bool {
    match theme {
        "dark" => true,
        "light" => false,
        _ => !is_app_light(),
    }
}

/// 右クリックメニュー（Win32）の明暗を合わせる（1 = Windows に従う、2 = ダーク、3 = ライト）。
/// uxtheme の名前の無い関数（序数 135 と 136）なので、無い Windows では何もしない。
pub fn set_menu_theme(theme: &str) {
    let mode = match theme {
        "dark" => 2,
        "light" => 3,
        _ => 1,
    };
    // SAFETY: 関数の形は Windows 10 1903 以降の uxtheme と同じ
    unsafe {
        let Ok(module) = LoadLibraryW(w!("uxtheme.dll")) else {
            return;
        };
        if let Some(set) = GetProcAddress(module, PCSTR(135 as *const u8)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(mode);
        }
        if let Some(flush) = GetProcAddress(module, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

/// 指定した点があるモニターの作業領域（タスクバーを除いた範囲）と拡大率。
pub fn monitor_at(point: POINT) -> (RECT, f32) {
    // SAFETY: 受け取り先は手元の変数
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            dx as f32 / 96.0
        } else {
            1.0
        };
        (info.rcWork, scale)
    }
}

/// ブラウザなどで開く。開けたら true。
pub fn open_uri(uri: &str) -> bool {
    // SAFETY: 文字列は呼び出しの間生きている
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(uri),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // 32 より大きければ成功
    r.0 as isize > 32
}

/// クリップボードに文字を入れる。
pub fn set_clipboard(owner: HWND, text: &str) -> bool {
    let wide = to_wide(text);
    let bytes = wide.len() * 2;
    // SAFETY: 確保したメモリはクリップボードに渡す（渡せなかったときは Windows が持たない）
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(mem);
                // CF_UNICODETEXT = 13
                ok = SetClipboardData(13, Some(HANDLE(mem.0))).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// クリップボードの文字を読む（文字が無ければ None）。
pub fn get_clipboard(owner: HWND) -> Option<String> {
    // SAFETY: 開いている間だけハンドルを読み、閉じる前に Unlock する
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let mut out = None;
        // CF_UNICODETEXT = 13
        if let Ok(h) = GetClipboardData(13) {
            let mem = HGLOBAL(h.0);
            let p = GlobalLock(mem) as *const u16;
            if !p.is_null() {
                let mut len = 0;
                while *p.add(len) != 0 {
                    len += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
                let _ = GlobalUnlock(mem);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// ファイルの種類（表示名, 拡張子のパターン）
pub type Filter<'a> = (&'a str, &'a str);

fn filters(list: &[Filter]) -> (Vec<HSTRING>, Vec<COMDLG_FILTERSPEC>) {
    let strings: Vec<HSTRING> = list
        .iter()
        .flat_map(|(n, p)| [HSTRING::from(*n), HSTRING::from(*p)])
        .collect();
    let specs = strings
        .chunks(2)
        .map(|c| COMDLG_FILTERSPEC {
            pszName: PCWSTR(c[0].as_ptr()),
            pszSpec: PCWSTR(c[1].as_ptr()),
        })
        .collect();
    (strings, specs)
}

/// 「名前を付けて保存」の画面。選ばれたパスを返す（やめたら None）。
pub fn save_dialog(
    owner: HWND,
    title: &str,
    file_name: &str,
    ext: &str,
    filter: Filter,
) -> Option<String> {
    let (_keep, specs) = filters(&[filter]);
    // SAFETY: 文字列は呼び出しの間生きている。受け取った文字列は CoTaskMemFree で返す
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        dialog.SetFileTypes(&specs).ok()?;
        dialog.SetDefaultExtension(&HSTRING::from(ext)).ok()?;
        dialog.SetFileName(&HSTRING::from(file_name)).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text
    }
}

/// 「開く」の画面。選ばれたパスを返す（やめたら None）。
pub fn open_dialog(owner: HWND, title: &str, filter: Filter) -> Option<String> {
    let (_keep, specs) = filters(&[filter]);
    // SAFETY: 同上
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        dialog.SetFileTypes(&specs).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text
    }
}

/// 確認用（--preview-*）の点を「x,y」から読む。
#[allow(dead_code)]
pub fn parse_point(text: &str) -> Option<POINT> {
    let mut parts = text.split(',');
    let x = parts.next()?.trim().parse().ok()?;
    let y = parts.next()?.trim().parse().ok()?;
    Some(POINT { x, y })
}
