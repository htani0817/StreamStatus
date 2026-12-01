//! ログイン情報（トークン）を Windows の資格情報マネージャーに保存する。ファイルには書かない。
//!
//! Tauri 版（keyring 3.6.3）と同じ形で書くので、1.x でログインしたまま 2.0 に入れ替えても続けて使える。
//! - 種類: 汎用資格情報、名前: 「twitch-session.StreamStatus for Twitch」、ユーザー名: 「twitch-session」
//! - 中身: セッションの JSON を UTF-16LE にしたもの（末尾の 0 は付けない）

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
    CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PWSTR};

use crate::twitch::Session;

const SERVICE: &str = "StreamStatus for Twitch";
const ACCOUNT: &str = "twitch-session";

fn target() -> String {
    format!("{ACCOUNT}.{SERVICE}")
}

pub fn load() -> Option<Session> {
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: 受け取った資格情報は CredFree で返す
    unsafe {
        CredReadW(&HSTRING::from(target()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
        let c = &*cred;
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        CredFree(cred as *const _);
        let text = String::from_utf16(&wide).ok()?;
        serde_json::from_str(&text).ok()
    }
}

pub fn save(session: &Session) -> Result<(), String> {
    let text = serde_json::to_string(session).map_err(|e| e.to_string())?;
    let mut blob: Vec<u8> = text.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let mut name = crate::win::to_wide(&target());
    let mut user = crate::win::to_wide(ACCOUNT);
    let mut comment = crate::win::to_wide("keyring v3.6.3");
    let mut alias = crate::win::to_wide("");
    let cred = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_mut_ptr()),
        Comment: PWSTR(comment.as_mut_ptr()),
        LastWritten: FILETIME::default(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_ENTERPRISE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: PWSTR(alias.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
    };
    // SAFETY: 文字列と中身は呼び出しの間生きている
    unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("ログイン情報を保存できませんでした: {e}"))
}

pub fn clear() {
    // SAFETY: 名前は呼び出しの間生きている
    let _ = unsafe { CredDeleteW(&HSTRING::from(target()), CRED_TYPE_GENERIC, None) };
}
