//! Интеграция с Windows.
pub mod input;
pub mod tts;
pub mod video;
mod watchdog;
pub use input::{set_kiosk, start_input};
pub use watchdog::{heartbeat, supervise};

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;

fn blob(b: &mut [u8]) -> CRYPT_INTEGER_BLOB { CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_mut_ptr() } }

unsafe fn take(b: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = std::slice::from_raw_parts(b.pbData, b.cbData as usize).to_vec();
    let _ = LocalFree(Some(HLOCAL(b.pbData as _)));
    v
}

/// DPAPI: расшифровать может только та же учётная запись Windows на том же компьютере.
pub fn protect(s: &str) -> Option<String> {
    let mut data = s.as_bytes().to_vec();
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&blob(&mut data), w!("SmartPriceDisplay"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        Some(STANDARD.encode(take(out)))
    }
}
pub fn unprotect(s: &str) -> Option<String> {
    if s.is_empty() { return None }
    let mut data = STANDARD.decode(s).ok()?;
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&blob(&mut data), None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        String::from_utf8(take(out)).ok()
    }
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APP: PCWSTR = w!("SmartPriceDisplay");

pub fn set_autostart(on: bool) -> Result<(), String> {
    let r = unsafe {
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let v: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, APP, REG_SZ.0, Some(v.as_ptr() as _), (v.len() * 2) as u32)
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, APP) { ERROR_FILE_NOT_FOUND => ERROR_SUCCESS, e => e }
        }
    };
    r.ok().map_err(|e| e.message())
}
pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, APP, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

/// Запрет сна и отключения экрана. Вызывать из долгоживущего (главного) потока.
pub fn keep_awake(on: bool) {
    unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }); }
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, p: LPARAM) -> BOOL {
        let v = &mut *(p.0 as *mut Vec<Monitor>);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut i).as_bool() {
            let r = i.rcMonitor;
            v.push(Monitor { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, primary: i.dwFlags & 1 != 0 });
        }
        true.into()
    }
    let mut v: Vec<Monitor> = vec![];
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize)); }
    v.sort_by_key(|m| (!m.primary, m.x, m.y));
    v
}

/// Установлен ли шрифт. Результат запоминается: вызывается при каждой перерисовке текста.
pub fn font_exists(name: &str) -> bool {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local!(static SEEN: RefCell<HashMap<String, bool>> = RefCell::default());
    unsafe extern "system" fn cb(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, p: LPARAM) -> i32 { *(p.0 as *mut bool) = true; 0 }
    let name = name.trim();
    if name.is_empty() || name.encode_utf16().count() > 31 { return false }
    if name.eq_ignore_ascii_case("Inter") { return true }
    SEEN.with(|m| *m.borrow_mut().entry(name.to_string()).or_insert_with(|| unsafe {
        let mut lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        for (d, c) in lf.lfFaceName.iter_mut().zip(name.encode_utf16()) { *d = c }
        let mut found = false;
        let dc = GetDC(None);
        EnumFontFamiliesExW(dc, &lf, Some(cb), LPARAM(&mut found as *mut bool as isize), 0);
        ReleaseDC(None, dc);
        found
    }))
}

pub(super) fn hs(s: &str) -> HSTRING { HSTRING::from(s) }
