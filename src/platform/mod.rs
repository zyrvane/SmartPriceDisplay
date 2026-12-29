//! Слой ОС. Рабочая реализация — Windows; stub.rs нужен для разработки и тестов на Linux.
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;
#[cfg(not(windows))]
mod stub;
#[cfg(not(windows))]
pub use stub::*;

use crate::scanner::hid::Key;

/// Нажатие клавиши с указанием устройства (Raw Input).
#[derive(Clone, Debug, Default)]
pub struct InputEvent { pub device: String, pub vk: u16, pub ctrl: bool, pub alt: bool, pub shift: bool }

#[derive(Clone, Debug, Default)]
pub struct Monitor { pub x: i32, pub y: i32, pub w: i32, pub h: i32, pub primary: bool }

/// Код завершения «перезапустить интерфейс» — его понимает сторожевой процесс.
pub const EXIT_RESTART: i32 = 10;
/// Штатный выход по команде администратора. Любой другой код, включая 0, сторож считает сбоем.
pub const EXIT_QUIT: i32 = 42;
/// Портативная версия обновлена: сторож запускает новый файл и завершается.
pub const EXIT_UPDATED: i32 = 11;
/// Запущен установщик обновления: сторож завершается, установщик сам запустит программу.
pub const EXIT_INSTALLER: i32 = 12;

/// Клавиша → символ. Работает по коду клавиши, поэтому не зависит от раскладки (рус/узб/англ).
pub fn vk_to_key(vk: u16, shift: bool) -> Option<Key> {
    let pick = |a: char, b: char| Some(Key::Char(if shift { b } else { a }));
    match vk {
        0x0D => Some(Key::Enter),
        0x09 => Some(Key::Tab),
        0x08 => Some(Key::Backspace),
        0x1B => Some(Key::Escape),
        0x20 => Some(Key::Char(' ')),
        0x30..=0x39 => { let i = (vk - 0x30) as usize; pick((b'0' + i as u8) as char, b")!@#$%^&*("[i] as char) }
        0x41..=0x5A => pick((vk as u8 + 32) as char, vk as u8 as char),
        0x60..=0x69 => Some(Key::Char((b'0' + (vk - 0x60) as u8) as char)),
        0x6A => Some(Key::Char('*')),
        0x6B => Some(Key::Char('+')),
        0x6D => Some(Key::Char('-')),
        0x6E => Some(Key::Char('.')),
        0x6F => Some(Key::Char('/')),
        0xBA => pick(';', ':'), 0xBB => pick('=', '+'), 0xBC => pick(',', '<'), 0xBD => pick('-', '_'),
        0xBE => pick('.', '>'), 0xBF => pick('/', '?'), 0xC0 => pick('`', '~'), 0xDB => pick('[', '{'),
        0xDC => pick('\\', '|'), 0xDD => pick(']', '}'), 0xDE => pick('\'', '"'),
        _ => None,
    }
}

/// Разбор «Ctrl+Alt+S», «Ctrl+Shift+F5». Нужен хотя бы один из Ctrl/Alt.
pub fn parse_hotkey(s: &str) -> Option<(bool, bool, bool, u16)> {
    let (mut c, mut a, mut sh, mut vk) = (false, false, false, 0u16);
    for p in s.split('+').map(|p| p.trim().to_uppercase()) {
        match p.as_str() {
            "CTRL" => c = true,
            "ALT" => a = true,
            "SHIFT" => sh = true,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => vk = k.as_bytes()[0] as u16,
            k => vk = k.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=12).contains(n)).map(|n| 0x6F + n)?,
        }
    }
    ((c || a) && vk != 0).then_some((c, a, sh, vk))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+S"), Some((true, true, false, 0x53)));
        assert_eq!(parse_hotkey("ctrl + shift + F5"), Some((true, false, true, 0x74)));
        assert_eq!(parse_hotkey("S"), None);
        assert_eq!(parse_hotkey("Ctrl+Ы"), None);
        assert_eq!(parse_hotkey(""), None);
    }
    #[test]
    fn protect_roundtrip() {
        let p = protect("секрет").unwrap();
        assert!(!p.contains("секрет"));
        assert_eq!(unprotect(&p).as_deref(), Some("секрет"));
    }
}
