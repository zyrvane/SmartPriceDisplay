//! Управление видеоплеером: команды в поток, события с кадрами обратно.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

/// Интерфейс ещё не показал прошлый кадр. Новые кадры в это время пропускаются,
/// иначе на медленном компьютере очередь растёт и блокирует главный поток.
pub static FRAME_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub enum VCmd { Open { id: u64, path: String, volume: f64, muted: bool, max: (u32, u32) }, Pause, Resume, Close }
pub enum VEvent { Frame(SharedPixelBuffer<Rgba8Pixel>), Ended, Error(String) }
/// Номер открытия нужен, чтобы отбрасывать кадры уже закрытого ролика.
pub type EventSink = Arc<dyn Fn(u64, VEvent) + Send + Sync>;

pub struct Video(Sender<VCmd>);
impl Video {
    pub fn start(sink: EventSink) -> Video {
        let (tx, rx) = channel();
        std::thread::Builder::new().name("video".into()).spawn(move || crate::platform::video::run(rx, sink)).ok();
        Video(tx)
    }
    pub fn send(&self, c: VCmd) { let _ = self.0.send(c); }
}
