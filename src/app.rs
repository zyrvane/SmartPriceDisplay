//! Приложение: связывает сканеры, сервер, экран, озвучку и панель администратора.
//! Всё состояние живёт в главном потоке; другие потоки обращаются к нему через `on_ui`.
use crate::api::client::Client;
use crate::api::models::{ApiError, Product, ProductPrice};
use crate::api::price::{self, MainPrice};
use crate::audio::{speech::{Phrase, Speech}, text};
use crate::database::Db;
use crate::media::{image as img, video::{FRAME_BUSY, VCmd, VEvent, Video}};
use crate::platform::{self, InputEvent, EXIT_QUIT, EXIT_RESTART};
use crate::scanner::{self, Manager, ScanEvent};
use crate::settings::{self, Settings};
use crate::strings as tr;
use crate::ui::*;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const IDLE: i32 = 0;
const LOADING: i32 = 1;
const PRODUCT: i32 = 2;
const NOT_FOUND: i32 = 3;
const ERROR: i32 = 4;
const NO_PRICE: i32 = 5;

static EXIT: AtomicI32 = AtomicI32::new(0);
/// Передавать ли нажатия в приёмник сканера (выключено при вводе паролей и настроек).
static KEYS_ON: AtomicBool = AtomicBool::new(true);
/// Поколение проверки связи: старые фоновые задачи завершаются сами.
static HEALTH_GEN: AtomicU64 = AtomicU64::new(0);

/// Приёмник сканеров доступен из потока ввода: код собирается по времени самих нажатий,
/// а не по времени обработки в интерфейсе, который на слабом компьютере может отставать.
static SCANNER: std::sync::Mutex<Option<Arc<Manager>>> = std::sync::Mutex::new(None);
fn scanner_now() -> Option<Arc<Manager>> { SCANNER.lock().ok().and_then(|s| s.clone()) }

fn feed(e: InputEvent) {
    if !e.ctrl && !e.alt && KEYS_ON.load(Ordering::Relaxed) {
        if let (Some(m), Some(k)) = (scanner_now(), platform::vk_to_key(e.vk, e.shift)) { m.key(&e.device, k) }
    }
    on_ui(move |a| a.input(e));
}

thread_local!(static APP: OnceCell<Rc<App>> = const { OnceCell::new() });

/// Выполнить действие в главном потоке.
pub fn on_ui(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || APP.with(|a| { if let Some(a) = a.get() { f(a) } }));
}
pub fn exit_code() -> i32 { EXIT.load(Ordering::Relaxed) }
pub fn fatal(dir: &Path, text: &str) {
    Db::open(&dir.join("data.db")).log(2, text);
    eprintln!("{text}");
}
fn quit(code: i32) {
    EXIT.store(code, Ordering::Relaxed);
    let _ = slint::quit_event_loop();
}
fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> { ModelRc::new(VecModel::from(v)) }
fn row(a: impl Into<SharedString>, b: impl Into<SharedString>, dim: bool) -> Row { Row { label: a.into(), value: b.into(), dim } }
fn file_name(p: &str) -> String { Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

struct State {
    s: Settings,
    media: Vec<MediaItem>, // черновик списка рекламы
    logo: String,          // черновик логотипа
    client: Client,
    seq: u64,
    task: Option<tokio::task::AbortHandle>,
    shown_code: String,
    task_code: String,
    hide_at: Option<Instant>,
    total: Duration,
    anim_from: Instant,
    price: f64,
    pending: String, // действие после ввода пароля
    tries: u32,
    locked_until: Option<Instant>,
    activity: Instant,
    preview_idle: bool,
    toast_until: Option<Instant>,
    scan_log: Vec<Row>,
    online: Option<bool>,
}

/// Состояние обновления.
#[derive(Default)]
struct Upd { info: Option<crate::update::Info>, busy: bool, checked: Option<Instant>, failed: Option<Instant> }

/// Проигрыватель режима ожидания.
#[derive(Default)]
struct Idle { list: Vec<MediaItem>, pos: usize, token: u64, until: Option<Instant>, left: Option<Duration>, video: bool, loaded: String, failed: Vec<(String, Instant)>, logged: Vec<String>, paused: bool }

pub struct App {
    win: slint::Weak<MainWindow>,
    dir: PathBuf,
    db: Db,
    speech: Speech,
    video: Video,
    rt: tokio::runtime::Handle,
    st: RefCell<State>,
    idle: RefCell<Idle>,
    anim: Timer,
    last_frame: Cell<Instant>,
    ticker: Timer,
    pulse: Cell<Instant>,
    upd: RefCell<Upd>,
    slow: Cell<Instant>,
    lang_turn: Cell<(Instant, i32)>,
    beat: Cell<Instant>,
    started: Instant,
    marker: RefCell<Option<PathBuf>>,
    software: bool,
    dialog: Cell<bool>,
    speak_wait: Cell<bool>,
}

impl App {
    pub fn start(win: &MainWindow, dir: PathBuf, s: Settings, warn: Option<String>, rt: tokio::runtime::Handle, marker: PathBuf, software: bool) -> Rc<App> {
        let db = Db::open(&dir.join("data.db"));
        db.cleanup(s.cfg.system.log_days);
        crate::update::cleanup(&dir.join("updates"));
        db.log(0, &format!("Запуск программы, версия {}", env!("CARGO_PKG_VERSION")));
        if let Some(w) = warn { db.log(2, &w) }
        let video = Video::start(Arc::new(|id, e| on_ui(move |a| a.on_video(id, e))));
        let client = { let _g = rt.enter(); Client::new(&s.cfg.server, s.server_password()) };
        let now = Instant::now();
        let app = Rc::new(App {
            win: win.as_weak(), dir, db, speech: Speech::start(), video, rt,
            st: RefCell::new(State {
                media: s.media.clone(), logo: s.logo.clone(), s, client, seq: 0, task: None, shown_code: String::new(), task_code: String::new(), hide_at: None,
                total: Duration::ZERO, anim_from: now, price: 0.0, pending: String::new(), tries: 0, locked_until: None, activity: now,
                preview_idle: false, toast_until: None, scan_log: vec![], online: None,
            }),
            idle: Default::default(), anim: Timer::default(), last_frame: Cell::new(now), ticker: Timer::default(), pulse: Cell::new(now), upd: Default::default(), slow: Cell::new(now), lang_turn: Cell::new((now, 0)), beat: Cell::new(now), started: now,
            marker: RefCell::new(Some(marker)), software, dialog: Cell::new(false), speak_wait: Cell::new(false),
        });
        APP.with(|a| { let _ = a.set(app.clone()); });

        let ui = win.global::<Ui>();
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        ui.set_data_dir(app.dir.display().to_string().into());
        ui.on_font(|f| if platform::font_exists(&f) { f } else { "Inter".into() });
        ui.on_backdrop(crate::media::backdrop::get);
        ui.on_grain(crate::media::backdrop::grain);
        ui.on_hex(|c| { let a = c.alpha(); if a == 255 { format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue()) } else { format!("#{:02x}{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue(), a) }.into() });
        ui.on_unhex(|s, old| parse_color(&s).unwrap_or(old));
        // Действие выполняется после завершения обработчика интерфейса: он может закрыть сам себя.
        ui.on_act(|c, a| { let (c, a) = (c.to_string(), a.to_string()); on_ui(move |app| app.act(&c, &a)) });
        win.on_dev_key(|t, c, a, s| if cfg!(not(windows)) { if let Some(e) = dev_event(&t, c, a, s) { feed(e) } });
        win.window().on_close_requested(|| { on_ui(|a| a.guarded("quit")); slint::CloseRequestResponse::KeepWindowShown });

        app.apply(None);
        app.show_idle();
        platform::start_input(Box::new(feed));
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(m) = scanner_now() { m.tick() }
        });
        app.ticker.start(TimerMode::Repeated, Duration::from_millis(100), || APP.with(|a| { if let Some(a) = a.get() { a.tick() } }));
        if app.st.borrow().client.url().is_err() && app.st.borrow().s.admin_hash.is_empty() {
            // Первый запуск: сразу открываем настройку сервера.
            app.open_panel(1);
        }
        app
    }

    fn w(&self) -> MainWindow { self.win.unwrap() }
    fn cfg(&self) -> Cfg { self.st.borrow().s.cfg.clone() }
    fn file(&self) -> PathBuf { self.dir.join("settings.json") }
    fn screen(&self) -> i32 { self.w().global::<Ui>().get_screen() }
    /// Настройки, действующие на экране: при предпросмотре — черновик.
    fn view(&self) -> Cfg { self.w().global::<Ui>().get_cfg() }

    fn save_file(&self) {
        let r = self.st.borrow().s.save(&self.file());
        if let Err(e) = r {
            self.db.log(2, &format!("Настройки не сохранены: {e}"));
            self.toast(2, &format!("Настройки не сохранены: {e}"));
        }
    }

    // ───────────── Применение настроек ─────────────

    /// old = None — первый запуск: применить всё.
    fn apply(self: &Rc<Self>, old: Option<Settings>) {
        let s = self.st.borrow().s.clone();
        let c = &s.cfg;
        let win = self.w();
        let ui = win.global::<Ui>();
        ui.set_cfg(c.clone());
        ui.set_saved(c.clone());
        let l = c.display.lang;
        ui.set_hint(if c.display.hint.trim().is_empty() { tr::next_hint(l).into() } else { c.display.hint.clone() });
        let _ = l;
        self.idle_texts();
        ui.set_has_admin(!s.admin_hash.is_empty());
        self.load_logo(&s.logo);

        let changed = |f: fn(&Settings) -> String| old.as_ref().is_none_or(|o| f(o) != f(&s));
        if changed(|s| format!("{:?}{}", s.cfg.server, s.server_secret)) {
            let client = { let _g = self.rt.enter(); Client::new(&c.server, s.server_password()) };
            if old.is_some() { self.db.clear_cache() }
            self.st.borrow_mut().client = client.clone();
            self.start_health(client, c.server.check_s);
        }
        if changed(|s| format!("{:?}", s.cfg.scanner)) {
            let m = Manager::start(c.scanner.clone(), Arc::new(|e| on_ui(move |a| a.on_scan(e))));
            *SCANNER.lock().unwrap() = Some(m);
        }
        if changed(|s| format!("{}{}", s.cfg.system.status_on, s.cfg.system.status_port)) {
            if c.system.status_on {
                self.publish_status();
                let (db, port) = (self.db.clone(), c.system.status_port as u16);
                crate::monitor::start(&self.rt, port, move |e| db.log(2, &format!("Мониторинг: порт {port} недоступен: {e}")));
            } else { crate::monitor::stop() }
        }
        if changed(|s| format!("{:?}", s.cfg.system)) {
            platform::keep_awake(c.system.no_sleep);
            platform::set_kiosk(c.system.kiosk);
            win.set_topmost(c.system.topmost);
            self.place_window();
        }
        if changed(|s| format!("{:?}{:?}", s.media, s.cfg.idle.mode)) {
            let list = if c.idle.mode == 1 { s.media.clone() } else { vec![] };
            self.idle_reset(list);
        }
    }

    fn place_window(self: &Rc<Self>) {
        let c = self.cfg().system;
        let win = self.w();
        let mons = platform::monitors();
        if let Some(m) = mons.get(c.monitor as usize).filter(|_| mons.len() > 1) {
            win.window().set_fullscreen(false);
            win.window().set_position(slint::PhysicalPosition::new(m.x + 40, m.y + 40));
        }
        let fs = c.fullscreen;
        win.window().set_fullscreen(fs);
        if mons.len() > 1 {
            // Окно ещё может не существовать — повторяем после первого показа.
            Timer::single_shot(Duration::from_millis(400), move || APP.with(|a| { if let Some(a) = a.get() {
                let m = &mons[(c.monitor as usize).min(mons.len() - 1)];
                let p = a.w().window().position();
                if !(m.x..m.x + m.w).contains(&p.x) || !(m.y..m.y + m.h).contains(&p.y) {
                    a.w().window().set_fullscreen(false);
                    a.w().window().set_position(slint::PhysicalPosition::new(m.x + 40, m.y + 40));
                    a.w().window().set_fullscreen(fs);
                }
            } }));
        }
    }

    fn load_logo(&self, path: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let im = if path.is_empty() { None } else { img::load(Path::new(path), (2000, 2000)).ok() };
        ui.set_has_logo(im.is_some());
        if let Some(b) = im { ui.set_logo(Image::from_rgba8(b)) }
        ui.set_logo_path(file_name(path).into());
    }

    fn start_health(&self, client: Client, every: i32) {
        let gen = HEALTH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        self.st.borrow_mut().online = None;
        if client.url().is_err() { self.w().global::<Ui>().set_warn_offline(false); return }
        self.rt.spawn(async move {
            let mut fails = 0;
            loop {
                let ok = client.ping().await;
                if HEALTH_GEN.load(Ordering::SeqCst) != gen { return }
                fails = if ok { 0 } else { fails + 1 };
                if ok || fails == 2 { on_ui(move |a| a.set_online(ok)) }
                // Пока связи нет, проверяем чаще, чтобы быстрее восстановиться.
                tokio::time::sleep(Duration::from_secs(if ok { every as u64 } else { (every as u64).min(10) })).await;
            }
        });
    }
    fn set_online(&self, ok: bool) {
        let prev = self.st.borrow_mut().online.replace(ok);
        if prev != Some(ok) {
            self.db.log(if ok { 0 } else { 2 }, if ok { "Связь с сервером есть" } else { "Сервер недоступен" });
            self.w().global::<Ui>().set_warn_offline(!ok);
        }
    }

    // ───────────── Ввод ─────────────

    fn input(self: &Rc<Self>, e: InputEvent) {
        self.st.borrow_mut().activity = Instant::now();
        let win = self.w();
        let ui = win.global::<Ui>();
        if e.ctrl || e.alt {
            let k = self.cfg().hotkeys;
            let hit = |s: &SharedString| platform::parse_hotkey(s) == Some((e.ctrl, e.alt, e.shift, e.vk));
            let act = if hit(&k.settings) { "settings" } else if hit(&k.lock) { "lock" } else if hit(&k.fullscreen) { "fullscreen" }
                else if hit(&k.test) { "scan-test" } else if hit(&k.restart) { "restart" } else if hit(&k.quit) { "quit" } else { "" };
            if !act.is_empty() {
                if let Some(m) = scanner_now() { m.clear_keys() }
                self.guarded(act);
            }
            return;
        }
        if ui.get_panel() && !e.device.is_empty() && ui.get_page() == 3 { ui.set_last_device(e.device.clone().into()) }
    }

    fn update_keys_on(&self) {
        let win = self.w();
        let ui = win.global::<Ui>();
        KEYS_ON.store(!ui.get_login() && (!ui.get_panel() || ui.get_page() == 3), Ordering::Relaxed);
        if let Some(m) = scanner_now() { m.clear_keys() }
        ui.set_typing("".into());
    }

    fn on_scan(self: &Rc<Self>, e: ScanEvent) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let panel = ui.get_panel() || ui.get_login();
        match e {
            ScanEvent::Typing(s) => if !panel { ui.set_typing(s.into()) },
            ScanEvent::Rejected { raw, source, reason } => {
                if panel { self.log_scan(row(raw, format!("{source}: отклонён — {reason}"), true)) }
                else { self.db.log(1, &format!("Код «{raw}» отклонён ({source}): {reason}")) }
            }
            ScanEvent::Code { code, source, manual } => {
                if panel {
                    if !manual { self.log_scan(row(code.clone(), format!("{source}, {} символов{}", code.len(), if scanner::ean_ok(&code) { ", EAN/UPC верный" } else { "" }), false)) }
                } else {
                    ui.set_typing("".into());
                    self.lookup(code, source, manual);
                }
            }
        }
    }
    fn log_scan(&self, r: Row) {
        let mut st = self.st.borrow_mut();
        st.scan_log.insert(0, r);
        st.scan_log.truncate(8);
        self.w().global::<Ui>().set_scan_log(model(st.scan_log.clone()));
    }

    // ───────────── Поиск и показ товара ─────────────

    fn lookup(self: &Rc<Self>, code: String, source: String, manual: bool) {
        let c = self.cfg();
        let scr = self.screen();
        if c.timer.extend && scr == PRODUCT && self.st.borrow().shown_code == code {
            self.arm(c.timer.show_s);
            return;
        }
        let (seq, client) = {
            let mut st = self.st.borrow_mut();
            if let Some(t) = st.task.take() {
                t.abort();
                self.db.scan(&st.task_code, &source, "поиск прерван: отсканирован следующий товар", 0, 3);
            }
            st.task_code = code.clone();
            st.seq += 1;
            st.hide_at = None;
            st.shown_code.clear();
            (st.seq, st.client.clone())
        };
        self.speech.stop();
        // Экран поиска — только если сервер отвечает не мгновенно, чтобы не мигать.
        Timer::single_shot(Duration::from_millis(if scr == IDLE { 150 } else { 350 }), move || APP.with(|a| { if let Some(a) = a.get() {
            if a.st.borrow().seq == seq && a.st.borrow().task.is_some() {
                let win = a.w();
                win.global::<Ui>().set_msg_title(tr::loading(c.display.lang).into());
                a.set_screen(LOADING);
            }
        } }));
        let db = self.db.clone();
        let pc = self.cfg().price;
        let from = Instant::now();
        let h = self.rt.spawn(async move {
            let weight = price::parse_weight(&code, &pc);
            let mut kg = None;
            let mut r = Err(ApiError::NotFound(String::new()));
            if let Some((plu, w)) = &weight {
                r = client.find_code(plu).await;
                if r.is_ok() { kg = Some(*w) }
            }
            if matches!(r, Err(ApiError::NotFound(_))) { r = client.find(&code, manual).await }
            let mut stale = None;
            match &r {
                Ok(p) => if pc.cache_on { db.cache_put(&code, p) },
                Err(e) if e.is_connection() && pc.cache_on => {
                    if let Some((ts, p)) = db.cache_get(&code, pc.cache_hours) {
                        db.log(1, &format!("{} — показана сохранённая цена", e.admin_text()));
                        if weight.is_some() { kg = weight.map(|w| w.1) }
                        stale = Some(ts);
                        r = Ok(p);
                    }
                }
                _ => {}
            }
            let ms = from.elapsed().as_millis() as i64;
            on_ui(move |a| a.finish(seq, code, source, r, kg, stale, ms));
        });
        self.st.borrow_mut().task = Some(h.abort_handle());
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(self: &Rc<Self>, seq: u64, code: String, source: String, r: Result<Product, ApiError>, kg: Option<f64>, stale: Option<i64>, ms: i64) {
        {
            let mut st = self.st.borrow_mut();
            // Уже отсканирован следующий товар — этот ответ устарел.
            if st.seq != seq { return }
            st.task = None;
        }
        let c = self.cfg();
        let l = c.display.lang;
        match r {
            Ok(p) => {
                self.remember_prices(&p);
                let sum = match price::select_main(&p.prices, &c.price) { MainPrice::Found(x) => price::format_price(x.price, c.price.decimals).replace('\u{a0}', " "), MainPrice::Missing => "нет цены нужной категории".into() };
                self.db.scan(&code, &source, &format!("{}: {sum}", p.name), ms, 1);
                self.set_online(stale.is_none());
                self.st.borrow_mut().shown_code = code.clone();
                self.show_product(&p, &code, kg, stale, &c, true);
            }
            Err(e) => {
                self.db.scan(&code, &source, &e.admin_text(), ms, if matches!(e, ApiError::NotFound(_)) { 0 } else { 2 });
                let (scr, title, sub) = match &e {
                    ApiError::NotFound(_) => (NOT_FOUND, tr::not_found(l), tr::not_found_sub(l)),
                    ApiError::NotConfigured | ApiError::BadUrl | ApiError::Auth | ApiError::NotPublished => (ERROR, tr::setup(l), tr::offline_sub(l)),
                    _ => (ERROR, tr::offline(l), tr::offline_sub(l)),
                };
                if scr == ERROR { self.db.log(2, &e.admin_text()) }
                if matches!(e, ApiError::Unreachable) { self.set_online(false) }
                self.message(scr, title, sub, &code);
                if c.audio.on && c.audio.say_errors {
                    let t = match scr { NOT_FOUND => tr::not_found(c.audio.lang), _ => tr::offline(c.audio.lang) };
                    self.say(vec![t.into()], &c.audio);
                }
            }
        }
    }

    fn message(self: &Rc<Self>, scr: i32, title: &str, sub: &str, code: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        ui.set_product(ProductData { code: code.into(), ..Default::default() });
        ui.set_msg_title(title.into());
        ui.set_msg_text(sub.into());
        self.set_screen(scr);
        self.arm(self.view().timer.error_s);
    }

    fn show_product(self: &Rc<Self>, p: &Product, code: &str, kg: Option<f64>, stale: Option<i64>, c: &Cfg, speak: bool) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let l = c.display.lang;
        let main = match price::select_main(&p.prices, &c.price) { MainPrice::Found(x) => Some(x), MainPrice::Missing => None };
        let fmt = |v: f64| price::format_price(v, c.price.decimals);
        let cur = c.price.currency.trim();
        let val = main.map_or(0.0, |m| m.price);
        let unit = if kg.is_some() { format!(" {}", tr::per_kg(l)) } else if c.price.unit.trim().is_empty() { String::new() } else { format!(" {}", c.price.unit.trim()) };
        let name = |n: &str| if n.is_empty() { "—".to_string() } else { n.to_string() };
        let disc = price::discount(&p.prices, main, &c.price);
        // Плитки: другие цены, затем наличие по магазинам; всего не больше max_rows
        let mut tiles: Vec<Tile> = price::extras(&p.prices, main, &c.price).into_iter()
            .filter(|x| !disc.is_some_and(|_| crate::api::price::same(&x.price_name, &c.price.compare_category)))
            .map(|x| Tile { label: name(&x.price_name).into(), value: format!("{} {cur}", fmt(x.price)).into(), kind: 0 }).collect();
        tiles.extend(price::remains(&p.remains, &c.price).into_iter().map(|x| {
            let kind = if x.quantity <= 0.0 { 3 } else if x.quantity <= c.price.low_stock as f64 { 2 } else { 1 };
            let value = if kind == 3 { tr::none(l).to_string() } else { format!("{}{}", price::format_qty(x.quantity), if x.quantity.fract() == 0.0 { tr::pcs(l) } else { "" }) };
            Tile { label: name(&x.location).into(), value: value.into(), kind }
        }));
        tiles.truncate(c.price.max_rows.max(1) as usize);
        let photo = if c.display.photo_on {
            let mut keys = vec![code];
            keys.extend(p.barcodes.iter().map(String::as_str));
            keys.extend(p.code.as_deref());
            img::product_photo(&c.display.photo_dir, &keys)
        } else { None };
        ui.set_product(ProductData {
            name: p.name.clone().into(), price: fmt(val).into(), currency: cur.into(), unit: unit.into(),
            chip: if c.price.show_price_name { main.map(|m| m.price_name.clone()).unwrap_or_default().into() } else { "".into() },
            old_price: disc.map(|d| format!("{} {cur}", fmt(d.0))).unwrap_or_default().into(),
            discount: disc.map(|d| format!("−{}%", d.1)).unwrap_or_default().into(),
            code: code.into(),
            note: kg.filter(|_| main.is_some()).map(|k| tr::weight(l, &price::format_qty(k), &fmt((val * k).round()), cur)).unwrap_or_default().into(),
            stale: stale.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| tr::stale(l, &t.with_timezone(&chrono::Local).format("%d.%m %H:%M").to_string())).unwrap_or_default().into(),
            tiles: model(tiles),
            photo: Image::default(), has_photo: false,
        });
        self.st.borrow_mut().price = val;
        if main.is_none() {
            ui.set_msg_title(tr::no_price(l).into());
            ui.set_msg_text("".into());
        }
        self.set_screen(if main.is_some() { PRODUCT } else { NO_PRICE });
        self.arm(c.timer.show_s);
        if let Some(f) = photo {
            let seq = self.st.borrow().seq;
            std::thread::spawn(move || if let Ok(b) = img::load(&f, (1400, 1400)) { on_ui(move |a| {
                if a.st.borrow().seq == seq && matches!(a.screen(), PRODUCT | NO_PRICE) {
                    let win = a.w();
                    let ui = win.global::<Ui>();
                    let mut d = ui.get_product();
                    d.photo = Image::from_rgba8(b);
                    d.has_photo = true;
                    ui.set_product(d);
                }
            }) });
        }
        if speak && c.audio.on {
            let a = &c.audio;
            let mut parts = vec![];
            if a.say_name { parts.push(format!("{}.", text::name(&p.name, a.lang, a.expand).trim_end_matches('.'))) }
            if a.say_price && main.is_some() { parts.push(format!("{} — {}.", text::price_intro(a.lang), text::price(val, cur, a.lang))) }
            self.say(parts, a);
        }
    }

    fn say(&self, parts: Vec<String>, a: &AudioCfg) {
        self.speak_wait.set(true);
        self.speech.say(Phrase { parts, pause_ms: a.pause_ms, voice: a.voice.to_string(), lang: a.lang, rate: a.rate, volume: a.volume });
    }

    /// Запоминает новые категории цен, чтобы предложить их в настройках.
    fn remember_prices(&self, p: &Product) {
        let mut st = self.st.borrow_mut();
        let new: Vec<String> = p.prices.iter().map(|x| x.price_name.clone()).filter(|n| !n.is_empty() && !st.s.known_prices.contains(n)).collect();
        if new.is_empty() || st.s.known_prices.len() > 200 { return }
        st.s.known_prices.extend(new);
        let v = st.s.known_prices.clone();
        drop(st);
        self.w().global::<Ui>().set_known_prices(model(v.into_iter().map(SharedString::from).collect()));
        self.save_file();
    }

    fn set_screen(self: &Rc<Self>, n: i32) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let prev = ui.get_screen();
        if n != IDLE {
            if prev == IDLE { self.idle_pause() }
            self.st.borrow_mut().anim_from = Instant::now();
            ui.set_t(0.0);
            ui.set_price_text(if self.view().anim.on && self.view().anim.count_up { "0".into() } else { ui.get_product().price });
            self.last_frame.set(Instant::now());
            self.anim.start(TimerMode::Repeated, Duration::from_millis(16), || APP.with(|a| { if let Some(a) = a.get() { a.frame() } }));
        } else {
            self.anim.stop();
        }
        ui.set_screen(n);
    }

    /// Кадр анимации. Таймер живёт только пока что-то движется.
    fn frame(&self) {
        // Если компьютер не успевает рисовать, увеличиваем шаг: между кадрами всегда остаётся
        // время на сканер и ответ сервера. На нормальном железе шаг остаётся 16 мс.
        let now = Instant::now();
        let took = now - self.last_frame.replace(now);
        if took > self.anim.interval() + Duration::from_millis(6) {
            self.anim.set_interval((took * 3 / 2).min(Duration::from_millis(150)));
        }
        let win = self.w();
        let ui = win.global::<Ui>();
        let a = ui.get_cfg().anim;
        let (t, val) = { let st = self.st.borrow(); (st.anim_from.elapsed().as_secs_f32() * 1000.0, st.price) };
        let sp = a.speed.max(0.1);
        let fin = ui.get_product().price;
        let cnt = if a.count_up { (a.price_delay + a.count_ms) as f32 / sp } else { 0.0 };
        let end = [(a.name_delay + a.name_ms) as f32 / sp, (a.price_delay + a.price_ms) as f32 / sp, (a.info_delay + a.info_ms) as f32 / sp, cnt, 1700.0].into_iter().fold(0.0, f32::max);
        if a.on && a.count_up {
            let k = ((t * sp - a.price_delay as f32) / a.count_ms.max(1) as f32).clamp(0.0, 1.0) as f64;
            let txt = if k >= 1.0 { fin } else { price::format_price((val * (1.0 - (1.0 - k).powi(3))).floor(), 1).into() };
            if ui.get_price_text() != txt { ui.set_price_text(txt) }
        } else if ui.get_price_text() != fin { ui.set_price_text(fin) }
        ui.set_t(t);
        if ui.get_screen() != LOADING && (!a.on || t > end) {
            ui.set_t(1.0e6);
            self.anim.stop();
        }
    }

    fn arm(&self, secs: i32) {
        let c = self.view().timer;
        let mut st = self.st.borrow_mut();
        st.total = Duration::from_secs(secs as u64) + Duration::from_millis(c.delay_ms as u64);
        st.hide_at = c.auto_return.then(|| Instant::now() + st.total);
        drop(st);
        self.w().global::<Ui>().set_progress(1.0);
    }

    fn show_idle(self: &Rc<Self>) {
        let was_preview = self.w().global::<Ui>().get_preview();
        {
            let mut st = self.st.borrow_mut();
            st.hide_at = None;
            st.shown_code.clear();
        }
        self.set_screen(IDLE);
        if was_preview { self.preview_end() } else { self.idle_resume() }
    }

    // ───────────── Режим ожидания ─────────────

    fn idle_reset(self: &Rc<Self>, list: Vec<MediaItem>) {
        self.video.send(VCmd::Close);
        let win = self.w();
        let ui = win.global::<Ui>();
        ui.set_has_video(false);
        ui.set_has_img(false);
        {
            let mut i = self.idle.borrow_mut();
            let token = i.token + 1;
            *i = Idle { list: list.into_iter().filter(|m| m.on).collect(), token, paused: ui.get_screen() != IDLE, ..Default::default() };
        }
        self.idle_play(0);
    }

    /// Показать материал с номером from или ближайший доступный после него.
    fn idle_play(self: &Rc<Self>, from: usize) {
        let mut i = self.idle.borrow_mut();
        let n = i.list.len();
        i.failed.retain(|(_, t)| t.elapsed() < Duration::from_secs(60));
        let next = (0..n).map(|k| (from + k) % n).find(|&k| {
            let p = i.list[k].path.as_str();
            Path::new(p).is_file() && !i.failed.iter().any(|(f, _)| f == p)
        });
        let win = self.w();
        let ui = win.global::<Ui>();
        let Some(k) = next else {
            // Показать нечего: стандартная заставка; повтор через минуту — файл мог вернуться.
            ui.set_has_img(false);
            ui.set_has_video(false);
            i.until = (n > 0).then(|| Instant::now() + Duration::from_secs(60));
            return;
        };
        i.token += 1;
        i.pos = k;
        i.left = None;
        let (token, item) = (i.token, i.list[k].clone());
        let c = ui.get_cfg().idle;
        let secs = Duration::from_secs(if item.seconds > 0 { item.seconds } else { c.image_s } as u64);
        let sz = win.window().size();
        i.video = item.video;
        if item.video {
            i.until = None;
            i.loaded.clear();
            if i.paused { return }
            let (a, b) = (sz.width.clamp(640, 1920), sz.height.clamp(360, 1920));
            self.video.send(VCmd::Open { id: token, path: item.path.to_string(), volume: c.volume as f64 / 100.0, muted: c.muted, max: (a, b) });
        } else {
            i.until = Some(Instant::now() + secs);
            if i.loaded == item.path.as_str() && ui.get_has_img() && !ui.get_has_video() { return }
            let path = item.path.to_string();
            let max = (sz.width.max(1280), sz.height.max(720));
            std::thread::spawn(move || {
                let r = img::load(Path::new(&path), max);
                on_ui(move |a| a.on_image(token, path, r));
            });
        }
    }

    fn on_image(self: &Rc<Self>, token: u64, path: String, r: Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, String>) {
        if self.idle.borrow().token != token { return }
        let win = self.w();
        let ui = win.global::<Ui>();
        match r {
            Ok(b) => {
                let im = Image::from_rgba8(b);
                let to_b = ui.get_has_img() && !ui.get_show_b();
                if to_b { ui.set_img_b(im) } else { ui.set_img_a(im) }
                ui.set_show_b(to_b);
                ui.set_has_img(true);
                ui.set_has_video(false);
                self.video.send(VCmd::Close);
                self.idle.borrow_mut().loaded = path;
            }
            Err(e) => self.media_failed(path, e),
        }
    }

    fn media_failed(self: &Rc<Self>, path: String, e: String) {
        // Проверяем файл раз в минуту, но в журнал пишем один раз.
        let first = { let mut i = self.idle.borrow_mut(); let n = !i.logged.contains(&path); if n { i.logged.push(path.clone()) } n };
        if first { self.db.log(1, &format!("Материал «{}» пропущен: {e}", file_name(&path))) }
        let next = {
            let mut i = self.idle.borrow_mut();
            i.failed.push((path, Instant::now()));
            i.pos + 1
        };
        self.idle_play(next);
    }

    fn on_video(self: &Rc<Self>, id: u64, e: VEvent) {
        let (token, path, pos) = { let i = self.idle.borrow(); (i.token, i.list.get(i.pos).map(|m| m.path.to_string()).unwrap_or_default(), i.pos) };
        if matches!(e, VEvent::Frame(_)) {
            // Следующий кадр примем после перерисовки, не чаще 30 раз в секунду.
            Timer::single_shot(Duration::from_millis(25), || FRAME_BUSY.store(false, Ordering::Release));
        }
        if id != token { return }
        let win = self.w();
        let ui = win.global::<Ui>();
        match e {
            VEvent::Frame(b) => { ui.set_video(Image::from_rgba8(b)); if !ui.get_has_video() { ui.set_has_video(true) } }
            VEvent::Ended => self.idle_play(pos + 1),
            VEvent::Error(e) => self.media_failed(path, e),
        }
    }

    fn idle_pause(&self) {
        let c = self.view().idle;
        let mut i = self.idle.borrow_mut();
        if i.paused { return }
        i.paused = true;
        i.left = i.until.map(|u| u.saturating_duration_since(Instant::now()));
        i.until = None;
        if i.video { self.video.send(if c.resume { VCmd::Pause } else { VCmd::Close }) }
    }
    fn idle_resume(self: &Rc<Self>) {
        let c = self.view().idle;
        let restart = {
            let mut i = self.idle.borrow_mut();
            if !i.paused { return }
            i.paused = false;
            if let Some(l) = i.left.take() { i.until = Some(Instant::now() + l.max(Duration::from_secs(1))) }
            if i.video && c.resume && self.w().global::<Ui>().get_has_video() { self.video.send(VCmd::Resume); None } else if i.video { Some(i.pos) } else { None }
        };
        if let Some(p) = restart { self.idle_play(p) }
    }

    // ───────────── Раз в секунду: ночной режим, языки подсказки, мониторинг ─────────────

    fn each_second(self: &Rc<Self>, t: &chrono::DateTime<chrono::Local>) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let c = ui.get_cfg();
        let idle = ui.get_screen() == IDLE && !ui.get_panel();
        let night = !ui.get_preview() && c.system.night_on && in_window(&t.format("%H:%M").to_string(), &c.system.night_from, &c.system.night_to);
        if ui.get_night() != night {
            ui.set_night(night);
            self.db.log(0, if night { "Ночной режим включён" } else { "Ночной режим выключен" });
            if idle { if night { self.idle_pause() } else { self.idle_resume() } }
        }
        // Подсказка по очереди на русском, узбекском и английском
        let (since, k) = self.lang_turn.get();
        let base = c.display.lang;
        let lang = if c.idle.multilang { (base + k) % 3 } else { base };
        if idle && c.idle.multilang && since.elapsed() >= Duration::from_secs(6) {
            ui.set_idle_fade(false);
            self.lang_turn.set((Instant::now(), (k + 1) % 3));
            Timer::single_shot(Duration::from_millis(330), || APP.with(|a| { if let Some(a) = a.get() { a.idle_texts(); a.w().global::<Ui>().set_idle_fade(true) } }));
        } else if ui.get_idle_fade() {
            let st: SharedString = if ui.get_warn_offline() { tr::offline_short(lang) } else { tr::ready(lang) }.into();
            if ui.get_status_text() != st { ui.set_status_text(st) }
        }
        if t.timestamp() % 5 == 0 { self.publish_status() }
        self.auto_update();
    }

    fn idle_texts(&self) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let c = ui.get_cfg();
        let l = if c.idle.multilang { (c.display.lang + self.lang_turn.get().1) % 3 } else { c.display.lang };
        ui.set_idle_title(tr::idle_title(l).into());
        ui.set_idle_sub(tr::idle_sub(l).into());
        ui.set_status_text(if ui.get_warn_offline() { tr::offline_short(l) } else { tr::ready(l) }.into());
    }

    /// Снимок состояния для сетевого мониторинга (без цен, паролей и адресов).
    fn publish_status(&self) {
        let st = self.st.borrow();
        if !st.s.cfg.system.status_on { return }
        let (total, found, missing, errors, avg) = self.db.day_stats();
        let j = serde_json::json!({
            "app": "Smart Price Display", "version": env!("CARGO_PKG_VERSION"),
            "uptime_s": self.started.elapsed().as_secs(), "server_online": st.online,
            "configured": st.client.url().is_ok(), "screen": self.w().global::<Ui>().get_screen(),
            "scans_today": total, "found_today": found, "not_found_today": missing, "errors_today": errors, "avg_response_ms": avg,
            "time": chrono::Local::now().to_rfc3339(),
        });
        *crate::monitor::SNAPSHOT.lock().unwrap() = j.to_string();
    }

    // ───────────── Такт 100 мс ─────────────

    fn tick(self: &Rc<Self>) {
        let now = Instant::now();
        let win = self.w();
        let ui = win.global::<Ui>();
        if now - self.beat.get() > Duration::from_secs(3) {
            self.beat.set(now);
            platform::heartbeat();
            if let Some(m) = self.marker.take() { let _ = std::fs::remove_file(m); }
        }

        let t = chrono::Local::now();
        let clock: SharedString = t.format("%H:%M").to_string().into();
        if ui.get_clock() != clock { ui.set_clock(clock); ui.set_date(t.format("%d.%m.%Y").to_string().into()) }
        if now - self.slow.get() >= Duration::from_secs(1) {
            self.slow.set(now);
            self.each_second(&t);
        }
        if ui.get_screen() == IDLE {
            if now - self.pulse.get() > Duration::from_secs(5) { self.pulse.set(now); ui.set_pulse(!ui.get_pulse()) }
            let due = { let i = self.idle.borrow(); (!i.paused && i.until.is_some_and(|u| now >= u)).then_some(i.pos + 1) };
            if let Some(p) = due { self.idle_play(p) }
        }

        let (hide, total) = { let st = self.st.borrow(); (st.hide_at, st.total) };
        if let Some(h) = hide {
            if now >= h {
                // Не прерываем речь на полуслове, но не дольше 60 секунд сверх времени показа.
                let wait = self.view().timer.wait_speech && self.speak_wait.get() && self.speech.busy() && now - h < Duration::from_secs(60);
                if !wait { self.speak_wait.set(false); self.show_idle() }
            } else if ui.get_cfg().display.show_timer {
                ui.set_progress((h - now).as_secs_f32() / total.as_secs_f32().max(0.1));
            }
        }

        let (toast, lock) = {
            let st = self.st.borrow();
            let m = st.s.cfg.system.autolock_min;
            (st.toast_until.is_some_and(|t| now >= t), m > 0 && ui.get_panel() && !self.dialog.get() && !st.s.admin_hash.is_empty() && now - st.activity > Duration::from_secs(m as u64 * 60))
        };
        if toast { self.st.borrow_mut().toast_until = None; ui.set_toast("".into()) }
        if lock { self.db.log(0, "Панель закрыта по бездействию"); self.close_panel() }
        if ui.get_panel() && ui.get_page() == 7 {
            let e: SharedString = self.speech.error.lock().unwrap().as_str().into();
            if ui.get_tts_error() != e { ui.set_tts_error(e) }
        }
    }

    fn toast(&self, kind: i32, t: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        ui.set_toast_kind(kind);
        ui.set_toast(t.into());
        self.st.borrow_mut().toast_until = Some(Instant::now() + Duration::from_secs(if kind == 2 { 6 } else { 3 }));
    }

    // ───────────── Доступ администратора ─────────────

    /// Действие, требующее пароля, если он задан и панель ещё не открыта.
    fn guarded(self: &Rc<Self>, act: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        if ui.get_login() { return }
        let free = matches!(act, "lock" | "restart") || ui.get_panel() || self.st.borrow().s.admin_hash.is_empty();
        if free { return self.act(act, "") }
        self.st.borrow_mut().pending = act.into();
        ui.set_login_error("".into());
        ui.set_login(true);
        self.update_keys_on();
    }

    fn login(self: &Rc<Self>, p: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        if let Some(t) = self.st.borrow().locked_until.filter(|t| *t > Instant::now()) {
            ui.set_login_error(format!("Слишком много попыток. Подождите {} с", (t - Instant::now()).as_secs() + 1).into());
            return;
        }
        let hash = self.st.borrow().s.admin_hash.clone();
        if settings::verify_password(p, &hash) {
            let act = { let mut st = self.st.borrow_mut(); st.tries = 0; std::mem::take(&mut st.pending) };
            ui.set_login(false);
            self.act(&act, "");
        } else {
            let mut st = self.st.borrow_mut();
            st.tries += 1;
            let blocked = st.tries >= 5;
            if blocked { st.tries = 0; st.locked_until = Some(Instant::now() + Duration::from_secs(30)); }
            drop(st);
            ui.set_login_error(if blocked { "Слишком много попыток. Подождите 30 с" } else { "Неверный пароль" }.into());
            self.db.log(1, "Неверный пароль администратора");
        }
        self.update_keys_on();
    }

    fn open_panel(self: &Rc<Self>, page: i32) {
        let win = self.w();
        let ui = win.global::<Ui>();
        if ui.get_screen() != IDLE { self.show_idle() }
        self.speech.stop();
        self.idle_pause();
        self.st.borrow_mut().activity = Instant::now();
        if !ui.get_panel() {
            self.revert();
            ui.set_test_result("".into());
            ui.set_test_state(0);
            ui.set_test_prices(model(vec![]));
            let names = ["Адрес", "Сеть", "HTTP-сервис 1С", "Авторизация", "Данные о товаре"];
            ui.set_diag(model(names.iter().map(|n| Diag { name: (*n).into(), detail: "—".into(), state: 0 }).collect()));
        }
        // Нефритовый акцент элементов управления вместо системного цвета Windows.
        i_slint_core::window::WindowInner::from_pub(win.window()).context().set_accent_color(Color::from_rgb_u8(0, 0xa8, 0x6b));
        ui.set_page(page);
        ui.set_panel(true);
        self.refresh_page(page);
        self.update_keys_on();
    }
    fn close_panel(self: &Rc<Self>) {
        let win = self.w();
        let ui = win.global::<Ui>();
        if ui.get_preview() { self.preview_end() }
        self.speech.stop();
        ui.set_panel(false);
        ui.set_login(false);
        self.revert();
        self.update_keys_on();
        self.idle_resume();
        win.invoke_focus_stage();
    }
    /// Черновик ← действующие настройки.
    fn revert(&self) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let mut st = self.st.borrow_mut();
        st.media = st.s.media.clone();
        st.logo = st.s.logo.clone();
        let s = st.s.clone();
        drop(st);
        ui.set_d(s.cfg.clone());
        ui.set_saved(s.cfg.clone());
        ui.set_srv_password("".into());
        ui.set_srv_password_set(!s.server_secret.is_empty());
        ui.set_known_prices(model(s.known_prices.iter().map(SharedString::from).collect()));
        self.load_logo(&s.logo);
        self.sync_media();
        self.sync_voices();
    }
    fn sync_media(&self) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let st = self.st.borrow();
        ui.set_media(model(st.media.iter().map(|m| MediaItem { path: file_name(&m.path).into(), ..m.clone() }).collect()));
        ui.set_media_dirty(st.media != st.s.media || st.logo != st.s.logo);
    }
    fn sync_voices(&self) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let v = self.speech.voices.lock().unwrap().clone();
        let mut names = vec![SharedString::from("Автоматически по языку")];
        names.extend(v.iter().map(|v| SharedString::from(format!("{}{}", v.name, match v.lang { 0 => " (рус)", 1 => " (узб)", 2 => " (англ)", _ => "" }))));
        ui.set_voices(model(names));
        let id = ui.get_d().audio.voice;
        ui.set_voice_index(v.iter().position(|v| v.id == id.as_str()).map_or(0, |i| i as i32 + 1));
    }

    fn refresh_page(&self, page: i32) {
        let win = self.w();
        let ui = win.global::<Ui>();
        match page {
            0 => {
                let st = self.st.borrow();
                let c = &st.s.cfg;
                let url = st.client.url().map(|u| u.to_string());
                let mut v = vec![
                    row("Сервер", url.as_ref().map(String::clone).unwrap_or_else(|e| e.admin_text()), url.is_err()),
                    row("Связь", match st.online { Some(true) => "есть", Some(false) => "нет", None => "проверяется…" }, st.online == Some(false)),
                    row("Главная цена", match c.price.mode { 1 => format!("категория «{}»", c.price.category), 2 => format!("магазин {}", c.price.store), _ => "первая от сервера".into() }, false),
                ];
                if let Some(m) = scanner_now() { v.extend(m.status().into_iter().map(|(a, b)| { let bad = b.contains("нет связи") || b.contains("потеряна") || b.contains("занят"); row(format!("Сканер: {a}"), b, bad) })) }
                let voices = self.speech.voices.lock().unwrap().clone();
                let voice = crate::audio::speech::pick(&voices, &c.audio.voice, c.audio.lang).map(|v| v.name.clone());
                v.push(row("Голос", if !c.audio.on { "озвучивание выключено".to_string() } else { voice.clone().unwrap_or("нет голоса для выбранного языка".into()) }, c.audio.on && voice.is_none()));
                v.push(row("Автозапуск", if platform::autostart() { "включён" } else { "выключен" }, false));
                let up = self.started.elapsed().as_secs();
                v.push(row("Работает без перерыва", format!("{} ч {} мин", up / 3600, up / 60 % 60), false));
                let sz = win.window().size();
                v.push(row("Экран", format!("{}×{}, {}", sz.width, sz.height, if self.software { "программная отрисовка" } else { "видеокарта" }), false));
                ui.set_status(model(v));
                drop(st);
                let (total, found, missing, errors, avg) = self.db.day_stats();
                let pct = if found + missing > 0 { format!("{}%", found * 100 / (found + missing)) } else { "—".into() };
                ui.set_kpis(model(vec![
                    row("Сканирований сегодня", total.to_string(), false),
                    row("Найдено в базе", pct, false),
                    row("Нет в базе", missing.to_string(), false),
                    row("Средний ответ сервера", if avg > 0 { format!("{avg} мс") } else { "—".into() }, false),
                    row("Ошибки связи", errors.to_string(), errors > 0),
                ]));
                let h = self.db.hours();
                ui.set_hours_max(h.iter().copied().max().unwrap_or(1).max(1));
                ui.set_hours(model(h));
                ui.set_recent(model(self.db.recent_scans(7).into_iter().map(|(t, c, r)| row(format!("{}  {c}", hm(t)), r, false)).collect()));
                ui.set_missing(model(self.db.missing(30, 8).into_iter().map(|(c, n, t)| row(c, format!("{n} раз, последний {}", when(t)), false)).collect()));
            }
            3 => ui.set_ports(model(scanner::serial::list().into_iter().map(|(a, b)| row(a, b, false)).collect())),
            7 => self.sync_voices(),
            11 => ui.set_logs(model(self.db.recent(200).into_iter().map(|(t, level, text)| LogRow { time: when(t).into(), level, text: text.into() }).collect())),
            12 => {
                ui.set_autostart(platform::autostart());
                ui.set_profiles(model(settings::profiles(&self.dir).into_iter().map(SharedString::from).collect()));
                let mut m: Vec<SharedString> = platform::monitors().iter().enumerate().map(|(i, m)| format!("{}: {}×{}{}", i + 1, m.w, m.h, if m.primary { " (основной)" } else { "" }).into()).collect();
                if m.is_empty() { m.push("Основной".into()) }
                ui.set_monitors(model(m));
            }
            _ => {}
        }
    }

    fn save_draft(self: &Rc<Self>) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let d = ui.get_d();
        let keys = [("Открыть настройки", &d.hotkeys.settings), ("Заблокировать настройки", &d.hotkeys.lock), ("Полноэкранный режим", &d.hotkeys.fullscreen),
            ("Тест сканера", &d.hotkeys.test), ("Перезапустить интерфейс", &d.hotkeys.restart), ("Выход", &d.hotkeys.quit)];
        let mut seen: Vec<(bool, bool, bool, u16)> = vec![];
        for (n, k) in keys {
            match platform::parse_hotkey(k) {
                Some(h) if !seen.contains(&h) => seen.push(h),
                Some(_) => return self.toast(2, &format!("Горячая клавиша «{n}» повторяется")),
                None => return self.toast(2, &format!("Неверная горячая клавиша «{n}»: {k}")),
            }
        }
        if d.price.mode == 1 && d.price.category.trim().is_empty() { return self.toast(2, "Укажите категорию цены в разделе «Цены»") }
        if d.price.mode == 2 && price::store_number(&d.price.store).is_none() && !d.price.store.trim().chars().all(|c| c.is_ascii_digit()) | d.price.store.trim().is_empty() {
            return self.toast(2, "Укажите магазин в разделе «Цены», например F-12");
        }
        if !d.server.server.trim().is_empty() {
            if let Err(e) = crate::api::client::build_url(&d.server) { return self.toast(2, &e.admin_text()) }
        }
        let old = self.st.borrow().s.clone();
        {
            let mut st = self.st.borrow_mut();
            st.s.cfg = d;
            st.s.media = st.media.clone();
            st.s.logo = st.logo.clone();
            let p = ui.get_srv_password();
            if !p.is_empty() { st.s.set_server_password(&p) }
            st.s.sanitize();
        }
        self.save_file();
        self.apply(Some(old));
        self.revert();
        self.clean_media();
        self.db.log(0, "Настройки изменены");
        self.toast(0, "Настройки сохранены");
    }

    /// Удаляет из папки программы файлы, на которые больше никто не ссылается.
    fn clean_media(&self) {
        let st = self.st.borrow();
        let mut used: String = st.s.export_json();
        for p in settings::profiles(&self.dir) { used += &std::fs::read_to_string(self.dir.join("profiles").join(p + ".json")).unwrap_or_default(); }
        for e in std::fs::read_dir(self.dir.join("media")).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if !used.contains(&n) { let _ = std::fs::remove_file(e.path()); }
        }
    }

    fn preview(self: &Rc<Self>, kind: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let mut c = ui.get_d();
        c.timer.auto_return = true;
        c.timer.show_s = c.timer.show_s.clamp(4, 15);
        ui.set_cfg(c.clone());
        ui.set_preview(true);
        if kind == "idle" {
            self.st.borrow_mut().preview_idle = true;
            let list = if c.idle.mode == 1 { self.st.borrow().media.clone() } else { vec![] };
            self.idle_reset(list);
            self.idle_resume();
            self.toast(0, "Предпросмотр. Нажмите на экран, чтобы вернуться");
        } else {
            let mut prices = vec![ProductPrice { price_name: "Главная".into(), price: 15990.0 }, ProductPrice { price_name: "Оптовая".into(), price: 14500.0 }, ProductPrice { price_name: "F12".into(), price: 16200.0 }];
            if c.price.mode == 1 { prices[0].price_name = c.price.category.to_string() }
            if c.price.mode == 2 { prices.swap(0, 2); c.price.mode = 0 }
            let p = Product { name: "Молоко пастеризованное 3.2% 1л".into(), code: Some("1234".into()), prices, barcodes: vec![],
                remains: vec![crate::api::models::ProductRemain { location: "Магазин F-12".into(), quantity: 24.0 }, crate::api::models::ProductRemain { location: "Магазин F-3".into(), quantity: 7.0 }] };
            self.show_product(&p, "4780001234567", None, None, &c, true);
        }
    }
    fn preview_end(self: &Rc<Self>) {
        let win = self.w();
        let ui = win.global::<Ui>();
        if !ui.get_preview() { return }
        ui.set_preview(false);
        let s = self.st.borrow().s.clone();
        ui.set_cfg(s.cfg.clone());
        self.speech.stop();
        if ui.get_screen() != IDLE { self.st.borrow_mut().hide_at = None; self.set_screen(IDLE) }
        let was_idle = std::mem::take(&mut self.st.borrow_mut().preview_idle);
        self.idle_pause();
        if was_idle { self.idle_reset(if s.cfg.idle.mode == 1 { s.media } else { vec![] }); self.idle_pause() }
    }

    // ───────────── Команды панели ─────────────

    fn act(self: &Rc<Self>, cmd: &str, arg: &str) {
        let win = self.w();
        let ui = win.global::<Ui>();
        self.st.borrow_mut().activity = Instant::now();
        let index = || arg.parse::<usize>().unwrap_or(0);
        match cmd {
            "settings" => self.open_panel(if ui.get_panel() { ui.get_page() } else { 0 }),
            "scan-test" => self.open_panel(3),
            "lock" | "close" => if ui.get_panel() { self.close_panel() },
            "fullscreen" => {
                let v = !win.window().is_fullscreen();
                win.window().set_fullscreen(v);
            }
            "restart" => { self.db.log(0, "Перезапуск интерфейса"); quit(if cfg!(windows) { EXIT_RESTART } else { EXIT_QUIT }) }
            "quit" => { self.db.log(0, "Выход из программы"); quit(EXIT_QUIT) }
            "login" => self.login(arg),
            "login-cancel" => { ui.set_login(false); self.update_keys_on(); win.invoke_focus_stage() }
            "page" => { self.refresh_page(arg.parse().unwrap_or(0)); self.update_keys_on() }
            "refresh" => self.refresh_page(0),
            "save" => self.save_draft(),
            "revert" => self.revert(),
            "toast-err" => self.toast(2, arg),
            "test" => self.test_server(arg.trim().to_string()),
            "ports" => self.refresh_page(3),
            "add-port" => {
                let mut d = ui.get_d();
                let mut v: Vec<String> = d.scanner.serial_ports.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                if !v.iter().any(|p| p == arg) { v.push(arg.into()) }
                d.scanner.serial_ports = v.join(", ").into();
                ui.set_d(d);
            }
            "theme" => { let mut d = ui.get_d(); theme(&mut d.display, arg); ui.set_d(d) }
            "preview" => self.preview(arg),
            "preview-end" => self.preview_end(),
            "photo-dir" => self.dialog(|d| d.pick_folder().map(|p| vec![p]), |a, v| {
                let win = a.w();
                let ui = win.global::<Ui>();
                let mut d = ui.get_d();
                d.display.photo_dir = v[0].display().to_string().into();
                ui.set_d(d);
            }),
            "logo" => self.dialog(|d| d.add_filter("Изображения", &["png", "jpg", "jpeg", "webp"]).pick_file().map(|p| vec![p]), |a, v| a.import_media(v, true)),
            "logo-clear" => { self.st.borrow_mut().logo.clear(); self.load_logo(""); self.sync_media() }
            "media-add" => self.dialog(|d| d.add_filter("Фото и видео", &["png", "jpg", "jpeg", "webp", "mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm"]).pick_files(), |a, v| a.import_media(v, false)),
            "media-toggle" => { if let Some(m) = self.st.borrow_mut().media.get_mut(index()) { m.on = !m.on } self.sync_media() }
            "media-del" => { let i = index(); { let mut st = self.st.borrow_mut(); if i < st.media.len() { st.media.remove(i); } } self.sync_media() }
            "media-up" | "media-down" => {
                let (i, j) = if cmd == "media-up" { (index().wrapping_sub(1), index()) } else { (index(), index() + 1) };
                { let mut st = self.st.borrow_mut(); if i < st.media.len() && j < st.media.len() { st.media.swap(i, j) } }
                self.sync_media()
            }
            "media-sec" => if let Some((i, v)) = arg.split_once(':') {
                if let (Ok(i), Ok(v)) = (i.parse::<usize>(), v.parse::<i32>()) {
                    // Список не перестраиваем: поле сейчас редактируется.
                    let mut st = self.st.borrow_mut();
                    if let Some(m) = st.media.get_mut(i) { m.seconds = v.clamp(0, 3600) }
                    ui.set_media_dirty(st.media != st.s.media || st.logo != st.s.logo);
                }
            },
            "voice" => {
                let i = ui.get_voice_index();
                let id = self.speech.voices.lock().unwrap().get((i - 1).max(0) as usize).filter(|_| i > 0).map(|v| v.id.clone()).unwrap_or_default();
                let mut d = ui.get_d();
                d.audio.voice = id.into();
                ui.set_d(d);
            }
            "voices" => { self.speech.refresh(); Timer::single_shot(Duration::from_millis(700), || APP.with(|a| { if let Some(a) = a.get() { a.sync_voices() } })) }
            "say" => {
                let d = ui.get_d();
                let a = &d.audio;
                let n = match a.lang { 1 => "Sut 1 litr", 2 => "Milk 1 liter", _ => "Молоко 3.2% 1л" };
                self.say(vec![format!("{}.", text::name(n, a.lang, a.expand)), format!("{} — {}.", text::price_intro(a.lang), text::price(15990.0, &d.price.currency, a.lang))], a);
            }
            "say-stop" => self.speech.stop(),
            "admin" => {
                if arg.chars().count() < 4 { return self.toast(2, "Пароль короче 4 символов") }
                self.st.borrow_mut().s.admin_hash = settings::hash_password(arg);
                self.save_file();
                ui.set_has_admin(true);
                self.db.log(0, "Пароль администратора изменён");
                self.toast(0, "Пароль администратора установлен");
            }
            "admin-clear" => { self.st.borrow_mut().s.admin_hash.clear(); self.save_file(); ui.set_has_admin(false); self.db.log(1, "Пароль администратора убран"); self.toast(0, "Пароль убран") }
            "autostart" => {
                if let Err(e) = platform::set_autostart(arg == "1") { self.toast(2, &format!("Автозапуск не изменён: {e}")) }
                ui.set_autostart(platform::autostart());
            }
            "logs" => self.refresh_page(11),
            "logs-clear" => { self.db.clear_logs(); self.refresh_page(11) }
            "logs-save" => self.dialog(|d| d.set_file_name("SmartPriceDisplay-журнал.txt").save_file().map(|p| vec![p]), |a, v| {
                let t: String = a.db.recent(20000).into_iter().map(|(t, l, s)| format!("{}  {}  {s}\r\n", when(t), ["СВЕДЕНИЯ", "ВНИМАНИЕ", "ОШИБКА", "СКАНЕР"][l.clamp(0, 3) as usize])).collect();
                a.written(std::fs::write(&v[0], format!("\u{feff}{t}")));
            }),
            "export" => self.dialog(|d| d.set_file_name("SmartPriceDisplay-настройки.json").save_file().map(|p| vec![p]), |a, v| {
                let j = a.draft().export_json();
                a.written(std::fs::write(&v[0], j));
            }),
            "import" => self.dialog(|d| d.add_filter("Настройки", &["json"]).pick_file().map(|p| vec![p]), |a, v| a.load_draft(std::fs::read_to_string(&v[0]).map_err(|e| e.to_string()))),
            "profile-save" => {
                let n = settings::safe_name(arg);
                if n.is_empty() { return self.toast(2, "Недопустимое название профиля") }
                let d = self.dir.join("profiles");
                let _ = std::fs::create_dir_all(&d);
                self.written(std::fs::write(d.join(n + ".json"), self.draft().export_json()));
                self.refresh_page(12);
            }
            "profile-load" => self.load_draft(std::fs::read_to_string(self.dir.join("profiles").join(settings::safe_name(arg) + ".json")).map_err(|e| e.to_string())),
            "profile-del" => { let _ = std::fs::remove_file(self.dir.join("profiles").join(settings::safe_name(arg) + ".json")); self.refresh_page(12) }
            "reset" => {
                // Подключение к серверу при сбросе сохраняем — иначе терминал перестанет работать.
                let mut s = Settings::default();
                s.cfg.server = ui.get_d().server;
                self.set_draft(s);
                self.toast(0, "Стандартные настройки в черновике. Нажмите «Сохранить»");
            }
            "missing-csv" => self.dialog(|d| d.set_file_name("Нет в базе.csv").save_file().map(|p| vec![p]), |a, v| {
                // CSV для Excel: BOM, разделитель «;»
                let mut t = String::from("\u{feff}Штрихкод;Сканирований;Последний раз\r\n");
                for (c, n, ts) in a.db.missing(90, 100_000) { t += &format!("\"{}\";{n};{}\r\n", c.replace('"', "\"\""), when(ts)) }
                a.written(std::fs::write(&v[0], t));
            }),
            "cache-clear" => { self.db.clear_cache(); self.toast(0, "Сохранённые цены очищены") }
            "update" => self.check_update(true),
            "update-install" => self.install_update(),
            _ => {}
        }
    }

    fn written(&self, r: std::io::Result<()>) {
        match r { Ok(_) => self.toast(0, "Сохранено"), Err(e) => self.toast(2, &format!("Не удалось сохранить: {e}")) }
    }
    fn draft(&self) -> Settings {
        let st = self.st.borrow();
        let mut s = st.s.clone();
        s.cfg = self.w().global::<Ui>().get_d();
        s.media = st.media.clone();
        s.logo = st.logo.clone();
        s
    }
    fn set_draft(&self, s: Settings) {
        self.w().global::<Ui>().set_d(s.cfg.clone());
        self.load_logo(&s.logo);
        { let mut st = self.st.borrow_mut(); st.media = s.media; st.logo = s.logo; }
        self.sync_media();
        self.sync_voices();
    }
    fn load_draft(&self, r: Result<String, String>) {
        let cur = self.draft();
        match r.and_then(|t| cur.import_json(&t)) {
            Ok(s) => { self.set_draft(s); self.toast(0, "Загружено в черновик. Нажмите «Сохранить»") }
            Err(e) => self.toast(2, &format!("Файл не подходит: {e}")),
        }
    }

    /// Диалог выбора файла в отдельном потоке: главный поток не блокируется, сторож не считает программу зависшей.
    fn dialog(self: &Rc<Self>, f: impl FnOnce(rfd::FileDialog) -> Option<Vec<PathBuf>> + Send + 'static, done: impl FnOnce(&Rc<App>, Vec<PathBuf>) + Send + 'static) {
        if self.dialog.replace(true) { return }
        std::thread::spawn(move || {
            let r = f(rfd::FileDialog::new());
            on_ui(move |a| {
                a.dialog.set(false);
                a.st.borrow_mut().activity = Instant::now();
                if let Some(v) = r.filter(|v| !v.is_empty()) { done(a, v) }
            });
        });
    }

    /// Копирует материалы в папку программы: флешку после этого можно вынуть.
    fn import_media(self: &Rc<Self>, files: Vec<PathBuf>, logo: bool) {
        self.toast(0, "Копирую файлы…");
        let dir = self.dir.join("media");
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let stamp = chrono::Local::now().format("%y%m%d%H%M%S").to_string();
            let mut ok = vec![];
            let mut err = String::new();
            for (n, f) in files.iter().enumerate() {
                let to = dir.join(format!("{stamp}-{n}-{}", f.file_name().unwrap_or_default().to_string_lossy()));
                match std::fs::copy(f, &to) { Ok(_) => ok.push(to), Err(e) => err = format!("{}: {e}", file_name(&f.to_string_lossy())) }
            }
            on_ui(move |a| {
                {
                    let mut st = a.st.borrow_mut();
                    for f in ok {
                        let p = f.display().to_string();
                        if logo { st.logo = p } else { st.media.push(MediaItem { video: img::is_video(&f), path: p.into(), on: true, seconds: 0 }) }
                    }
                }
                if logo { let l = a.st.borrow().logo.clone(); a.load_logo(&l) }
                else {
                    let win = a.w();
                    let ui = win.global::<Ui>();
                    let mut d = ui.get_d();
                    if d.idle.mode == 0 { d.idle.mode = 1; ui.set_d(d) }
                }
                a.sync_media();
                if err.is_empty() { a.toast(0, "Файлы добавлены. Нажмите «Сохранить»") } else { a.toast(2, &format!("Не скопировано: {err}")) }
            });
        });
    }

    fn test_server(self: &Rc<Self>, sample: String) {
        let win = self.w();
        let ui = win.global::<Ui>();
        let d = ui.get_d();
        let pw = if ui.get_srv_password().is_empty() { self.st.borrow().s.server_password() } else { ui.get_srv_password().to_string() };
        let client = { let _g = self.rt.enter(); Client::new(&d.server, pw) };
        ui.set_test_state(1);
        ui.set_test_prices(model(vec![]));
        self.rt.spawn(async move {
            let p = client.diagnose(&sample, |steps| on_ui(move |a| {
                let d: Vec<Diag> = steps.into_iter().map(|(n, st, t)| Diag { name: n.into(), state: st, detail: (if st == 0 { "—".to_string() } else if st == 1 { "проверяю…".to_string() } else { t }).into() }).collect();
                a.w().global::<Ui>().set_diag(model(d));
            })).await;
            on_ui(move |a| {
                let win = a.w();
                let ui = win.global::<Ui>();
                let diag: Vec<Diag> = ui.get_diag().iter().collect();
                let fail = diag.iter().find(|x| x.state == 4);
                ui.set_test_state(if fail.is_some() { 3 } else { 2 });
                a.db.log(if fail.is_some() { 2 } else { 0 }, &match fail { Some(f) => format!("Диагностика: {} — {}", f.name, f.detail), None => "Диагностика: соединение с 1С работает".into() });
                if let Some(p) = p {
                    a.remember_prices(&p);
                    let c = ui.get_d().price;
                    let rows: Vec<Row> = p.prices.iter().map(|x| row(if x.price_name.is_empty() { "(без названия)" } else { &x.price_name }, format!("{} {}", price::format_price(x.price, c.decimals), c.currency), false)).collect();
                    ui.set_test_prices(model(rows));
                }
            });
        });
    }

    /// Проверка обновления на GitHub. manual — по кнопке: результат показывается в панели.
    fn check_update(self: &Rc<Self>, manual: bool) {
        if self.upd.borrow().busy { return }
        self.upd.borrow_mut().busy = true;
        self.upd.borrow_mut().checked = Some(Instant::now());
        let win = self.w();
        let ui = win.global::<Ui>();
        if manual { ui.set_update_state(1); ui.set_update_result("Проверяю GitHub…".into()); }
        let url = self.cfg().system.update_url.to_string();
        self.rt.spawn(async move {
            let r = crate::update::check(&url).await;
            on_ui(move |a| {
                a.upd.borrow_mut().busy = false;
                let win = a.w();
                let ui = win.global::<Ui>();
                match r {
                    Ok(Some(i)) => {
                        if a.upd.borrow().info.as_ref().map(|x| &x.version) != Some(&i.version) {
                            a.db.log(0, &format!("Доступно обновление {}", i.version));
                        }
                        ui.set_update_state(2);
                        ui.set_update_version(i.version.clone().into());
                        ui.set_update_notes(i.notes.clone().into());
                        ui.set_update_result(format!("Доступна версия {} (установлена {}).", i.version, env!("CARGO_PKG_VERSION")).into());
                        a.upd.borrow_mut().info = Some(i);
                    }
                    Ok(None) => {
                        a.upd.borrow_mut().info = None;
                        ui.set_update_state(0);
                        ui.set_update_result(format!("Установлена последняя версия {}.", env!("CARGO_PKG_VERSION")).into());
                    }
                    Err(e) => {
                        if manual { ui.set_update_state(5); ui.set_update_result(format!("Не удалось проверить: {e}").into()); }
                        a.db.log(1, &format!("Проверка обновлений: {e}"));
                    }
                }
            });
        });
    }

    /// Скачивание, проверка SHA-256 и установка. Терминал перезапускается сам.
    fn install_update(self: &Rc<Self>) {
        let Some(info) = self.upd.borrow().info.clone() else { return };
        if self.upd.borrow().busy { return }
        self.upd.borrow_mut().busy = true;
        let win = self.w();
        let ui = win.global::<Ui>();
        ui.set_update_state(3);
        ui.set_update_progress(0.0);
        ui.set_update_result(format!("Скачиваю версию {}…", info.version).into());
        self.db.log(0, &format!("Скачивание обновления {}", info.version));
        let dir = self.dir.join("updates");
        self.rt.spawn(async move {
            let r = crate::update::download(&info, &dir, |p| on_ui(move |a| a.w().global::<Ui>().set_update_progress(p))).await;
            on_ui(move |a| {
                a.upd.borrow_mut().busy = false;
                let win = a.w();
                let ui = win.global::<Ui>();
                let file = match r {
                    Ok(f) => f,
                    Err(e) => {
                        ui.set_update_state(5);
                        ui.set_update_result(format!("Обновление не установлено: {e}").into());
                        a.db.log(2, &format!("Обновление {}: {e}", info.version));
                        a.upd.borrow_mut().failed = Some(Instant::now());
                        return;
                    }
                };
                ui.set_update_state(4);
                ui.set_update_result("Устанавливаю, программа перезапустится…".into());
                a.db.log(0, &format!("Установка обновления {}", info.version));
                let res = if crate::update::portable() {
                    crate::update::swap_portable(&file).map(|_| platform::EXIT_UPDATED)
                } else {
                    std::process::Command::new(&file).args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"]).spawn()
                        .map(|_| platform::EXIT_INSTALLER).map_err(|e| format!("установщик не запустился: {e}"))
                };
                match res {
                    Ok(code) => { a.st.borrow().s.save(&a.file()).ok(); quit(if cfg!(windows) { code } else { EXIT_QUIT }) }
                    Err(e) => {
                        ui.set_update_state(5);
                        ui.set_update_result(format!("Обновление не установлено: {e}").into());
                        a.db.log(2, &format!("Обновление {}: {e}", info.version));
                        a.upd.borrow_mut().failed = Some(Instant::now());
                    }
                }
            });
        });
    }

    /// Раз в секунду: автоматическая проверка и установка, когда терминал свободен.
    fn auto_update(self: &Rc<Self>) {
        let c = self.cfg().system;
        if !c.update_auto { return }
        let (checked, has, failed, busy) = { let u = self.upd.borrow(); (u.checked, u.info.is_some(), u.failed, u.busy) };
        if busy { return }
        let due = match checked { None => self.started.elapsed() > Duration::from_secs(90), Some(t) => t.elapsed() > Duration::from_secs(6 * 3600) };
        if due { return self.check_update(false) }
        let win = self.w();
        let ui = win.global::<Ui>();
        let free = ui.get_screen() == IDLE && !ui.get_panel() && !ui.get_login() && self.st.borrow().activity.elapsed() > Duration::from_secs(180);
        let retry_ok = failed.is_none_or(|t| t.elapsed() > Duration::from_secs(3600));
        if has && c.update_install && free && retry_ok { self.install_update() }
    }
}

fn when(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0).map(|t| t.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M:%S").to_string()).unwrap_or_default()
}

fn hm(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default()
}

/// Попадает ли время ЧЧ:ММ в интервал; интервал может переходить через полночь.
pub fn in_window(now: &str, from: &str, to: &str) -> bool {
    let m = |s: &str| -> Option<u32> { let (h, m) = s.trim().split_once(':')?; let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?); (h < 24 && m < 60).then_some(h * 60 + m) };
    let (Some(n), Some(a), Some(b)) = (m(now), m(from), m(to)) else { return false };
    if a <= b { a <= n && n < b } else { n >= a || n < b }
}

pub fn parse_color(s: &str) -> Option<Color> {
    let h = s.trim().trim_start_matches('#');
    if !h.is_ascii() { return None }
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(Color::from_argb_encoded(0xff00_0000 | v)),
        8 => Some(Color::from_argb_encoded(v >> 8 | (v & 0xff) << 24)),
        _ => None,
    }
}

fn theme(d: &mut DisplayCfg, k: &str) {
    let c = |v: u32| Color::from_argb_encoded(v);
    // фон1, фон2, стекло, название, цена, второстепенный, акцент
    let (bg1, bg2, card, name, price, info, accent) = match k {
        "graphite" => (0xff0d1311, 0xff17211d, 0x24ffffff, 0xffeef5f2, 0xff3ddc97, 0xff93a7a0, 0xff2ec98a),
        "mint" => (0xfff7fcfa, 0xffdff3ea, 0xa6ffffff, 0xff0b2a21, 0xff007a52, 0xff4f6b61, 0xff35c792),
        "jade-dark" => (0xff051a13, 0xff0b3426, 0x26ffffff, 0xfff2fbf7, 0xff5ef0b0, 0xff9fc4b6, 0xff1fbf85),
        "white" => (0xffffffff, 0xfff6f8f7, 0xe6ffffff, 0xff111a17, 0xff00845a, 0xff5d6f68, 0xff00a86b),
        "contrast" => (0xffffffff, 0xffffffff, 0xffffffff, 0xff000000, 0xff004d33, 0xff1a1a1a, 0xff007a52),
        _ => (0xffffffff, 0xffeef8f3, 0x99ffffff, 0xff0d231c, 0xff00845a, 0xff52685f, 0xff00a86b),
    };
    (d.bg1, d.bg2, d.card, d.name_color, d.price_color, d.info_color, d.accent) = (c(bg1), c(bg2), c(card), c(name), c(price), c(info), c(accent));
    d.dark = matches!(k, "jade-dark" | "graphite");
}

/// Событие клавиатуры из окна — только для разработки вне Windows.
fn dev_event(t: &str, ctrl: bool, alt: bool, shift: bool) -> Option<InputEvent> {
    let ch = t.chars().next()?;
    let vk = match ch {
        '\n' | '\r' => 0x0D, '\t' => 9, '\u{8}' => 8, '\u{1b}' => 0x1B, ' ' => 0x20, '-' => 0xBD, '.' => 0xBE, '/' => 0xBF,
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u16,
        _ => return None,
    };
    Some(InputEvent { device: String::new(), vk, ctrl, alt, shift })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn night_window() {
        assert!(in_window("23:10", "22:00", "08:00") && in_window("07:59", "22:00", "08:00"));
        assert!(!in_window("08:00", "22:00", "08:00") && !in_window("12:00", "22:00", "08:00"));
        assert!(in_window("13:30", "13:00", "14:00") && !in_window("14:00", "13:00", "14:00"));
        assert!(!in_window("10:00", "x", "08:00"));
    }
    #[test]
    fn colors() {
        assert_eq!(parse_color("#ff8000"), Some(Color::from_rgb_u8(255, 128, 0)));
        assert_eq!(parse_color("ffffff1c"), Some(Color::from_argb_u8(0x1c, 255, 255, 255)));
        assert_eq!(parse_color("xyz"), None);
        assert_eq!(parse_color("#fff"), None);
    }
    #[test]
    fn settings_merge() {
        let s = settings::from_json(r#"{"cfg":{"timer":{"show_s":9999},"price":{"category":"Главная","mode":"x"},"unknown":1},"media":[{"path":"a.mp4","video":true,"on":true,"seconds":0}]}"#).unwrap();
        assert_eq!(s.cfg.timer.show_s, 300);
        assert_eq!(s.cfg.price.category, "Главная");
        assert_eq!(s.cfg.price.mode, 0);
        assert!(s.cfg.timer.auto_return);
        assert_eq!(s.media.len(), 1);
        let mut s2 = s.clone();
        s2.set_server_password("тайна");
        s2.admin_hash = settings::hash_password("1234");
        assert!(settings::verify_password("1234", &s2.admin_hash) && !settings::verify_password("1235", &s2.admin_hash));
        let e = s2.export_json();
        assert!(!e.contains(&s2.server_secret) && !e.contains("argon2"));
        assert_eq!(s2.import_json(&e).unwrap().server_password(), "тайна");
    }
    #[test]
    fn save_load_atomic() {
        let f = std::env::temp_dir().join(format!("spd-{}/settings.json", std::process::id()));
        let mut s = Settings::default();
        s.save(&f).unwrap();
        s.cfg.timer.show_s = 33;
        s.save(&f).unwrap();
        assert_eq!(Settings::load(&f).0.cfg.timer.show_s, 33);
        std::fs::write(&f, "{обрыв").unwrap();
        let (r, w) = Settings::load(&f);
        assert!(w.is_some());
        assert_eq!(r.cfg.timer.show_s, 12); // из .bak
    }
}
