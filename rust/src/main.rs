//! StreamStatus for Twitch（Rust 版）。配信タイトル・カテゴリ・タグのプリセットを Twitch に反映する。
#![windows_subsystem = "windows"]

mod app;
mod core;
mod net;
mod secrets;
mod twitch;
mod ui;
mod win;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, TranslateMessage,
};
use windows::core::w;

use crate::app::Login;
use crate::core::model::{ChannelInfo, now_ms, now_secs};

/// 起動の引数（見た目の確認用）。
#[derive(Default)]
struct Args {
    /// editor / new / settings / login / menu
    open: Option<String>,
    theme: Option<String>,
}

impl Args {
    fn parse() -> Args {
        let mut args = Args::default();
        for arg in std::env::args().skip(1) {
            let (key, value) = arg.split_once('=').unwrap_or((arg.as_str(), ""));
            match key {
                "--preview-open" => args.open = Some(value.to_string()),
                "--preview-theme" if matches!(value, "light" | "dark" | "system") => {
                    args.theme = Some(value.to_string())
                }
                _ => {}
            }
        }
        args
    }

    fn preview(&self) -> bool {
        self.open.is_some() || self.theme.is_some()
    }
}

/// 2 つめの起動なら、動いている方に知らせて true を返す。
fn already_running() -> bool {
    // SAFETY: 名前付きのミューテックス。プロセスが終わるまで持ち続ける（ハンドルは閉じない）
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\StreamStatus.SingleInstance"));
        if mutex.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        if let Ok(event) = OpenEventW(
            EVENT_MODIFY_STATE,
            false,
            w!("Local\\StreamStatus.Activate"),
        ) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
        true
    }
}

/// 2 つめの起動から知らせを受けたら、ウィンドウを前に出す。
fn listen_activate() {
    // SAFETY: 自動で戻るイベント。スレッドはプロセスが終わるまで待ち続ける
    let Ok(event) =
        (unsafe { CreateEventW(None, false, false, w!("Local\\StreamStatus.Activate")) })
    else {
        return;
    };
    let raw = event.0 as isize;
    std::thread::spawn(move || {
        let event = HANDLE(raw as *mut _);
        loop {
            // SAFETY: 上で作ったイベント
            if unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0 {
                return;
            }
            app::post(|app| app.show_window());
        }
    });
}

/// 見た目の確認用に、開いた状態を作る（通信はしない）。
fn open_preview(app: &mut app::App, what: &str) {
    // いまの配信の見本（ログインしていれば）
    if app.user.is_some()
        && app.channel.is_none()
        && let Some(p) = app.store.data.presets.first()
    {
        app.channel = Some(ChannelInfo {
            login: app
                .user
                .as_ref()
                .map(|u| u.login.clone())
                .unwrap_or_default(),
            name: app
                .user
                .as_ref()
                .map(|u| u.display_name.clone())
                .unwrap_or_default(),
            title: core::text::fill_counter(p.title.trim(), p.count),
            category: p.category.clone(),
            tags: p.tags.clone(),
            fetched_at: now_ms(),
        });
        app.fetched_label = "12:00".into();
        app.channel_status = app::ChannelStatus::Ok;
    }
    match what {
        "editor" => app.open_editor(Some(0), false),
        "new" => app.open_editor(None, false),
        "settings" => app.open_settings(),
        "login" => {
            app.sheet = Some(ui::sheets::Sheet::new(ui::sheets::SheetKind::Login));
            app.login = Login::Waiting {
                user_code: "ABCDWXYZ".into(),
                uri: String::new(),
                deadline: now_secs() + 1800,
            };
        }
        _ => {}
    }
}

fn main() {
    let args = Args::parse();
    let preview = args.preview();
    if !preview && already_running() {
        return;
    }
    // SAFETY: UI スレッドの初期化
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    }
    if !preview {
        listen_activate();
    }

    let app = app::App::new(preview, args.theme.clone());
    app::install(app);
    app::with_app(|app| {
        app.show_window();
        if preview {
            open_preview(app, args.open.as_deref().unwrap_or(""));
        }
    });

    let mut msg = MSG::default();
    // SAFETY: 普通のメッセージループ
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    drop(app::uninstall());
}
