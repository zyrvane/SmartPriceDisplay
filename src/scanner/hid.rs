//! Сканер-клавиатура: отличает быстрый ввод сканера от набора человеком.
use crate::ui::ScannerCfg;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key { Char(char), Enter, Tab, Backspace, Escape }

#[derive(Debug, PartialEq)]
pub enum Out { Scan(String), Manual(String), Typing(String) }

pub struct Assembler {
    gap: Duration,
    min: usize,
    suffix: i32,
    manual: bool,
    device: String,
    text: String,
    /// Начало последнего непрерывного быстрого фрагмента.
    seg: usize,
    last: Option<Instant>,
    /// Длина текущей быстрой очереди символов.
    run: usize,
    typing_shown: bool,
}

const IDLE: Duration = Duration::from_millis(200);
const MANUAL_TIMEOUT: Duration = Duration::from_secs(8);
/// Заминка сканера посреди кода (нагрузка, Bluetooth): быструю очередь до неё не отбрасываем.
const STALL: Duration = Duration::from_millis(1500);
/// Человек не успеет нажать клавишу и поднести товар к сканеру быстрее.
const HUMAN: Duration = Duration::from_millis(250);

impl Assembler {
    pub fn new(c: &ScannerCfg) -> Self {
        Assembler {
            gap: Duration::from_millis(c.hid_gap_ms as u64), min: c.min_len.max(1) as usize, suffix: c.suffix, manual: c.manual_on,
            device: String::new(), text: String::new(), seg: 0, last: None, run: 0, typing_shown: false,
        }
    }
    pub fn clear(&mut self) {
        self.text.clear();
        self.seg = 0;
        self.last = None;
        self.run = 0;
        self.typing_shown = false;
    }
    fn finish(&mut self) -> Option<Out> {
        let seg = self.text[self.seg..].to_string();
        let whole = self.text.clone();
        let mixed = self.seg > 0;
        self.clear();
        if whole.is_empty() { return None }
        // Быстрый фрагмент — это сканер, даже если перед ним случайно нажали клавишу.
        if seg.len() >= if mixed { self.min.max(6) } else { self.min } { return Some(Out::Scan(seg)) }
        self.manual.then_some(Out::Manual(whole))
    }
    pub fn push(&mut self, device: &str, key: Key, now: Instant) -> Option<Out> {
        if self.device != device && !self.text.is_empty() && self.last.is_some_and(|l| now - l < Duration::from_secs(1)) {
            // Одновременный ввод с двух устройств не смешиваем.
            self.clear();
        }
        self.device = device.into();
        match key {
            Key::Char(c) => {
                if self.text.len() > 256 { self.clear() }
                match self.last.map(|l| now - l) {
                    Some(d) if d > self.gap => {
                        // До паузы была быстрая очередь — это тот же штрихкод, сканер просто запнулся.
                        let stall = (self.run >= 2 && d < STALL) || d < HUMAN;
                        if !stall {
                            if self.manual { self.seg = self.text.len() } else { self.clear() }
                        }
                        self.run = 1;
                    }
                    Some(_) => self.run += 1,
                    None => self.run = 1,
                }
                self.text.push(c);
                self.last = Some(now);
                None
            }
            Key::Enter if self.suffix != 2 && self.suffix != 3 => self.finish(),
            Key::Tab if matches!(self.suffix, 0 | 2) => self.finish(),
            Key::Enter if self.seg > 0 || self.text.len() < self.min => self.finish(), // ручной ввод всегда завершается Enter
            Key::Backspace => {
                self.text.pop();
                self.seg = self.text.len();
                self.last = Some(now);
                self.typing_shown = true;
                Some(Out::Typing(self.text.clone()))
            }
            Key::Escape => { self.clear(); Some(Out::Typing(String::new())) }
            _ => None,
        }
    }
    pub fn tick(&mut self, now: Instant) -> Option<Out> {
        let idle = now - self.last?;
        if self.text.is_empty() { return None }
        // Сканер без суффикса: конец кода — пауза.
        let seg = self.text.len() - self.seg;
        if idle >= IDLE.max(self.gap * 2) && matches!(self.suffix, 0 | 3) && seg >= self.min.max(6) {
            return self.finish();
        }
        if self.manual && idle >= MANUAL_TIMEOUT {
            self.clear();
            return Some(Out::Typing(String::new()));
        }
        if self.manual && idle >= IDLE && !self.typing_shown {
            self.typing_shown = true;
            return Some(Out::Typing(self.text.clone()));
        }
        if self.typing_shown && idle < IDLE {
            return Some(Out::Typing(self.text.clone()));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn asm(suffix: i32, manual: bool) -> Assembler {
        let mut c = crate::settings::Settings::default().cfg.scanner;
        c.suffix = suffix;
        c.manual_on = manual;
        Assembler::new(&c)
    }
    fn typ(a: &mut Assembler, t: &mut Instant, s: &str, ms: u64) {
        for c in s.chars() {
            *t += Duration::from_millis(ms);
            assert_eq!(a.push("d", Key::Char(c), *t), None);
        }
    }
    #[test]
    fn scanner_vs_human() {
        let mut t = Instant::now();
        let mut a = asm(0, true);
        typ(&mut a, &mut t, "4780001234567", 5);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Scan("4780001234567".into())));
        typ(&mut a, &mut t, "1234", 250);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Manual("1234".into())));
        // случайная клавиша, потом сканер
        typ(&mut a, &mut t, "7", 900);
        t += Duration::from_millis(900);
        typ(&mut a, &mut t, "4780001234567", 5);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Scan("4780001234567".into())));
        assert_eq!(a.push("d", Key::Enter, t), None);
    }
    #[test]
    fn scanner_stall_keeps_whole_code() {
        let mut t = Instant::now();
        let mut a = asm(0, true);
        typ(&mut a, &mut t, "478000", 5);
        t += Duration::from_millis(700); // заминка посреди кода
        typ(&mut a, &mut t, "1234567", 5);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Scan("4780001234567".into())));
        // без ручного ввода — так же
        let mut a = asm(0, false);
        typ(&mut a, &mut t, "40063", 5);
        t += Duration::from_millis(400);
        typ(&mut a, &mut t, "81333931", 5);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Scan("4006381333931".into())));
        // человек медленно набрал две цифры, потом сканер — берём только код сканера
        let mut a = asm(0, true);
        typ(&mut a, &mut t, "12", 400);
        t += Duration::from_millis(900);
        typ(&mut a, &mut t, "4780001234567", 5);
        assert_eq!(a.push("d", Key::Enter, t), Some(Out::Scan("4780001234567".into())));
    }
    #[test]
    fn no_suffix_by_timeout() {
        let mut t = Instant::now();
        let mut a = asm(3, false);
        typ(&mut a, &mut t, "4780001234567", 5);
        assert_eq!(a.tick(t + Duration::from_millis(50)), None);
        assert_eq!(a.tick(t + Duration::from_millis(300)), Some(Out::Scan("4780001234567".into())));
    }
    #[test]
    fn manual_disabled_ignores_human() {
        let mut t = Instant::now();
        let mut a = asm(1, false);
        typ(&mut a, &mut t, "1234567", 300);
        assert_eq!(a.push("d", Key::Enter, t), None);
    }
    #[test]
    fn tab_suffix() {
        let mut t = Instant::now();
        let mut a = asm(2, true);
        typ(&mut a, &mut t, "12345678", 5);
        assert_eq!(a.push("d", Key::Tab, t), Some(Out::Scan("12345678".into())));
    }
}
