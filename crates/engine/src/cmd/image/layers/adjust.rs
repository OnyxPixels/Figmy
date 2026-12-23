//! Shared tile preview and full-resolution output. Coordinates anchor grain across tiles.
use figcraft_color::PixelAdjustments as Settings;
use image::RgbaImage;

pub fn valid(a: Settings) -> bool {
    a.curves.iter().flatten().all(|v| (-255..=255).contains(v))
        && a.hsl.iter().all(|v| (-180..=180).contains(&v[0]) && v[1..].iter().all(|x| (-100..=100).contains(x)))
        && a.balance.iter().all(|v| (-100..=300).contains(v))
        && (-100..=100).contains(&a.vignette)
        && (0..=254).contains(&a.levels[0])
        && (0..=254).contains(&a.levels[2])
        && a.levels[0] + a.levels[2] < 255
        && (-90..=200).contains(&a.levels[1])
        && (-300..=300).contains(&a.exposure)
        && [a.contrast, a.shadows, a.highlights, a.temperature, a.saturation, a.vibrance].iter().all(|v| (-100..=100).contains(v))
        && (0..=20).contains(&a.blur)
        && [a.sharpness, a.grain].iter().all(|v| (0..=100).contains(v))
}
pub fn halo(a: Settings) -> u32 {
    if a.disabled || !valid(a) { 0 } else { a.blur as u32 + u32::from(a.sharpness > 0) }
}

// Sliding alpha-weighted box. Keep the centre's coverage, ignoring hidden RGB.
fn smooth(img: &mut RgbaImage, r: u32, sharp: f32) {
    let (w, h) = img.dimensions();
    let source = img.clone();
    let mut columns = vec![[0i32; 4]; w as usize];
    let row = |y: u32, sign: i32, cols: &mut [[i32; 4]]| {
        for (c, p) in cols.iter_mut().zip(source.rows().nth(y as usize).into_iter().flatten()) {
            let a = i32::from(p[3]) * sign;
            for i in 0..3 {
                c[i] += a * i32::from(p[i]);
            }
            c[3] += a;
        }
    };
    for y in 0..r.min(h) {
        row(y, 1, &mut columns);
    }
    for y in 0..h {
        if y + r < h {
            row(y + r, 1, &mut columns);
        }
        if y > r {
            row(y - r - 1, -1, &mut columns);
        }
        let mut sum = [0i32; 4];
        for x in 0..w + r {
            for i in 0..4 {
                if x < w {
                    sum[i] += columns[x as usize][i];
                }
                if x > 2 * r {
                    sum[i] -= columns[(x - 2 * r - 1) as usize][i];
                }
            }
            if x < r || sum[3] == 0 {
                continue;
            }
            let p = img.get_pixel_mut(x - r, y);
            if p[3] == 0 {
                continue;
            }
            for i in 0..3 {
                let avg = sum[i] as f32 / sum[3] as f32;
                p[i] = if sharp == 0. {
                    avg
                } else {
                    let v = f32::from(p[i]);
                    v + sharp * (v - avg)
                }
                .round() as u8;
            }
        }
    }
}
fn noise(x: u32, y: u32) -> f32 {
    let mut v = x.wrapping_mul(0x9e3779b9) ^ y.wrapping_mul(0x85ebca6b);
    v = (v ^ (v >> 16)).wrapping_mul(0x7feb352d);
    v = (v ^ (v >> 15)).wrapping_mul(0x846ca68b);
    v as f32 / u32::MAX as f32 - 0.5
}
pub fn apply(img: &mut RgbaImage, a: Settings, left: u32, top: u32) {
    let size = img.dimensions();
    apply_masked(img, a, None, left, top, size);
}
pub fn apply_masked(img: &mut RgbaImage, a: Settings, mask: Option<&image::GrayImage>, left: u32, top: u32, size: (u32, u32)) {
    if a.disabled || a == Settings::default() || !valid(a) {
        return;
    }
    let prior = mask.map(|_| img.clone());
    let lut = lookup(&a);
    let mix = a.hsl != [[0; 3]; 6];
    let gain = 2f32.powf(a.exposure as f32 / 100.);
    let contrast = 1. + a.contrast as f32 / 100.;
    let warmth = a.temperature as f32 * 0.4;
    for (x, y, p) in img.enumerate_pixels_mut() {
        if p[3] == 0 {
            continue;
        }
        let [r, g, b, _] = p.0.map(|v| (v as f32 * gain - 127.5) * contrast + 127.5);
        let (r, b) = (r + warmth, b - warmth);
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let t = (l / 255.).clamp(0., 1.);
        let lift = a.shadows as f32 * (1. - t).powi(2) + a.highlights as f32 * t * t;
        let chroma = ((r.max(g).max(b) - r.min(g).min(b)) / 255.).min(1.);
        let sat = (1. + (a.saturation as f32 + a.vibrance as f32 * (1. - chroma)) / 100.).max(0.);
        let grain = noise(x + left, y + top) * a.grain as f32;
        let mut rgb = std::array::from_fn(|i| lut[i][(l + lift + ([r, g, b][i] - l) * sat).round().clamp(0., 255.) as usize]);
        if mix {
            rgb = shift(rgb, &a);
        }
        if a.monochrome {
            rgb = [0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]; 3];
        }
        let mut factor = 1.;
        if a.vignette != 0 {
            let dx = (2. * (x + left) as f32 + 1.) / size.0 as f32 - 1.;
            let dy = (2. * (y + top) as f32 + 1.) / size.1 as f32 - 1.;
            factor += a.vignette as f32 * 0.005 * (dx * dx + dy * dy);
        }
        for i in 0..3 {
            p[i] = (rgb[i] * factor + grain).round() as u8;
        }
    }
    if a.blur > 0 {
        smooth(img, a.blur as u32, 0.);
    }
    if a.sharpness > 0 {
        smooth(img, 1, a.sharpness as f32 / 50.);
    }
    if let (Some(m), Some(src)) = (mask, prior) {
        for (x, y, p) in img.enumerate_pixels_mut() {
            let k = m.get_pixel_checked(x + left, y + top).map_or(0, |v| u32::from(v[0]));
            for c in 0..3 {
                p[c] = ((u32::from(p[c]) * k + u32::from(src.get_pixel(x, y)[c]) * (255 - k) + 127) / 255) as u8;
            }
        }
    }
}

pub fn curve(v: f32, offset: &[i16; 5]) -> f32 {
    let x = v.clamp(0., 255.) / 63.75;
    let i = (x as usize).min(3);
    let t = x - i as f32;
    v + (1. - t) * offset[i] as f32 + t * offset[i + 1] as f32
}
fn lookup(a: &Settings) -> [[f32; 256]; 3] {
    let [lo, gamma, hi] = a.levels;
    std::array::from_fn(|c| {
        std::array::from_fn(|i| {
            let v = i as f32 * (1. + a.balance[c] as f32 / 100.);
            let v = ((v - lo as f32) / (255 - lo - hi) as f32).clamp(0., 1.).powf(100. / (100 + gamma) as f32) * 255.;
            curve(curve(v, &a.curves[0]).clamp(0., 255.), &a.curves[c + 1]).clamp(0., 255.)
        })
    })
}
fn shift(rgb: [f32; 3], a: &Settings) -> [f32; 3] {
    let [r, g, b] = rgb.map(|v| v / 255.);
    let hi = r.max(g).max(b);
    let lo = r.min(g).min(b);
    let d = hi - lo;
    if d < 1e-5 {
        return rgb;
    }
    let hue = if hi == r {
        ((g - b) / d).rem_euclid(6.)
    } else if hi == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    let i = hue as usize % 6;
    let t = hue.fract();
    let delta = |k: usize| a.hsl[i][k] as f32 * (1. - t) + a.hsl[(i + 1) % 6][k] as f32 * t;
    let h = (hue + delta(0) / 60.).rem_euclid(6.);
    let l = (hi + lo) * 0.5;
    let s = (d / (1. - (2. * l - 1.).abs()) * (1. + delta(1) / 100.)).clamp(0., 1.);
    let l = (l + delta(2) / 100.).clamp(0., 1.);
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - (h % 2. - 1.).abs());
    match h as usize {
        0 => [c, x, 0.],
        1 => [x, c, 0.],
        2 => [0., c, x],
        3 => [0., x, c],
        4 => [x, 0., c],
        _ => [c, 0., x],
    }
    .map(|v| (v + l - c * 0.5) * 255.)
}
