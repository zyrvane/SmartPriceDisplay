//! Заглушки для разработки вне Windows.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};

pub fn protect(s: &str) -> Option<String> { Some(STANDARD.encode(s.bytes().map(|b| b ^ 0x5A).collect::<Vec<_>>())) }
pub fn unprotect(s: &str) -> Option<String> {
    if s.is_empty() { return None }
    String::from_utf8(STANDARD.decode(s).ok()?.into_iter().map(|b| b ^ 0x5A).collect()).ok()
}
pub fn set_autostart(_: bool) -> Result<(), String> { Ok(()) }
pub fn autostart() -> bool { false }
pub fn keep_awake(_: bool) {}
pub fn start_input(_: Box<dyn Fn(InputEvent) + Send>) {}
pub fn set_kiosk(_: bool) {}
pub fn monitors() -> Vec<Monitor> { vec![] }
pub fn supervise() -> Option<i32> { None }
pub fn heartbeat() {}
pub fn font_exists(_: &str) -> bool { true }

pub mod video {
    use crate::media::video::*;
    pub fn run(rx: std::sync::mpsc::Receiver<VCmd>, ev: EventSink) {
        for c in rx { if let VCmd::Open { id, .. } = c { ev(id, VEvent::Error("видео доступно только в Windows".into())); } }
    }
}
