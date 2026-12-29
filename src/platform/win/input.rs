//! Raw Input: читает клавиатуры и сканеры по отдельности, НЕ перехватывая ввод других программ.
//! События обрабатываются, только когда активно окно самой программы.
use crate::platform::InputEvent;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static KIOSK: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct State { cb: Option<Box<dyn Fn(InputEvent) + Send>>, names: HashMap<isize, String>, shift: bool, ctrl: bool, alt: bool }
thread_local!(static ST: RefCell<State> = RefCell::default());

/// Блокировка Win, Alt+Tab, Alt+Esc, Ctrl+Esc, пока активна программа. Ctrl+Alt+Del и Win+L
/// контролирует сама Windows — для строгого киоска нужен Assigned Access / Shell Launcher.
pub fn set_kiosk(on: bool) { KIOSK.store(on, Ordering::Relaxed) }

fn active() -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid == std::process::id()
    }
}

unsafe fn register(h: HWND) {
    let d = [RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: h }];
    let _ = RegisterRawInputDevices(&d, size_of::<RAWINPUTDEVICE>() as u32);
}

unsafe fn device_name(h: HANDLE) -> String {
    if h.is_invalid() || h.0.is_null() { return String::new() }
    let mut n = 0u32;
    GetRawInputDeviceInfoW(Some(h), RIDI_DEVICENAME, None, &mut n);
    let mut b = vec![0u16; n as usize + 1];
    let r = GetRawInputDeviceInfoW(Some(h), RIDI_DEVICENAME, Some(b.as_mut_ptr() as _), &mut n);
    if r == u32::MAX { return String::new() }
    let s = String::from_utf16_lossy(&b);
    // \\?\HID#VID_05E0&PID_1200&MI_00#7&…#{guid} → HID#VID_05E0&PID_1200&MI_00
    s.trim_end_matches('\0').trim_start_matches("\\\\?\\").split('#').take(2).collect::<Vec<_>>().join("#")
}

unsafe fn on_raw(l: LPARAM) {
    let mut ri = RAWINPUT::default();
    let mut n = size_of::<RAWINPUT>() as u32;
    if GetRawInputData(HRAWINPUT(l.0 as _), RID_INPUT, Some(&mut ri as *mut _ as _), &mut n, size_of::<RAWINPUTHEADER>() as u32) == u32::MAX { return }
    if ri.header.dwType != RIM_TYPEKEYBOARD.0 { return }
    let k = ri.data.keyboard;
    let up = k.Flags & 1 != 0;
    let vk = k.VKey;
    ST.with(|s| {
        let mut s = s.borrow_mut();
        match vk {
            0x10 | 0xA0 | 0xA1 => { s.shift = !up; return }
            0x11 | 0xA2 | 0xA3 => { s.ctrl = !up; return }
            0x12 | 0xA4 | 0xA5 => { s.alt = !up; return }
            0xFF => return,
            _ => {}
        }
        if up { return }
        if !active() {
            // Пока активно другое окно, состояние модификаторов ненадёжно.
            (s.shift, s.ctrl, s.alt) = (false, false, false);
            return;
        }
        let h = ri.header.hDevice;
        let device = s.names.entry(h.0 as isize).or_insert_with(|| device_name(h)).clone();
        // Быстрые сочетания: модификатор мог прийти мимо Raw Input (экранная клавиатура, удалённый доступ).
        let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) < 0 };
        let e = InputEvent { device, vk, ctrl: s.ctrl || held(VK_CONTROL), alt: s.alt || held(VK_MENU), shift: s.shift };
        if let Some(cb) = &s.cb { cb(e) }
    });
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_INPUT => on_raw(l),
        // Библиотека окна могла переопределить регистрацию — периодически восстанавливаем.
        WM_TIMER => { register(h); return LRESULT(0) }
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0 && KIOSK.load(Ordering::Relaxed) {
        let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
        let alt = k.flags.0 & LLKHF_ALTDOWN.0 != 0;
        let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
        let vk = VIRTUAL_KEY(k.vkCode as u16);
        let block = matches!(vk, VK_LWIN | VK_RWIN | VK_APPS) || (alt && matches!(vk, VK_TAB | VK_ESCAPE | VK_F4)) || (ctrl && vk == VK_ESCAPE);
        if block && active() { return LRESULT(1) }
    }
    CallNextHookEx(None, code, w, l)
}

pub fn start_input(cb: Box<dyn Fn(InputEvent) + Send>) {
    let _ = std::thread::Builder::new().name("rawinput".into()).spawn(move || unsafe {
        ST.with(|s| s.borrow_mut().cb = Some(cb));
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("SPD_RawInput");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
        let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst.into()), None) else { return };
        register(h);
        SetTimer(Some(h), 1, 3000, None);
        let _hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(inst.into()), 0);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    });
}
