//! Поток речи. Windows: SAPI 5 (в том числе голоса OneCore и сторонние — RHVoice и др.).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Voice { pub id: String, pub name: String, pub lang: i32 }

#[derive(Clone, Debug)]
pub struct Phrase { pub parts: Vec<String>, pub pause_ms: i32, pub voice: String, pub lang: i32, pub rate: i32, pub volume: i32 }

pub enum Cmd { Speak(Phrase), Stop, Refresh }

#[derive(Clone)]
pub struct Speech {
    tx: Sender<Cmd>,
    pub speaking: Arc<AtomicBool>,
    pub voices: Arc<Mutex<Vec<Voice>>>,
    pub error: Arc<Mutex<String>>,
}

impl Speech {
    pub fn start() -> Speech {
        let (tx, rx) = channel();
        let s = Speech { tx, speaking: Default::default(), voices: Default::default(), error: Default::default() };
        let w = s.clone();
        std::thread::Builder::new().name("speech".into()).spawn(move || crate::platform::tts::run(rx, w)).ok();
        s
    }
    /// Новая фраза всегда прерывает предыдущую: устаревшие сообщения не звучат.
    pub fn say(&self, p: Phrase) {
        if p.parts.iter().all(|s| s.trim().is_empty()) { return }
        self.speaking.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Speak(p));
    }
    pub fn stop(&self) { let _ = self.tx.send(Cmd::Stop); }
    pub fn refresh(&self) { let _ = self.tx.send(Cmd::Refresh); }
    pub fn busy(&self) -> bool { self.speaking.load(Ordering::Relaxed) }
}

/// Голос: выбранный, иначе первый для языка фразы. Чужим языком не читаем.
pub fn pick<'a>(voices: &'a [Voice], id: &str, lang: i32) -> Option<&'a Voice> {
    voices.iter().find(|v| !id.is_empty() && v.id == id).or_else(|| voices.iter().find(|v| v.lang == lang))
}
