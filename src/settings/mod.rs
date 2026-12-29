//! Настройки: значения по умолчанию, загрузка, атомарное сохранение, профили, импорт/экспорт.
use crate::platform;
use crate::ui::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::Color;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub cfg: Cfg,
    pub media: Vec<MediaItem>,
    pub logo: String,
    /// Категории цен, уже встреченные в ответах сервера (для списка в настройках).
    pub known_prices: Vec<String>,
    /// Хэш Argon2 пароля администратора. Пусто — пароль не задан.
    pub admin_hash: String,
    /// Пароль сервера, зашифрованный DPAPI (base64). В открытом виде не хранится.
    pub server_secret: String,
}

fn rgb(v: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | v)
}

impl Default for Settings {
    fn default() -> Self {
        let cfg = Cfg {
            server: ServerCfg {
                server: "".into(), base: "".into(), login: "".into(),
                https: false, insecure_tls: false, timeout_s: 10, lookup: 0, upc_variants: true, check_s: 30,
            },
            price: PriceCfg {
                mode: 0, category: "".into(), store: "".into(), fallback_first: false,
                show_extra: false, extra_filter: "".into(), show_price_name: false,
                currency: "сум".into(), unit: "".into(), decimals: 0,
                show_remains: false, hide_zero: true, remain_filter: "".into(), remain_sort: 0, max_rows: 6,
                weight_on: false, weight_prefix: "20-29".into(), weight_code_len: 5, weight_strip_zero: true,
                cache_on: true, cache_hours: 12,
                compare_on: false, compare_category: "".into(), low_stock: 3,
            },
            scanner: ScannerCfg {
                hid_on: true, hid_device: "".into(), hid_gap_ms: 60, manual_on: true, suffix: 0,
                strip_prefix: "".into(), strip_suffix: "".into(), min_len: 3, max_len: 48, check_ean: false, dedup_ms: 700,
                serial_on: false, serial_ports: "".into(), baud: 9600, data_bits: 8, parity: 0,
                tcp_on: false, tcp_mode: 0, tcp_host: "".into(), tcp_port: 9100,
            },
            display: DisplayCfg {
                lang: 0, font: "Inter".into(), auto_scale: true, scale: 1.0,
                bg1: rgb(0xffffff), bg2: rgb(0xeef8f3), card: Color::from_argb_encoded(0x99ffffff), card_on: true, radius: 40,
                name_color: rgb(0x0d231c), price_color: rgb(0x00845a), info_color: rgb(0x52685f), accent: rgb(0x00a86b),
                name_size: 58, price_size: 200, currency_size: 64, info_size: 28,
                name_weight: 600, price_weight: 700, line_height: 1.05,
                align: 0, valign: 1, margin: 56, gap: 24, price_first: false,
                show_logo: true, logo_pct: 12, logo_pos: 0,
                show_barcode: true, show_hint: true, hint: "".into(), show_timer: true,
                photo_on: false, photo_dir: "".into(),
                store_name: "".into(), show_topbar: true, dark: false,
            },
            anim: AnimCfg {
                on: true, speed: 1.0, dir: 0,
                name_fx: 3, name_ms: 420, name_delay: 0,
                price_fx: 4, price_ms: 560, price_delay: 120,
                info_fx: 1, info_ms: 400, info_delay: 420,
                count_up: true, count_ms: 650, glow: true,
            },
            idle: IdleCfg {
                mode: 0, image_s: 8, fade_ms: 700, fit: 0, bg: rgb(0xffffff), volume: 40, muted: false, resume: true,
                show_logo: true, logo_pct: 16, logo_pos: 0, show_hint: true, show_clock: true, multilang: true,
            },
            audio: AudioCfg {
                on: true, lang: 0, voice: "".into(), rate: 0, volume: 90,
                say_name: true, say_price: true, say_errors: false, pause_ms: 350, expand: true,
            },
            timer: TimerCfg { show_s: 12, error_s: 5, delay_ms: 0, auto_return: true, extend: true, wait_speech: true },
            hotkeys: HotkeyCfg {
                settings: "Ctrl+Alt+S".into(), lock: "Ctrl+Alt+L".into(), fullscreen: "Ctrl+Alt+F".into(),
                test: "Ctrl+Alt+T".into(), restart: "Ctrl+Alt+R".into(), quit: "Ctrl+Alt+Q".into(),
            },
            system: SystemCfg {
                fullscreen: true, topmost: false, kiosk: false, no_sleep: true, hide_cursor: true,
                monitor: 0, renderer: 0, log_days: 30, autolock_min: 5, update_url: "".into(),
                night_on: false, night_from: "22:00".into(), night_to: "08:00".into(), night_level: 0,
                status_on: false, status_port: 8765,
                update_auto: true, update_install: true, panel_theme: 2,
            },
        };
        Settings {
            version: 1, cfg, media: vec![], logo: String::new(), known_prices: vec![],
            admin_hash: String::new(), server_secret: String::new(),
        }
    }
}

/// Рекурсивное наложение сохранённых значений на умолчания: новые поля после
/// обновления программы получают значения по умолчанию, лишние игнорируются.
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if let Some(slot) = b.get_mut(&k) {
                    merge(slot, v);
                }
            }
        }
        (b, o) => {
            let compatible = matches!(
                (&*b, &o),
                (Value::Bool(_), Value::Bool(_)) | (Value::Number(_), Value::Number(_))
                    | (Value::String(_), Value::String(_)) | (Value::Array(_), Value::Array(_))
            );
            if compatible {
                *b = o;
            }
        }
    }
}

pub fn from_json(text: &str) -> Result<Settings, String> {
    let over: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if !over.is_object() {
        return Err("ожидался объект JSON".into());
    }
    let mut base = serde_json::to_value(Settings::default()).map_err(|e| e.to_string())?;
    merge(&mut base, over);
    let mut s: Settings = serde_json::from_value(base).map_err(|e| e.to_string())?;
    s.sanitize();
    Ok(s)
}

impl Settings {
    /// Приводит значения к допустимым диапазонам (файл мог быть изменён вручную).
    pub fn sanitize(&mut self) {
        let c = &mut self.cfg;
        c.server.timeout_s = c.server.timeout_s.clamp(1, 60);
        c.server.check_s = c.server.check_s.clamp(5, 3600);
        c.price.max_rows = c.price.max_rows.clamp(1, 20);
        c.price.weight_code_len = c.price.weight_code_len.clamp(4, 6);
        c.price.cache_hours = c.price.cache_hours.clamp(1, 168);
        c.scanner.hid_gap_ms = c.scanner.hid_gap_ms.clamp(20, 500);
        c.scanner.min_len = c.scanner.min_len.clamp(1, 64);
        c.scanner.max_len = c.scanner.max_len.clamp(c.scanner.min_len, 256);
        c.scanner.dedup_ms = c.scanner.dedup_ms.clamp(0, 10_000);
        c.scanner.tcp_port = c.scanner.tcp_port.clamp(1, 65535);
        let d = &mut c.display;
        d.scale = d.scale.clamp(0.3, 3.0);
        d.name_size = d.name_size.clamp(20, 120);
        d.price_size = d.price_size.clamp(50, 300);
        d.currency_size = d.currency_size.clamp(20, 100);
        d.info_size = d.info_size.clamp(12, 80);
        d.logo_pct = d.logo_pct.clamp(5, 50);
        d.line_height = d.line_height.clamp(0.8, 2.0);
        c.anim.speed = c.anim.speed.clamp(0.25, 4.0);
        c.idle.image_s = c.idle.image_s.clamp(1, 3600);
        c.idle.logo_pct = c.idle.logo_pct.clamp(5, 50);
        c.idle.volume = c.idle.volume.clamp(0, 100);
        c.audio.volume = c.audio.volume.clamp(0, 100);
        c.audio.rate = c.audio.rate.clamp(-10, 10);
        c.timer.show_s = c.timer.show_s.clamp(1, 300);
        c.timer.error_s = c.timer.error_s.clamp(1, 60);
        c.timer.delay_ms = c.timer.delay_ms.clamp(0, 30_000);
        c.system.log_days = c.system.log_days.clamp(1, 365);
        c.system.autolock_min = c.system.autolock_min.clamp(0, 120);
        c.system.monitor = c.system.monitor.max(0);
        c.system.status_port = c.system.status_port.clamp(1024, 65535);
        c.price.low_stock = c.price.low_stock.clamp(0, 100000);
    }

    pub fn load(path: &Path) -> (Settings, Option<String>) {
        let bak = path.with_extension("json.bak");
        let mut warn = None;
        for p in [path, bak.as_path()] {
            match fs::read_to_string(p) {
                Ok(t) => match from_json(&t) {
                    Ok(s) => return (s, warn),
                    Err(e) => warn = Some(format!("Файл настроек {} повреждён: {e}", p.display())),
                },
                Err(_) => continue,
            }
        }
        (Settings::default(), warn)
    }

    /// Атомарная запись: временный файл → подмена; прошлая версия остаётся в .bak.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(serde_json::to_string_pretty(self)?.as_bytes())?;
            f.sync_all()?;
        }
        if path.exists() {
            let _ = fs::copy(path, path.with_extension("json.bak"));
        }
        fs::rename(&tmp, path)
    }

    pub fn server_password(&self) -> String {
        platform::unprotect(&self.server_secret).unwrap_or_default()
    }

    pub fn set_server_password(&mut self, p: &str) {
        self.server_secret = if p.is_empty() { String::new() } else { platform::protect(p).unwrap_or_default() };
    }

    /// Текст для экспорта/профиля: без паролей.
    pub fn export_json(&self) -> String {
        let mut s = self.clone();
        s.admin_hash.clear();
        s.server_secret.clear();
        serde_json::to_string_pretty(&s).unwrap_or_default()
    }

    /// Импорт: пароли текущей установки сохраняются.
    pub fn import_json(&self, text: &str) -> Result<Settings, String> {
        let mut s = from_json(text)?;
        s.admin_hash = self.admin_hash.clone();
        s.server_secret = self.server_secret.clone();
        Ok(s)
    }
}

pub fn hash_password(p: &str) -> String {
    use argon2::password_hash::PasswordHasher;
    argon2::Argon2::default().hash_password(p.as_bytes()).map(|h| h.to_string()).unwrap_or_default()
}

pub fn verify_password(p: &str, hash: &str) -> bool {
    use argon2::password_hash::{phc::PasswordHash, PasswordVerifier};
    PasswordHash::new(hash).map(|h| argon2::Argon2::default().verify_password(p.as_bytes(), &h).is_ok()).unwrap_or(false)
}

/// Папка данных: рядом с программой, если есть файл portable.txt, иначе профиль пользователя.
pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SPD_DATA") {
        return d.into();
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
        if dir.join("portable.txt").exists() {
            return dir.join("data");
        }
    }
    std::env::var("APPDATA").or_else(|_| std::env::var("HOME")).map(PathBuf::from).unwrap_or_default().join("SmartPriceDisplay")
}

pub fn profiles(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir.join("profiles")).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json")).map(String::from)).collect();
    v.sort();
    v
}

pub fn safe_name(n: &str) -> String {
    n.trim().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')).take(60).collect::<String>().trim_matches('.').to_string()
}
