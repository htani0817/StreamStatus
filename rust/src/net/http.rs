//! HTTPS の通信（Windows 標準の WinHTTP）。呼んだスレッドで応答まで待つ。
//! UI スレッドからは呼ばず、裏のスレッドで使う。

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_DECOMPRESSION, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR};

/// 応答を待つ上限（Tauri 版と同じ 15 秒）。
const TIMEOUT_MS: i32 = 15_000;
/// 読み込む応答の上限（画像も含めて、これより大きいものは扱わない）。
const MAX_BODY: usize = 8 * 1024 * 1024;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// WinHTTP のハンドル（スレッドをまたいで使ってよい）。
struct Handle(*mut c_void);
// SAFETY: WinHTTP のハンドルはどのスレッドから使ってもよい
unsafe impl Send for Handle {}
// SAFETY: 同上
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 自分で開いたハンドル
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// 通信のセッション（アプリで 1 つだけ作り、使い回す）。
fn session() -> Option<&'static Handle> {
    static SESSION: OnceLock<Handle> = OnceLock::new();
    let h = SESSION.get_or_init(|| {
        let agent = HSTRING::from(concat!("StreamStatus/", env!("CARGO_PKG_VERSION")));
        // SAFETY: 文字列は呼び出しの間生きている
        unsafe {
            let h = WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if !h.is_null() {
                let _ = WinHttpSetTimeouts(h, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);
                // WINHTTP_DECOMPRESSION_FLAG_ALL（gzip と deflate）
                let flags: u32 = 3;
                let _ = WinHttpSetOption(
                    Some(h),
                    WINHTTP_OPTION_DECOMPRESSION,
                    Some(std::slice::from_raw_parts(
                        &flags as *const u32 as *const u8,
                        4,
                    )),
                );
            }
            Handle(h)
        }
    });
    (!h.0.is_null()).then_some(h)
}

/// 「https://host/path?query」を host と path?query に分ける。https 以外は断る。
fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    match rest.find('/') {
        Some(i) => Some((&rest[..i], &rest[i..])),
        None => Some((rest, "/")),
    }
}

/// 1 回の通信。失敗（つながらない・時間切れ）は Err。
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
) -> Result<Response, ()> {
    let session = session().ok_or(())?;
    let (host, path) = split_url(url).ok_or(())?;
    let mut header_text = String::new();
    for (k, v) in headers {
        header_text.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some((content_type, _)) = body {
        header_text.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    let header_wide: Vec<u16> = header_text.encode_utf16().collect();
    // SAFETY: ハンドルは Handle が閉じる。文字列と中身は呼び出しの間生きている
    unsafe {
        let connect = Handle(WinHttpConnect(
            session.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return Err(());
        }
        let req = Handle(WinHttpOpenRequest(
            connect.0,
            &HSTRING::from(method),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_OPEN_REQUEST_FLAGS(WINHTTP_FLAG_SECURE.0),
        ));
        if req.0.is_null() {
            return Err(());
        }
        let (ptr, len) = match body {
            Some((_, b)) => (Some(b.as_ptr() as *const c_void), b.len() as u32),
            None => (None, 0),
        };
        WinHttpSendRequest(
            req.0,
            (!header_wide.is_empty()).then_some(header_wide.as_slice()),
            ptr,
            len,
            len,
            0,
        )
        .map_err(|_| ())?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| ())?;

        let mut status = 0u32;
        let mut size = 4u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|_| ())?;

        let mut out = Vec::new();
        loop {
            let mut available = 0u32;
            WinHttpQueryDataAvailable(req.0, &mut available).map_err(|_| ())?;
            if available == 0 {
                break;
            }
            let start = out.len();
            if start + available as usize > MAX_BODY {
                return Err(());
            }
            out.resize(start + available as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(
                req.0,
                out[start..].as_mut_ptr() as *mut c_void,
                available,
                &mut read,
            )
            .map_err(|_| ())?;
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Ok(Response {
            status: status as u16,
            body: out,
        })
    }
}

/// フォームの形（a=1&b=2）にする。
pub fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                crate::core::text::url_encode(k),
                crate::core::text::url_encode(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

/// URL の後ろに ?a=1&b=2 を付ける。
pub fn with_query(url: &str, pairs: &[(&str, &str)]) -> String {
    if pairs.is_empty() {
        return url.to_string();
    }
    let q = String::from_utf8(form(pairs)).unwrap_or_default();
    format!("{url}?{q}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlを分ける() {
        assert_eq!(
            split_url("https://api.twitch.tv/helix/users?id=1"),
            Some(("api.twitch.tv", "/helix/users?id=1"))
        );
        assert_eq!(split_url("https://a.b"), Some(("a.b", "/")));
        assert_eq!(split_url("http://a.b/"), None);
    }

    #[test]
    fn クエリを付ける() {
        assert_eq!(
            with_query("https://x/y", &[("query", "a b"), ("first", "10")]),
            "https://x/y?query=a%20b&first=10"
        );
    }
}
