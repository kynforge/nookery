//! The Wallpaper gradient: two colours picked from the desktop's wallpaper, shaped into
//! stops as dark or as light as the fixed gradients' so text stays readable on them.
//!
//! The colours are one process-wide setting: the main process picks them from a small copy
//! of the wallpaper (drawn by the shell helper) and keeps them in `settings.json`; the UI
//! process gets them with each `Status`.

use std::sync::atomic::{AtomicU64, Ordering};

/// Until the wallpaper is read: slate to sky.
pub const DEFAULT_COLORS: (u32, u32) = (0x64748B, 0x0EA5E9);

static COLORS: AtomicU64 = AtomicU64::new(pack(DEFAULT_COLORS));

const fn pack((a, b): (u32, u32)) -> u64 {
    ((a as u64 & 0xFF_FFFF) << 24) | (b as u64 & 0xFF_FFFF)
}

/// Sets the wallpaper's two colours (`0xRRGGBB`).
pub fn set_colors(colors: (u32, u32)) {
    COLORS.store(pack(colors), Ordering::Relaxed);
}

/// The wallpaper's two colours (`0xRRGGBB`).
pub fn colors() -> (u32, u32) {
    let v = COLORS.load(Ordering::Relaxed);
    (((v >> 24) & 0xFF_FFFF) as u32, (v & 0xFF_FFFF) as u32)
}

// ---- HSL -----------------------------------------------------------------------------------------

fn to_hsl(rgb: u32) -> (f64, f64, f64) {
    let r = f64::from((rgb >> 16) & 0xFF) / 255.0;
    let g = f64::from((rgb >> 8) & 0xFF) / 255.0;
    let b = f64::from(rgb & 0xFF) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < 1e-9 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s.min(1.0), l)
}

fn from_hsl(h: f64, s: f64, l: f64) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// A colour at a fixed lightness, its hue kept and its saturation held to at most `max_s`.
fn at_lightness(rgb: u32, l: f64, max_s: f64) -> u32 {
    let (h, s, _) = to_hsl(rgb);
    from_hsl(h, s.min(max_s), l)
}

/// The body's stops (`0xRRGGBB`): deep under a dark nook, pale under a light one.
pub fn stops(dark: bool) -> (u32, u32) {
    let (a, b) = colors();
    if dark {
        (at_lightness(a, 0.16, 0.75), at_lightness(b, 0.16, 0.75))
    } else {
        (at_lightness(a, 0.92, 0.8), at_lightness(b, 0.92, 0.8))
    }
}

/// The vivid stops (`0xRRGGBB`): the swatch, and Neon's edge.
pub fn vivid() -> (u32, u32) {
    let (a, b) = colors();
    let lift = |c: u32| {
        let (h, s, _) = to_hsl(c);
        // A grey wallpaper keeps a little colour so the edge still glows.
        from_hsl(h, s.clamp(0.35, 0.85), 0.55)
    };
    (lift(a), lift(b))
}

// ---- picking the colours -----------------------------------------------------------------------

/// Two colours for a wallpaper, from its pixels (BGRA, any alpha, `width` by `height`): the
/// most common colourful hue, and the next most common one at least 40° from it (else the
/// first's darker shade). A grey wallpaper gives its average grey, tinted toward slate.
pub fn palette(bgra: &[u8], width: u32, height: u32) -> (u32, u32) {
    const BINS: usize = 24;
    let mut weight = [0.0f64; BINS];
    let mut sums = [(0.0f64, 0.0f64, 0.0f64); BINS];
    let mut grey = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let n = (width as usize * height as usize).min(bgra.len() / 4);
    for px in bgra[..n * 4].as_chunks::<4>().0 {
        let (b, g, r) = (px[0], px[1], px[2]);
        let rgb = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let (h, s, l) = to_hsl(rgb);
        grey.0 += f64::from(r);
        grey.1 += f64::from(g);
        grey.2 += f64::from(b);
        grey.3 += 1.0;
        // Only colourful pixels count (neither grey, nor near black or white), each by how
        // many there are more than by how vivid they are.
        if s * (1.0 - (2.0 * l - 1.0).abs()) < 0.12 {
            continue;
        }
        let w = s.sqrt();
        let bin = ((h / 360.0 * BINS as f64) as usize).min(BINS - 1);
        weight[bin] += w;
        sums[bin].0 += f64::from(r) * w;
        sums[bin].1 += f64::from(g) * w;
        sums[bin].2 += f64::from(b) * w;
    }
    let mean = |i: usize| {
        let w = weight[i];
        let c = |v: f64| (v / w).round().clamp(0.0, 255.0) as u32;
        (c(sums[i].0) << 16) | (c(sums[i].1) << 8) | c(sums[i].2)
    };
    let colourful: f64 = weight.iter().sum();
    if grey.3 == 0.0 || colourful < grey.3 * 0.02 {
        let c = |v: f64| (v / grey.3.max(1.0)).round() as u32;
        let avg = (c(grey.0) << 16) | (c(grey.1) << 8) | c(grey.2);
        let (_, _, l) = to_hsl(avg);
        return (from_hsl(215.0, 0.16, l.clamp(0.3, 0.7)), DEFAULT_COLORS.1);
    }
    let first = (0..BINS)
        .max_by(|&a, &b| weight[a].total_cmp(&weight[b]))
        .unwrap_or(0);
    let apart = |i: usize| {
        let d = (i as isize - first as isize).unsigned_abs();
        d.min(BINS - d) * 360 / BINS >= 40
    };
    let second = (0..BINS)
        .filter(|&i| apart(i) && weight[i] >= weight[first] * 0.08)
        .max_by(|&a, &b| weight[a].total_cmp(&weight[b]));
    let a = mean(first);
    let b = match second {
        Some(i) => mean(i),
        None => {
            let (h, s, l) = to_hsl(a);
            from_hsl((h + 25.0).rem_euclid(360.0), s, (l * 0.7).max(0.2))
        }
    };
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(colours: &[(u32, usize)]) -> Vec<u8> {
        let mut v = Vec::new();
        for &(rgb, count) in colours {
            for _ in 0..count {
                v.extend([
                    (rgb & 0xFF) as u8,
                    (rgb >> 8 & 0xFF) as u8,
                    (rgb >> 16) as u8,
                    255,
                ]);
            }
        }
        v
    }

    fn hue(rgb: u32) -> f64 {
        to_hsl(rgb).0
    }

    #[test]
    fn hsl_round_trips() {
        for rgb in [0xFF0000, 0x00FF00, 0x0000FF, 0x123456, 0xABCDEF, 0x808080] {
            let (h, s, l) = to_hsl(rgb);
            let back = from_hsl(h, s, l);
            for shift in [0, 8, 16] {
                let d = (i32::from((back >> shift & 0xFF) as u8)
                    - i32::from((rgb >> shift & 0xFF) as u8))
                .abs();
                assert!(d <= 1, "{rgb:06x} -> {back:06x}");
            }
        }
    }

    #[test]
    fn the_two_commonest_hues_are_picked() {
        // Mostly a deep blue sky, an orange sunset, a little green, black shadows.
        let px = image(&[
            (0x1E3A8A, 500),
            (0xF97316, 300),
            (0x16A34A, 50),
            (0x000000, 400),
        ]);
        let (a, b) = palette(&px, 1250, 1);
        assert!((hue(a) - hue(0x1E3A8A)).abs() < 8.0, "{a:06x}");
        assert!((hue(b) - hue(0xF97316)).abs() < 8.0, "{b:06x}");
    }

    #[test]
    fn one_hue_gives_a_neighbouring_second() {
        let px = image(&[(0x0EA5E9, 100)]);
        let (a, b) = palette(&px, 100, 1);
        assert!((hue(a) - hue(0x0EA5E9)).abs() < 2.0);
        assert_ne!(a, b);
    }

    #[test]
    fn a_grey_wallpaper_gives_slate() {
        let px = image(&[(0x777777, 100), (0x222222, 100)]);
        let (a, _) = palette(&px, 200, 1);
        let (h, s, _) = to_hsl(a);
        assert!((h - 215.0).abs() < 10.0 && s < 0.3, "{a:06x}");
        assert_eq!(palette(&[], 0, 0).1, DEFAULT_COLORS.1);
    }

    /// WCAG relative luminance.
    fn luminance(rgb: u32) -> f64 {
        let ch = |v: u32| {
            let c = f64::from(v & 0xFF) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(rgb >> 16) + 0.7152 * ch(rgb >> 8) + 0.0722 * ch(rgb)
    }

    #[test]
    fn stops_are_dark_or_pale_whatever_the_wallpaper() {
        // As dark as the fixed gradients' dark stops, and as pale as their light ones, for
        // every hue and saturation: white text and dark text read on them alike.
        for h in (0..360).step_by(15) {
            for s in [0.0, 0.5, 1.0] {
                let c = from_hsl(f64::from(h), s, 0.5);
                set_colors((c, c));
                let (d, _) = stops(true);
                let (l, _) = stops(false);
                assert!(luminance(d) < 0.08, "dark {d:06x}");
                assert!(luminance(l) > 0.65, "light {l:06x}");
            }
        }
        set_colors(DEFAULT_COLORS);
    }
}
