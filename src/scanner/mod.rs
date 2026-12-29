//! Scanner Manager: приём кодов от всех типов сканеров, нормализация, фильтр повторов.
//! Новый тип подключения = новая функция-поток, которая вызывает `Shared::raw` (см. serial.rs, network.rs).
pub mod hid;
pub mod network;
pub mod serial;

use crate::ui::ScannerCfg;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum ScanEvent {
    Code { code: String, source: String, manual: bool },
    /// Набор кода вручную: текущий текст (пустой — сброс).
    Typing(String),
    Rejected { raw: String, source: String, reason: String },
}

pub type Sink = Arc<dyn Fn(ScanEvent) + Send + Sync>;

pub fn ean_check(body: &str) -> u32 {
    let s: u32 = body.bytes().rev().enumerate().map(|(i, b)| (b - b'0') as u32 * if i % 2 == 0 { 3 } else { 1 }).sum();
    (10 - s % 10) % 10
}

/// Контрольная цифра EAN-8 / UPC-A / EAN-13 / GTIN-14.
pub fn ean_ok(code: &str) -> bool {
    matches!(code.len(), 8 | 12 | 13 | 14) && code.bytes().all(|b| b.is_ascii_digit())
        && ean_check(&code[..code.len() - 1]) == (code.as_bytes()[code.len() - 1] - b'0') as u32
}

pub fn normalize(raw: &str, c: &ScannerCfg) -> Result<String, String> {
    let mut s: String = raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string();
    // AIM-идентификатор символики, если сканер его передаёт: «]E0», «]C1»…
    if s.starts_with(']') && s.len() > 3 && s.is_char_boundary(3) {
        s = s[3..].to_string();
    }
    if !c.strip_prefix.is_empty() { if let Some(x) = s.strip_prefix(c.strip_prefix.as_str()) { s = x.to_string() } }
    if !c.strip_suffix.is_empty() { if let Some(x) = s.strip_suffix(c.strip_suffix.as_str()) { s = x.to_string() } }
    let s = s.trim().to_string();
    let n = s.chars().count() as i32;
    if n < c.min_len { return Err(format!("короче {} символов", c.min_len)); }
    if n > c.max_len { return Err(format!("длиннее {} символов", c.max_len)); }
    if !s.chars().all(|c| c.is_ascii_graphic() || c == ' ') { return Err("недопустимые символы".into()); }
    if c.check_ean && matches!(s.len(), 8 | 12 | 13) && s.bytes().all(|b| b.is_ascii_digit()) && !ean_ok(&s) {
        return Err("неверная контрольная цифра".into());
    }
    Ok(s)
}

pub struct Shared {
    pub cfg: ScannerCfg,
    pub stop: AtomicBool,
    sink: Sink,
    last: Mutex<Option<(String, Instant)>>,
    pub status: Mutex<BTreeMap<String, String>>,
}

impl Shared {
    pub fn raw(&self, raw: &str, source: &str) { self.accept(raw, source, false) }

    pub fn accept(&self, raw: &str, source: &str, manual: bool) {
        if raw.trim_matches(|c: char| c.is_control() || c == ' ').is_empty() { return }
        // Внутренний код, набранный вручную, может быть короче минимальной длины штрихкода.
        let mut cfg = self.cfg.clone();
        if manual { cfg.min_len = 1 }
        match normalize(raw, &cfg) {
            Ok(code) => {
                if !manual {
                    let mut l = self.last.lock().unwrap();
                    let dup = l.as_ref().is_some_and(|(c, t)| *c == code && t.elapsed() < Duration::from_millis(self.cfg.dedup_ms as u64));
                    *l = Some((code.clone(), Instant::now()));
                    if dup { return }
                }
                (self.sink)(ScanEvent::Code { code, source: source.into(), manual });
            }
            Err(reason) => (self.sink)(ScanEvent::Rejected { raw: raw.chars().take(64).collect(), source: source.into(), reason }),
        }
    }
    pub fn emit(&self, e: ScanEvent) { (self.sink)(e) }
    pub fn stopped(&self) -> bool { self.stop.load(Ordering::Relaxed) }
    pub fn set_status(&self, name: &str, s: impl Into<String>) {
        self.status.lock().unwrap().insert(name.into(), s.into());
    }
    /// Сон с быстрым выходом при остановке.
    pub fn sleep(&self, ms: u64) {
        let t = Instant::now();
        while !self.stopped() && t.elapsed() < Duration::from_millis(ms) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

pub struct Manager {
    pub shared: Arc<Shared>,
    keys: Mutex<hid::Assembler>,
}

impl Manager {
    pub fn start(cfg: ScannerCfg, sink: Sink) -> Arc<Manager> {
        let shared = Arc::new(Shared { cfg: cfg.clone(), stop: AtomicBool::new(false), sink, last: Mutex::new(None), status: Default::default() });
        if cfg.serial_on {
            for port in cfg.serial_ports.split([',', ';', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
                let (s, p) = (shared.clone(), port.to_string());
                std::thread::spawn(move || serial::run(s, p));
            }
        }
        if cfg.tcp_on {
            let s = shared.clone();
            std::thread::spawn(move || network::run(s));
        }
        Arc::new(Manager { shared, keys: Mutex::new(hid::Assembler::new(&cfg)) })
    }

    /// Нажатие клавиши от модуля платформы. device — имя устройства ввода.
    pub fn key(&self, device: &str, key: hid::Key) {
        let c = &self.shared.cfg;
        if !c.hid_on || (!c.hid_device.is_empty() && !device.is_empty() && c.hid_device != device && !c.manual_on) { return }
        // Выбран конкретный сканер: остальные клавиатуры годятся только для ручного набора.
        let only_manual = !c.hid_device.is_empty() && c.hid_device != device;
        let ev = self.keys.lock().unwrap().push(device, key, Instant::now());
        self.dispatch(ev, only_manual);
    }
    pub fn tick(&self) {
        let ev = self.keys.lock().unwrap().tick(Instant::now());
        self.dispatch(ev, false);
    }
    pub fn clear_keys(&self) { self.keys.lock().unwrap().clear() }

    fn dispatch(&self, ev: Option<hid::Out>, only_manual: bool) {
        match ev {
            Some(hid::Out::Scan(s)) if only_manual => self.shared.accept(&s, "Клавиатура", true),
            Some(hid::Out::Scan(s)) => self.shared.accept(&s, "USB/Bluetooth HID", false),
            Some(hid::Out::Manual(s)) => { self.shared.emit(ScanEvent::Typing(String::new())); self.shared.accept(&s, "Ручной ввод", true) }
            Some(hid::Out::Typing(s)) => self.shared.emit(ScanEvent::Typing(s)),
            None => {}
        }
    }
    pub fn status(&self) -> Vec<(String, String)> {
        let mut v: Vec<_> = vec![("USB / Bluetooth HID".to_string(), if self.shared.cfg.hid_on { "готов к приёму" } else { "выключен" }.to_string())];
        v.extend(self.shared.status.lock().unwrap().iter().map(|(a, b)| (a.clone(), b.clone())));
        v
    }
}
impl Drop for Manager {
    fn drop(&mut self) { self.shared.stop.store(true, Ordering::Relaxed) }
}

/// Делит поток байтов на коды: CR/LF/TAB/STX/ETX/NUL или пауза в передаче.
#[derive(Default)]
pub struct Splitter { buf: Vec<u8> }
impl Splitter {
    pub fn push(&mut self, data: &[u8]) -> Vec<String> {
        let mut out = vec![];
        for &b in data {
            if matches!(b, b'\r' | b'\n' | b'\t' | 0 | 2 | 3) {
                out.extend(self.flush());
            } else if self.buf.len() < 1024 {
                self.buf.push(b);
            }
        }
        out
    }
    pub fn flush(&mut self) -> Option<String> {
        if self.buf.is_empty() { return None }
        Some(String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned())
    }
    pub fn pending(&self) -> bool { !self.buf.is_empty() }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg() -> ScannerCfg { crate::settings::Settings::default().cfg.scanner }

    #[test]
    fn checks() {
        assert!(ean_ok("4006381333931") && ean_ok("96385074") && ean_ok("036000291452"));
        assert!(!ean_ok("4006381333932"));
        let mut c = cfg();
        assert_eq!(normalize("]E04006381333931\r\n", &c).unwrap(), "4006381333931");
        c.strip_prefix = "~".into();
        c.check_ean = true;
        assert_eq!(normalize("~4006381333931", &c).unwrap(), "4006381333931");
        assert!(normalize("~4006381333932", &c).is_err());
        assert!(normalize("12", &c).is_err());
        assert!(normalize("Привет", &c).is_err());
        assert!(normalize(&"1".repeat(60), &c).is_err());
    }
    #[test]
    fn splitter() {
        let mut s = Splitter::default();
        assert_eq!(s.push(b"\x02123"), Vec::<String>::new());
        assert_eq!(s.push(b"45\r\n678\x03\r"), ["12345", "678"]);
        s.push(b"99");
        assert!(s.pending());
        assert_eq!(s.flush().unwrap(), "99");
    }
    fn collect() -> (Sink, Arc<Mutex<Vec<ScanEvent>>>) {
        let v = Arc::new(Mutex::new(vec![]));
        let w = v.clone();
        (Arc::new(move |e| w.lock().unwrap().push(e)), v)
    }
    #[test]
    fn duplicates_filtered() {
        let (s, v) = collect();
        let mut c = cfg();
        c.dedup_ms = 100;
        let m = Manager::start(c, s);
        m.shared.raw("12345", "t");
        m.shared.raw("12345", "t");
        m.shared.raw("99999", "t");
        std::thread::sleep(Duration::from_millis(130));
        m.shared.raw("99999", "t");
        assert_eq!(v.lock().unwrap().len(), 3);
    }
    #[test]
    fn tcp_server_mode() {
        use std::io::Write;
        let (s, v) = collect();
        let mut c = cfg();
        c.tcp_on = true;
        c.tcp_mode = 1;
        c.tcp_port = 39117;
        let _m = Manager::start(c, s);
        std::thread::sleep(Duration::from_millis(200));
        let mut t = std::net::TcpStream::connect("127.0.0.1:39117").unwrap();
        t.write_all(b"4006381333931\r\n111222").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let v = v.lock().unwrap();
        assert_eq!(v.len(), 2, "{v:?}");
    }
}
