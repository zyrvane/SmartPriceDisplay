//! Видео рекламного экрана: Media Foundation (кодеки самой Windows, отдельные библиотеки не нужны).
//! Основной путь — Direct3D 11 (аппаратное декодирование), запасной — программный через WIC.
use crate::media::video::*;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, Result, BSTR};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

const F_ENDED: u32 = 1;
const F_ERROR: u32 = 2;
const F_META: u32 = 4;

#[implement(IMFMediaEngineNotify)]
struct Notify(Arc<AtomicU32>);
impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        let f = match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_ENDED => F_ENDED,
            MF_MEDIA_ENGINE_EVENT_ERROR => F_ERROR,
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA | MF_MEDIA_ENGINE_EVENT_FORMATCHANGE => F_META,
            _ => 0,
        };
        self.0.fetch_or(f, Ordering::Relaxed);
        Ok(())
    }
}

/// Устройство Direct3D 11, общее для декодера и чтения кадров.
struct Gpu { dev: ID3D11Device, ctx: ID3D11DeviceContext, mgr: IMFDXGIDeviceManager }
impl Gpu {
    unsafe fn new() -> Result<Gpu> {
        let mut last = Ok(());
        for (kind, flags) in [(D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT), (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT)] {
            let (mut dev, mut ctx) = (None, None);
            match D3D11CreateDevice(None, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)) {
                Ok(_) => {
                    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
                    if let Ok(m) = dev.cast::<ID3D11Multithread>() { let _ = m.SetMultithreadProtected(true); }
                    let (mut token, mut mgr) = (0, None);
                    MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
                    let mgr = mgr.unwrap();
                    mgr.ResetDevice(&dev, token)?;
                    return Ok(Gpu { dev, ctx, mgr });
                }
                Err(e) => last = Err(e),
            }
        }
        last.map(|_| unreachable!())
    }
    unsafe fn texture(&self, w: u32, h: u32, staging: bool) -> Result<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: if staging { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
            BindFlags: if staging { 0 } else { (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32 },
            CPUAccessFlags: if staging { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 }, MiscFlags: 0,
        };
        let mut t = None;
        self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
        Ok(t.unwrap())
    }
}
enum Surface { Wic(IWICBitmap), Tex(ID3D11Texture2D, ID3D11Texture2D) }

unsafe fn to_rgba(ptr: *const u8, stride: usize, w: u32, h: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    for (y, d) in out.make_mut_slice().chunks_exact_mut(w as usize).enumerate() {
        let s = std::slice::from_raw_parts(ptr.add(y * stride), w as usize * 4);
        for (p, b) in d.iter_mut().zip(s.chunks_exact(4)) { *p = Rgba8Pixel { r: b[2], g: b[1], b: b[0], a: 255 } }
    }
    out
}

/// Компьютер без звуковых устройств: дорожку звука отключаем, иначе часы воспроизведения могут не пойти.
fn no_audio() -> bool { unsafe { windows::Win32::Media::Audio::waveOutGetNumDevs() == 0 } }

#[derive(Clone, Copy)]
struct Mode { gpu: bool, silent: bool }

struct Player { restart: Option<Instant>, frames: u32, seen: Instant, mode: Mode, engine: IMFMediaEngine, flags: Arc<AtomicU32>, wic: IWICImagingFactory, gpu: Option<Gpu>, bmp: Option<(Surface, u32, u32)>, pts: i64, id: u64, path: String }

impl Player {
    unsafe fn open(id: u64, path: &str, volume: f64, muted: bool, mode: Mode) -> Result<Player> {
        let f: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_ALL)?;
        let flags = Arc::new(AtomicU32::new(0));
        let n: IMFMediaEngineNotify = Notify(flags.clone()).into();
        let mut a = None;
        MFCreateAttributes(&mut a, 3)?;
        let a = a.unwrap();
        a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &n)?;
        a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let gpu = if mode.gpu { Some(Gpu::new()?) } else { None };
        if let Some(g) = &gpu { a.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &g.mgr)?; }
        let engine = f.CreateInstance(if mode.silent { MF_MEDIA_ENGINE_FORCEMUTE.0 as u32 } else { 0 }, &a)?;
        let wic = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)?;
        engine.SetVolume(volume)?;
        engine.SetMuted(muted)?;
        engine.SetSource(&BSTR::from(path))?;
        engine.Play()?;
        Ok(Player { restart: None, frames: 0, seen: Instant::now(), mode, engine, flags, wic, gpu, bmp: None, pts: -1, id, path: path.into() })
    }
    unsafe fn frame(&mut self, max: (u32, u32)) -> Result<Option<SharedPixelBuffer<Rgba8Pixel>>> {
        if self.flags.fetch_and(!F_META, Ordering::Relaxed) & F_META != 0 { self.bmp = None }
        if !self.engine.HasVideo().as_bool() || self.engine.GetReadyState() < MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 { return Ok(None) }
        let Ok(pts) = self.engine.OnVideoStreamTick() else { return Ok(None) };
        if pts == self.pts { return Ok(None) }
        self.pts = pts;
        self.frames += 1;
        self.restart = None;
        self.seen = Instant::now();
        if self.bmp.is_none() {
            let (mut w, mut h) = (0, 0);
            self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h))?;
            if w == 0 || h == 0 { return Ok(None) }
            let k = (max.0 as f64 / w as f64).min(max.1 as f64 / h as f64).min(1.0);
            let (w, h) = (((w as f64 * k) as u32).max(2) & !1, ((h as f64 * k) as u32).max(2) & !1);
            let sf = match &self.gpu {
                Some(g) => Surface::Tex(g.texture(w, h, false)?, g.texture(w, h, true)?),
                None => Surface::Wic(self.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppBGRA, WICBitmapCacheOnLoad)?),
            };
            self.bmp = Some((sf, w, h));
        }
        let (sf, w, h) = self.bmp.as_ref().unwrap();
        let (w, h) = (*w, *h);
        let dst = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let out = match sf {
            Surface::Tex(tex, stage) => {
                self.engine.TransferVideoFrame(tex, None, &dst, None)?;
                let ctx = &self.gpu.as_ref().unwrap().ctx;
                ctx.CopyResource(stage, tex);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(stage, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
                let o = to_rgba(m.pData as _, m.RowPitch as usize, w, h);
                ctx.Unmap(stage, 0);
                o
            }
            Surface::Wic(bmp) => {
                self.engine.TransferVideoFrame(bmp, None, &dst, None)?;
                let lock = bmp.Lock(&WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 }, WICBitmapLockRead.0 as u32)?;
                let (mut size, mut ptr) = (0u32, std::ptr::null_mut());
                lock.GetDataPointer(&mut size, &mut ptr)?;
                to_rgba(ptr, lock.GetStride()? as usize, w, h)
            }
        };
        Ok(Some(out))
    }
}
impl Drop for Player { fn drop(&mut self) { unsafe { let _ = self.engine.Shutdown(); } } }

pub fn run(rx: Receiver<VCmd>, ev: EventSink) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let started = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        let mut pl: Option<Player> = None;
        let mut paused = false;
        let mut max = (1920, 1080);
        // Аппаратный путь подвёл — до перезапуска работаем программно.
        let mut use_gpu = true;
        let mut sound = (1.0, false);
        loop {
            let cmd = if pl.is_some() && !paused {
                match rx.try_recv() { Ok(c) => Some(c), Err(TryRecvError::Empty) => None, Err(_) => return }
            } else {
                match rx.recv() { Ok(c) => Some(c), Err(_) => return }
            };
            match cmd {
                Some(VCmd::Open { id, path, volume, muted, max: m }) => {
                    max = m;
                    sound = (volume, muted);
                    paused = false;
                    if let Some(p) = pl.as_mut().filter(|p| p.path == path && p.mode.silent == (muted || no_audio()) && p.frames > 1) {
                        // Повтор того же ролика — без переоткрытия и чёрного кадра.
                        p.id = id;
                        p.seen = Instant::now();
                        p.restart = Some(p.seen);
                        p.flags.store(0, Ordering::Relaxed);
                        let _ = p.engine.SetVolume(volume);
                        let _ = p.engine.SetMuted(muted);
                        let _ = p.engine.SetCurrentTime(0.0);
                        let _ = p.engine.Play();
                        continue;
                    }
                    pl = None;
                    let mut r = started.clone().and_then(|_| Player::open(id, &path, volume, muted, Mode { gpu: use_gpu, silent: muted || no_audio() }));
                    if r.is_err() && use_gpu { use_gpu = false; r = started.clone().and_then(|_| Player::open(id, &path, volume, muted, Mode { gpu: false, silent: muted || no_audio() })) }
                    match r { Ok(p) => pl = Some(p), Err(e) => ev(id, VEvent::Error(e.message())) }
                }
                Some(VCmd::Pause) => { if let Some(p) = &pl { let _ = p.engine.Pause(); } paused = true }
                Some(VCmd::Resume) => { if let Some(p) = &mut pl { p.seen = Instant::now(); let _ = p.engine.Play(); } paused = false }
                Some(VCmd::Close) => { pl = None; paused = false }
                None => {
                    let Some(p) = pl.as_mut() else { continue };
                    let fl = p.flags.load(Ordering::Relaxed);
                    let stalled = p.seen.elapsed() > Duration::from_secs(if p.frames < 2 { 5 } else { 10 }) && fl & F_ENDED == 0;
                    if (stalled || fl & F_ERROR != 0) && !p.mode.silent && p.frames < 2 {
                        // Возможная причина — звук: пробуем тот же ролик без него.
                        let (id, path, m) = (p.id, p.path.clone(), Mode { silent: true, ..p.mode });
                        pl = None;
                        match Player::open(id, &path, sound.0, sound.1, m) { Ok(n) => pl = Some(n), Err(e) => ev(id, VEvent::Error(e.message())) }
                        continue;
                    }
                    if p.restart.is_some_and(|t| t.elapsed() > Duration::from_millis(1500)) {
                        // Перемотка в начало не сработала — открываем ролик заново.
                        let (id, path, m) = (p.id, p.path.clone(), p.mode);
                        pl = None;
                        match Player::open(id, &path, sound.0, sound.1, m) { Ok(n) => pl = Some(n), Err(e) => ev(id, VEvent::Error(e.message())) }
                        continue;
                    }
                    if stalled {
                        let id = p.id;
                        pl = None;
                        ev(id, VEvent::Error("воспроизведение остановилось".into()));
                        continue;
                    }
                    if fl & F_ERROR != 0 {
                        let e = p.engine.GetError().map(|e| format!("код {} ({:#x})", e.GetErrorCode(), e.GetExtendedErrorCode().err().map_or(0, |x| x.code().0))).unwrap_or_default();
                        let id = p.id;
                        pl = None;
                        ev(id, VEvent::Error(format!("видео не воспроизводится, {e}")));
                        continue;
                    }
                    if FRAME_BUSY.load(Ordering::Acquire) && fl & F_ENDED == 0 {
                        p.seen = Instant::now();
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    match p.frame(max) {
                        Ok(Some(b)) => { FRAME_BUSY.store(true, Ordering::Release); ev(p.id, VEvent::Frame(b)) }
                        Ok(None) => std::thread::sleep(Duration::from_millis(6)),
                        Err(_) if use_gpu => {
                            use_gpu = false;
                            let (id, path, p_silent) = (p.id, p.path.clone(), p.mode.silent);
                            pl = None;
                            match Player::open(id, &path, sound.0, sound.1, Mode { gpu: false, silent: p_silent }) { Ok(n) => pl = Some(n), Err(e) => ev(id, VEvent::Error(e.message())) }
                            continue;
                        }
                        Err(e) => { let id = p.id; pl = None; ev(id, VEvent::Error(format!("кадр: {} ({:#x})", e.message(), e.code().0))); continue }
                    }
                    if fl & F_ENDED != 0 {
                        p.flags.fetch_and(!F_ENDED, Ordering::Relaxed);
                        paused = true;
                        ev(p.id, VEvent::Ended);
                    }
                }
            }
        }
    }
}
