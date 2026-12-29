//! Фон экрана и материал «стекло».
//! Фон рисуется один раз под размер экрана: светлый градиент, мягкое сияние и чёткие фигуры.
//! Для стеклянных панелей готовится размытая копия того же фона, она показывается внутри
//! панели точно под своим местом, поэтому стекло выглядит матовым на любом рендерере.
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;

type Key = (u32, u32, u32, u32, u32, bool);
thread_local!(static CACHE: RefCell<Vec<(Key, Image)>> = const { RefCell::new(vec![]) });

fn rgb(c: Color) -> [f32; 3] { [c.red() as f32, c.green() as f32, c.blue() as f32] }
fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t] }

/// w, h — логический размер области; изображение строится с той же пропорцией.
pub fn get(bg1: Color, bg2: Color, accent: Color, w: i32, h: i32, blurred: bool) -> Image {
    let (w, h) = (w.max(16) as u32, h.max(16) as u32);
    // Пропорция с шагом 2%, длинная сторона 1600 px: достаточно для 4K, т.к. фон мягкий.
    let ar = ((w as f32 / h as f32) * 50.0).round() / 50.0;
    let (rw, rh) = if ar >= 1.0 { (1600, (1600.0 / ar) as u32) } else { ((1600.0 * ar) as u32, 1600) };
    let key = (bg1.as_argb_encoded(), bg2.as_argb_encoded(), accent.as_argb_encoded(), rw, rh, blurred);
    CACHE.with(|c| {
        if let Some((_, i)) = c.borrow().iter().find(|(k, _)| *k == key) { return i.clone() }
        let base = render(rgb(bg1), rgb(bg2), rgb(accent), rw, rh);
        let img = if blurred { blur(&base, rw, rh) } else { to_buffer(&base, rw, rh, true) };
        let i = Image::from_rgba8(img);
        let mut c = c.borrow_mut();
        if c.len() >= 8 { c.remove(0); }
        c.push((key, i.clone()));
        i
    })
}

/// Мелкое зерно матового стекла, повторяется плиткой.
pub fn grain() -> Image {
    thread_local!(static G: Image = {
        let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(192, 192);
        let mut r = 0x1234_5678u32;
        for p in b.make_mut_slice() {
            r ^= r << 13; r ^= r >> 17; r ^= r << 5;
            let v = (r & 0xff) as u8;
            *p = if v > 127 { Rgba8Pixel { r: 255, g: 255, b: 255, a: (v - 128) / 9 } } else { Rgba8Pixel { r: 0, g: 40, b: 30, a: v / 14 } };
        }
        Image::from_rgba8(b)
    });
    G.with(|g| g.clone())
}

fn render(a: [f32; 3], b: [f32; 3], ac: [f32; 3], w: u32, h: u32) -> Vec<[f32; 3]> {
    let (fw, fh) = (w as f32, h as f32);
    let m = fw.max(fh);
    let n = fw.min(fh);
    let white = [255.0, 255.0, 255.0];
    let dark = mix(ac, [8.0, 40.0, 30.0], 0.35);
    // Тёмный фон: круги и сияние приглушены, чтобы не слепили
    let night = (a[0] * 0.2126 + a[1] * 0.7152 + a[2] * 0.0722) < 110.0;
    let soft = if night { mix(ac, b, 0.70) } else { mix(ac, white, 0.55) };
    let ac_c = if night { mix(ac, b, 0.42) } else { ac };
    let gk = if night { 0.55 } else { 1.0 };
    // Сияние: (x, y, радиус от длинной стороны, сила)
    let glows = [(0.98f32, 0.0f32, 0.62f32, 0.50f32 * gk), (0.0, 1.0, 0.55, 0.42 * gk), (0.55, 0.55, 0.45, 0.10 * gk)];
    // Чёткие круги: (x, y, радиус от короткой стороны, цвет, непрозрачность, кольцо)
    let portrait = fh > fw;
    let shapes: [(f32, f32, f32, [f32; 3], f32, f32); 3] = if portrait {
        [(0.95, 0.14, 0.34, ac_c, 0.86, 0.0), (0.04, 0.90, 0.40, soft, 0.90, 0.0), (1.02, 0.62, 0.15, soft, 0.85, 0.0)]
    } else {
        [(0.86, 0.19, 0.36, ac_c, 0.86, 0.0), (0.07, 0.90, 0.42, soft, 0.90, 0.0), (1.0, 0.80, 0.17, soft, 0.85, 0.0)]
    };
    let _ = dark;
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let py = y as f32 + 0.5;
        for x in 0..w {
            let px = x as f32 + 0.5;
            let t = ((px / fw) * 0.55 + (py / fh) * 0.45).clamp(0.0, 1.0);
            let mut c = mix(a, b, t);
            for (gx, gy, r, k) in glows {
                let d2 = ((px - gx * fw).powi(2) + (py - gy * fh).powi(2)) / (r * m).powi(2);
                if d2 < 1.0 { let q = 1.0 - d2; c = mix(c, ac, k * q * q * q); }
            }
            for (sx, sy, r, col, op, ring) in shapes {
                let d = ((px - sx * fw).powi(2) + (py - sy * fh).powi(2)).sqrt();
                let rr = r * n;
                // Сглаженный край в 1.2 px; кольцо — полоса толщиной ring·n
                let cov = if ring > 0.0 {
                    let half = ring * n / 2.0;
                    (half + 0.6 - (d - rr).abs()).clamp(0.0, 1.0)
                } else { (rr + 0.6 - d).clamp(0.0, 1.0) };
                if cov > 0.0 {
                    // Объём: светлее сверху слева
                    let lift = (((sx * fw - px) + (sy * fh - py)) / (2.0 * rr)).clamp(-1.0, 1.0) * 0.18;
                    let shaded = mix(col, if lift > 0.0 { white } else { dark }, lift.abs() * if night { 0.6 } else { 1.0 });
                    c = mix(c, shaded, cov * op);
                }
            }
            out.push(c);
        }
    }
    out
}

fn to_buffer(px: &[[f32; 3]], w: u32, h: u32, dither: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let mut r = 0x9E37_79B9u32;
    for (o, c) in b.make_mut_slice().iter_mut().zip(px) {
        let n = if dither { r ^= r << 13; r ^= r >> 17; r ^= r << 5; (r & 0xff) as f32 / 256.0 } else { 0.5 };
        let v = |x: f32| (x + n).clamp(0.0, 255.0) as u8;
        *o = Rgba8Pixel { r: v(c[0]), g: v(c[1]), b: v(c[2]), a: 255 };
    }
    b
}

/// Размытие ≈ гауссово с σ ≈ 3% длинной стороны: уменьшение в 4 раза и три прохода окна.
fn blur(px: &[[f32; 3]], w: u32, h: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let (sw, sh) = ((w / 4).max(1) as usize, (h / 4).max(1) as usize);
    let mut s = vec![[0f32; 3]; sw * sh];
    for y in 0..sh { for x in 0..sw {
        let mut acc = [0f32; 3];
        for dy in 0..4 { for dx in 0..4 {
            let p = px[(y * 4 + dy).min(h as usize - 1) * w as usize + (x * 4 + dx).min(w as usize - 1)];
            for k in 0..3 { acc[k] += p[k] }
        }}
        s[y * sw + x] = acc.map(|v| v / 16.0);
    }}
    let r = (sw.max(sh) as f32 * 0.03).round().max(2.0) as isize;
    for _ in 0..3 {
        for horizontal in [true, false] {
            let (len, lines) = if horizontal { (sw, sh) } else { (sh, sw) };
            let idx = |line: usize, i: usize| if horizontal { line * sw + i } else { i * sw + line };
            let mut tmp = vec![[0f32; 3]; len];
            for line in 0..lines {
                for i in 0..len as isize {
                    let mut acc = [0f32; 3];
                    for d in -r..=r {
                        let p = s[idx(line, (i + d).clamp(0, len as isize - 1) as usize)];
                        for k in 0..3 { acc[k] += p[k] }
                    }
                    tmp[i as usize] = acc.map(|v| v / (2 * r + 1) as f32);
                }
                for i in 0..len { s[idx(line, i)] = tmp[i] }
            }
        }
    }
    // Стекло слегка насыщает цвет под собой
    for p in &mut s {
        let l = (p[0] + p[1] + p[2]) / 3.0;
        for k in 0..3 { p[k] = l + (p[k] - l) * 1.18 }
    }
    to_buffer(&s, sw as u32, sh as u32, false)
}
