//! Сторожевой процесс: перезапускает интерфейс при сбое или зависании, следит за единственным экземпляром.
use crate::platform::{EXIT_INSTALLER, EXIT_QUIT, EXIT_RESTART, EXIT_UPDATED};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;

const HANG_MS: u32 = 60_000;

fn log(text: &str) {
    use std::io::Write;
    let p = crate::settings::data_dir().join("watchdog.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 512 * 1024) { let _ = std::fs::remove_file(&p); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} {text}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

/// Возвращает код завершения сторожа.
pub fn supervise() -> Option<i32> {
    let _ = std::fs::create_dir_all(crate::settings::data_dir());
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\SmartPriceDisplay.Single")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS { return Some(0) }
        let name = format!("Local\\SmartPriceDisplay.HB.{}", std::process::id());
        let ev = CreateEventW(None, false, false, &super::hs(&name)).ok()?;
        let exe = std::env::current_exe().ok()?;
        let mut fails: Vec<Instant> = vec![];
        loop {
            let mut child = match std::process::Command::new(&exe).arg("--run").args(std::env::args().skip(1)).env("SPD_HB", &name).creation_flags(0x0800_0000).spawn() {
                Ok(c) => c,
                Err(e) => { log(&format!("не удалось запустить интерфейс: {e}")); std::thread::sleep(Duration::from_secs(5)); continue }
            };
            let hs = [HANDLE(child.as_raw_handle()), ev];
            loop {
                match WaitForMultipleObjects(&hs, false, HANG_MS) {
                    WAIT_OBJECT_0 => break,
                    WAIT_TIMEOUT => { log("интерфейс не отвечает 60 секунд — принудительный перезапуск"); let _ = child.kill(); break }
                    _ => {}
                }
            }
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            match code {
                EXIT_QUIT | EXIT_INSTALLER => return Some(0),
                EXIT_UPDATED => {
                    log("программа обновлена, запуск новой версии");
                    // Освобождаем «единственный экземпляр» до запуска нового сторожа.
                    let _ = CloseHandle(mutex);
                    let _ = std::process::Command::new(&exe).creation_flags(0x0000_0008).spawn();
                    return Some(0);
                }
                EXIT_RESTART => continue,
                c => {
                    log(&format!("интерфейс завершился аварийно, код {c:#x} — перезапуск"));
                    fails.retain(|t| t.elapsed() < Duration::from_secs(300));
                    fails.push(Instant::now());
                    // Частые сбои: реже пробуем, но не сдаёмся.
                    std::thread::sleep(Duration::from_secs(if fails.len() > 5 { 60 } else { 1 }));
                }
            }
        }
    }
}

/// Сигнал «интерфейс жив» из главного потока.
pub fn heartbeat() {
    static EV: OnceLock<Option<isize>> = OnceLock::new();
    let h = EV.get_or_init(|| {
        let n = std::env::var("SPD_HB").ok()?;
        unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &super::hs(&n)).ok().map(|h| h.0 as isize) }
    });
    if let Some(h) = h { unsafe { let _ = SetEvent(HANDLE(*h as _)); } }
}
