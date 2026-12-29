//! Загрузка изображений в фоне с уменьшением до размера экрана.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::path::{Path, PathBuf};

pub fn load(path: &Path, max: (u32, u32)) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    let mut r = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(600 << 20);
    r.limits(lim);
    let mut img = r.decode().map_err(|e| e.to_string())?;
    if img.width() > max.0 || img.height() > max.1 {
        img = img.resize(max.0, max.1, image::imageops::FilterType::Triangle);
    }
    let img = img.to_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

pub fn is_video(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm"))
}

/// Фото товара из локальной папки: файл назван штрихкодом или внутренним кодом.
pub fn product_photo(dir: &str, keys: &[&str]) -> Option<PathBuf> {
    if dir.is_empty() { return None }
    keys.iter().filter(|k| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'))
        .flat_map(|k| ["jpg", "jpeg", "png", "webp"].map(|e| Path::new(dir).join(format!("{k}.{e}")))).find(|p| p.is_file())
}
