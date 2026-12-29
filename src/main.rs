//! Smart Price Display — терминал проверки цен. Автор: zyrvane. Сделано с помощью Claude AI.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod app;
mod audio;
mod database;
mod media;
mod monitor;
mod update;
mod platform;
mod scanner;
mod settings;
mod strings;
#[allow(clippy::all, unused)]
mod ui {
    slint::include_modules!();
}

use slint::ComponentHandle;

fn crash_hook(dir: std::path::PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        use std::io::Write;
        let p = dir.join("crash.log");
        if std::fs::metadata(&p).is_ok_and(|m| m.len() > 512 * 1024) { let _ = std::fs::remove_file(&p); }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{} v{} {i}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), env!("CARGO_PKG_VERSION"));
        }
        prev(i);
    }));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let dir = settings::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("settings.json");
    if has("--autostart-on") || has("--autostart-off") {
        std::process::exit(platform::set_autostart(has("--autostart-on")).is_err() as i32);
    }
    if has("--reset-admin") {
        let (mut s, _) = settings::Settings::load(&file);
        s.admin_hash.clear();
        std::process::exit(s.save(&file).is_err() as i32);
    }
    if !has("--run") {
        if let Some(code) = platform::supervise() { std::process::exit(code) }
    }
    crash_hook(dir.clone());
    let (s, warn) = settings::Settings::load(&file);

    // Видеокарта без рабочего OpenGL не должна мешать запуску: если прошлая попытка
    // не дожила до первых секунд работы, используем программную отрисовку.
    let marker = dir.join("render.try");
    let software = match s.cfg.system.renderer { 1 => false, 2 => true, _ => marker.exists() };
    let _ = std::fs::write(&marker, "");
    let sel = slint::BackendSelector::new().backend_name("winit".into())
        .renderer_name(if software { "software" } else { "femtovg" }.into()).select();
    let win = sel.and_then(|_| ui::MainWindow::new());
    let win = match win {
        Ok(w) => w,
        Err(e) => { app::fatal(&dir, &format!("окно не создано: {e}")); std::process::exit(20) }
    };
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio");
    let _app = app::App::start(&win, dir.clone(), s, warn, rt.handle().clone(), marker, software);
    if let Err(e) = win.run() {
        app::fatal(&dir, &format!("ошибка интерфейса: {e}"));
        std::process::exit(21);
    }
    std::process::exit(app::exit_code());
}
