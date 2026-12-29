//! Озвучивание через SAPI 5: стандартные голоса Windows, голоса OneCore и сторонние движки (RHVoice…).
use crate::audio::speech::{pick, Cmd, Phrase, Speech, Voice};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;
use windows::core::{w, Result, PCWSTR, PWSTR};
use windows::Win32::Media::Speech::*;
use windows::Win32::System::Com::*;

unsafe fn text(p: Result<PWSTR>) -> String {
    let Ok(p) = p else { return String::new() };
    if p.is_null() { return String::new() }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    s
}

unsafe fn tokens() -> Vec<(Voice, ISpObjectToken)> {
    let mut out: Vec<(Voice, ISpObjectToken)> = vec![];
    for cat in [w!("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices"), w!("HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech_OneCore\\Voices"),
        w!("HKEY_CURRENT_USER\\SOFTWARE\\Microsoft\\Speech\\Voices")] {
        let Ok(c) = CoCreateInstance::<_, ISpObjectTokenCategory>(&SpObjectTokenCategory, None, CLSCTX_ALL) else { continue };
        if c.SetId(cat, false).is_err() { continue }
        let Ok(e) = c.EnumTokens(PCWSTR::null(), PCWSTR::null()) else { continue };
        loop {
            let mut t: Option<ISpObjectToken> = None;
            if e.Next(1, &mut t, None).is_err() { break }
            let Some(t) = t else { break };
            let id = text(t.GetId());
            let mut name = text(t.GetStringValue(PCWSTR::null()));
            let mut lang = -1;
            if let Ok(a) = t.OpenKey(w!("Attributes")) {
                for l in text(a.GetStringValue(w!("Language"))).split(';') {
                    lang = match u32::from_str_radix(l.trim(), 16).unwrap_or(0) & 0x3FF { 0x19 => 0, 0x43 => 1, 0x09 => 2, _ => continue };
                    break;
                }
                if name.is_empty() { name = text(a.GetStringValue(w!("Name"))) }
            }
            if !id.is_empty() && !out.iter().any(|(v, _)| v.id == id) { out.push((Voice { id, name, lang }, t)) }
        }
    }
    out
}

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

unsafe fn speak(v: &ISpVoice, toks: &[(Voice, ISpObjectToken)], p: &Phrase) -> std::result::Result<(), String> {
    let voices: Vec<Voice> = toks.iter().map(|t| t.0.clone()).collect();
    let Some(sel) = pick(&voices, &p.voice, p.lang) else {
        return Err(format!("в Windows нет голоса для языка «{}»", ["русский", "узбекский", "английский"][p.lang.clamp(0, 2) as usize]));
    };
    let tok = &toks.iter().find(|t| t.0.id == sel.id).unwrap().1;
    let e = |e: windows::core::Error| format!("ошибка озвучивания: {}", e.message());
    v.Speak(PCWSTR::null(), SPF_PURGEBEFORESPEAK.0 as u32, None).map_err(e)?;
    v.SetVoice(tok).map_err(e)?;
    v.SetRate(p.rate).map_err(e)?;
    v.SetVolume(p.volume.clamp(0, 100) as u16).map_err(e)?;
    let xml = p.parts.iter().filter(|s| !s.is_empty()).map(|s| esc(s)).collect::<Vec<_>>().join(&format!("<silence msec=\"{}\"/>", p.pause_ms.clamp(0, 5000)));
    v.Speak(&super::hs(&xml), (SPF_ASYNC.0 | SPF_IS_XML.0) as u32, None).map_err(e)
}

pub fn run(rx: Receiver<Cmd>, s: Speech) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut voice: Option<ISpVoice> = None;
        let mut toks = tokens();
        let publish = |t: &[(Voice, ISpObjectToken)]| *s.voices.lock().unwrap() = t.iter().map(|t| t.0.clone()).collect();
        publish(&toks);
        let mut active = false;
        loop {
            let cmd = if active {
                match rx.recv_timeout(Duration::from_millis(60)) { Ok(c) => Some(c), Err(RecvTimeoutError::Timeout) => None, Err(_) => return }
            } else {
                match rx.recv() { Ok(c) => Some(c), Err(_) => return }
            };
            // Из накопившейся очереди важна только последняя команда речи.
            let mut cmd = cmd;
            while let Ok(n) = rx.try_recv() { cmd = Some(n) }
            match cmd {
                Some(Cmd::Speak(p)) => {
                    if voice.is_none() { voice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).ok() }
                    let r = match &voice { Some(v) => speak(v, &toks, &p), None => Err("движок SAPI недоступен".into()) };
                    active = r.is_ok();
                    s.speaking.store(active, Ordering::Relaxed);
                    let msg = r.err().unwrap_or_default();
                    // Звуковое устройство могли отключить: в следующий раз создадим голос заново.
                    if !msg.is_empty() { voice = None }
                    *s.error.lock().unwrap() = msg;
                }
                Some(Cmd::Stop) => {
                    if let Some(v) = &voice { let _ = v.Speak(PCWSTR::null(), SPF_PURGEBEFORESPEAK.0 as u32, None); }
                    active = false;
                    s.speaking.store(false, Ordering::Relaxed);
                }
                Some(Cmd::Refresh) => { toks = tokens(); publish(&toks) }
                None => {
                    let mut st = SPVOICESTATUS::default();
                    let done = voice.as_ref().is_none_or(|v| v.GetStatus(&mut st, std::ptr::null_mut()).is_err() || st.dwRunningState & SPRS_DONE.0 as u32 != 0);
                    if done { active = false; s.speaking.store(false, Ordering::Relaxed); }
                }
            }
        }
    }
}
