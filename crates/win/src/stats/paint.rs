//! Drawing the stats nook on the CPU, as nooks are drawn: a software Direct2D DC render
//! target bound to a premultiplied 32-bit DIB, DirectWrite for text, put on screen with
//! `UpdateLayeredWindow`. No GPU device is made.
//!
//! The look is Ice and ember: dark glass, a cyan-to-blue neon edge, cyan readings, and amber
//! to red-orange when a reading runs warm or hot.

use nookery_core::model::Look;
use nookery_core::stats::{Heat, Row};
use std::io;
use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Brush,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{BOOL, HSTRING, w};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};

/// The nook's width in DIPs.
pub const WIDTH: f32 = 228.0;
const PAD: f32 = 12.0;
const TITLE_H: f32 = 16.0;
const ROW_H: f32 = 27.0;

// Ice and ember.
const CYAN: u32 = 0xFF22D3EE;
const BLUE: u32 = 0xFF3B82F6;
const AMBER: u32 = 0xFFF59E0B;
const ORANGE: u32 = 0xFFF97316;
const RED: u32 = 0xFFEF4444;
const TEXT: u32 = 0xFFF1F5F9;
const MUTED: u32 = 0xFF94A3B8;
const NAVY: u32 = 0xFF0B1220;

fn color(argb: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((argb >> 16) & 0xFF) as f32 / 255.0,
        g: ((argb >> 8) & 0xFF) as f32 / 255.0,
        b: (argb & 0xFF) as f32 / 255.0,
        a: ((argb >> 24) & 0xFF) as f32 / 255.0 * alpha,
    }
}

fn heat_colors(h: Heat) -> (u32, u32) {
    match h {
        Heat::Cool => (CYAN, BLUE),
        Heat::Warm => (AMBER, ORANGE),
        Heat::Hot => (ORANGE, RED),
    }
}

fn io_err(e: windows::core::Error) -> io::Error {
    io::Error::other(e)
}

/// The nook's height in DIPs for these rows.
pub fn height(rows: &[Row]) -> f32 {
    let body: f32 = rows.iter().map(|_| ROW_H).sum();
    PAD + TITLE_H + 6.0 + body + PAD - 4.0
}

/// The window edge DWM draws, as a COLORREF (0x00BBGGRR): cyan for Neon, none for the rest
/// (they draw their own).
pub fn dwm_border(look: Look) -> u32 {
    match look {
        Look::Neon => 0x00EE_D322,
        _ => 0xFFFF_FFFE, // DWMWA_COLOR_NONE
    }
}

/// Corner radius per look, as nooks round theirs.
pub fn radius(look: Look) -> f32 {
    match look {
        Look::Fluent => 8.0,
        Look::Glass => 12.0,
        Look::Neon => 4.0,
        Look::Minimal => 6.0,
    }
}

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    #[cfg_attr(not(test), allow(dead_code))]
    bits: *mut u8,
}

impl Dib {
    fn new(width: i32, height: i32) -> io::Result<Dib> {
        // SAFETY: GDI calls; everything made is freed in Drop or on failure.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() {
                let e = io::Error::last_os_error();
                DeleteDC(dc);
                return Err(e);
            }
            let old = SelectObject(dc, bitmap);
            Ok(Dib {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
            })
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: made in `new`.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

struct Target {
    // Dropped before the DIB it is bound to.
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    dib: Dib,
    size: (u32, u32, u32),
}

pub struct Painter {
    factory: ID2D1Factory,
    title: IDWriteTextFormat,
    label: IDWriteTextFormat,
    value: IDWriteTextFormat,
    target: Option<Target>,
}

fn has_family(dwrite: &IDWriteFactory, family: &str) -> bool {
    // SAFETY: COM calls on a live factory.
    unsafe {
        let mut fonts = None;
        if dwrite.GetSystemFontCollection(&mut fonts, false).is_err() {
            return false;
        }
        let Some(fonts) = fonts else { return false };
        let (mut index, mut exists) = (0u32, BOOL(0));
        fonts
            .FindFamilyName(&HSTRING::from(family), &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

impl Painter {
    pub fn new() -> io::Result<Painter> {
        // SAFETY: COM factory calls.
        unsafe {
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(io_err)?;
            let dwrite: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(io_err)?;
            let mono = if has_family(&dwrite, "Cascadia Mono") {
                "Cascadia Mono"
            } else {
                "Segoe UI"
            };
            let make = |family: &str,
                        size: f32,
                        weight: DWRITE_FONT_WEIGHT,
                        align: DWRITE_TEXT_ALIGNMENT|
             -> io::Result<IDWriteTextFormat> {
                let f = dwrite
                    .CreateTextFormat(
                        &HSTRING::from(family),
                        None::<&IDWriteFontCollection>,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!(""),
                    )
                    .map_err(io_err)?;
                f.SetTextAlignment(align).map_err(io_err)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
                    .map_err(io_err)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)
                    .map_err(io_err)?;
                Ok(f)
            };
            let lead = DWRITE_TEXT_ALIGNMENT_LEADING;
            let trail = DWRITE_TEXT_ALIGNMENT_TRAILING;
            Ok(Painter {
                factory,
                title: make(mono, 10.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, lead)?,
                label: make("Segoe UI", 12.0, DWRITE_FONT_WEIGHT_NORMAL, lead)?,
                value: make(mono, 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, trail)?,
                target: None,
            })
        }
    }

    fn target(&mut self, w: u32, h: u32, dpi: u32) -> io::Result<&Target> {
        if self.target.as_ref().is_none_or(|t| t.size != (w, h, dpi)) {
            self.target = None;
            let dib = Dib::new(w as i32, h as i32)?;
            // SAFETY: COM calls; the target is bound to a DIB it outlives in no case (field
            // order drops it first).
            unsafe {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi as f32,
                    dpiY: dpi as f32,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let rt = self.factory.CreateDCRenderTarget(&props).map_err(io_err)?;
                let all = RECT {
                    left: 0,
                    top: 0,
                    right: w as i32,
                    bottom: h as i32,
                };
                rt.BindDC(windows::Win32::Graphics::Gdi::HDC(dib.dc), &all)
                    .map_err(io_err)?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush = rt
                    .CreateSolidColorBrush(&color(TEXT, 1.0), None)
                    .map_err(io_err)?;
                self.target = Some(Target {
                    rt,
                    brush,
                    dib,
                    size: (w, h, dpi),
                });
            }
        }
        Ok(self.target.as_ref().expect("made above"))
    }

    /// Draws the nook at `dpi` and gives the memory DC holding it and its size in pixels.
    /// `opacity` is 1 minus the transparency.
    pub fn draw(
        &mut self,
        rows: &[Row],
        look: Look,
        opacity: f32,
        locked: bool,
        dpi: u32,
    ) -> io::Result<(HDC, u32, u32)> {
        let scale = dpi as f32 / 96.0;
        let h_dip = height(rows);
        let (w, h) = ((WIDTH * scale).ceil() as u32, (h_dip * scale).ceil() as u32);
        let title = self.title.clone();
        let label = self.label.clone();
        let value = self.value.clone();
        let t = self.target(w, h, dpi)?;
        let rt = &t.rt;
        let brush = &t.brush;
        // SAFETY: drawing calls between BeginDraw and EndDraw on this thread's target.
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(0, 0.0)));
            let r = radius(look);
            let panel = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: WIDTH - 0.5,
                    bottom: h_dip - 0.5,
                },
                radiusX: r,
                radiusY: r,
            };
            // The glass: tinted over the blur behind it.
            let (fill, fill_alpha) = match look {
                Look::Neon => (NAVY, 0.78),
                Look::Fluent => (0xFF1C1C1C, 0.62),
                Look::Glass => (0xFF1E293B, 0.38),
                Look::Minimal => (0xFF0F172A, 0.5),
            };
            brush.SetColor(&color(fill, fill_alpha * opacity.max(0.1)));
            rt.FillRoundedRectangle(&panel, brush);

            let gradient = |a: u32, b: u32, alpha: f32, x0: f32, x1: f32| -> Option<ID2D1Brush> {
                let stops = [
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: color(a, alpha),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: color(b, alpha),
                    },
                ];
                let coll = rt
                    .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                    .ok()?;
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { x: x0, y: 0.0 },
                    endPoint: Vector2 { x: x1, y: h_dip },
                };
                rt.CreateLinearGradientBrush(&props, None, &coll)
                    .ok()
                    .map(|b| b.into())
            };

            // The edge.
            match look {
                Look::Neon => {
                    // DWM draws the crisp cyan edge (see `dwm_border`); inside it, a soft
                    // cyan-to-blue glow.
                    let inner = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: 2.0,
                            top: 2.0,
                            right: WIDTH - 2.0,
                            bottom: h_dip - 2.0,
                        },
                        radiusX: (r - 1.5).max(0.0),
                        radiusY: (r - 1.5).max(0.0),
                    };
                    if let Some(g) = gradient(CYAN, BLUE, 0.35, 0.0, WIDTH) {
                        rt.DrawRoundedRectangle(&inner, &g, 2.5, None);
                    }
                }
                Look::Fluent => {
                    brush.SetColor(&color(0xFFFFFFFF, 0.12));
                    rt.DrawRoundedRectangle(&panel, brush, 1.0, None);
                }
                Look::Glass => {
                    brush.SetColor(&color(0xFFFFFFFF, 0.18));
                    rt.DrawRoundedRectangle(&panel, brush, 1.0, None);
                    brush.SetColor(&color(0xFFFFFFFF, 0.35));
                    rt.DrawLine(
                        Vector2 { x: r, y: 1.0 },
                        Vector2 {
                            x: WIDTH - r,
                            y: 1.0,
                        },
                        brush,
                        1.0,
                        None,
                    );
                }
                Look::Minimal => {}
            }

            let text = |s: &str, fmt: &IDWriteTextFormat, rect: D2D_RECT_F, b: &ID2D1Brush| {
                let wide: Vec<u16> = s.encode_utf16().collect();
                rt.DrawText(
                    &wide,
                    fmt,
                    &rect,
                    b,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            };
            let solid: ID2D1Brush = brush.clone().into();

            // Title.
            let mut y = PAD - 2.0;
            brush.SetColor(&color(CYAN, 0.85));
            let caption = if locked { "STATS · LOCKED" } else { "STATS" };
            text(
                caption,
                &title,
                D2D_RECT_F {
                    left: PAD,
                    top: y,
                    right: WIDTH - PAD,
                    bottom: y + TITLE_H,
                },
                &solid,
            );
            y += TITLE_H + 6.0;

            for row in rows {
                let (hot_a, hot_b) = heat_colors(row.heat);
                brush.SetColor(&color(MUTED, 1.0));
                text(
                    row.label,
                    &label,
                    D2D_RECT_F {
                        left: PAD,
                        top: y,
                        right: WIDTH - PAD,
                        bottom: y + 18.0,
                    },
                    &solid,
                );
                brush.SetColor(&color(
                    if row.heat == Heat::Cool { TEXT } else { hot_a },
                    1.0,
                ));
                text(
                    &row.value,
                    &value,
                    D2D_RECT_F {
                        left: PAD,
                        top: y,
                        right: WIDTH - PAD,
                        bottom: y + 18.0,
                    },
                    &solid,
                );
                // The meter: a thin track, filled cyan to blue (amber or red-orange when warm
                // or hot).
                let bar_y = y + 20.0;
                let track = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: PAD,
                        top: bar_y,
                        right: WIDTH - PAD,
                        bottom: bar_y + 3.0,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                };
                brush.SetColor(&color(0xFFFFFFFF, 0.10));
                rt.FillRoundedRectangle(&track, brush);
                if let Some(m) = row.meter.filter(|m| *m > 0.0) {
                    let right = PAD + (WIDTH - 2.0 * PAD) * m as f32;
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            right: right.max(PAD + 3.0),
                            ..track.rect
                        },
                        ..track
                    };
                    match gradient(hot_a, hot_b, 1.0, PAD, right) {
                        Some(g) => rt.FillRoundedRectangle(&bar, &g),
                        None => {
                            brush.SetColor(&color(hot_a, 1.0));
                            rt.FillRoundedRectangle(&bar, brush);
                        }
                    }
                }
                y += ROW_H;
            }
            rt.EndDraw(None, None).map_err(io_err)?;
            GdiFlush();
        }
        Ok((t.dib.dc, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nookery_core::stats::{Readings, Rows, Usage, rows};

    /// Draws sample readings off-screen (no window). With `NOOKERY_STATS_BMP` set, writes the
    /// picture there to look at.
    #[test]
    fn draws_the_four_looks_off_screen() {
        const GB: u64 = 1024 * 1024 * 1024;
        let r = Readings {
            cpu: Some(0.23),
            gpu: Some(0.97),
            gpu_temp: Some(64.0),
            vram: Some(Usage {
                used: 5 * GB,
                total: 16 * GB,
            }),
            ram: Some(Usage {
                used: 26 * GB,
                total: 32 * GB,
            }),
        };
        let rows = rows(&r, &Rows::default());
        let mut p = Painter::new().unwrap();
        for look in Look::ALL {
            let (_, w, h) = p.draw(&rows, look, 0.8, false, 144).unwrap();
            let t = p.target.as_ref().unwrap();
            // SAFETY: the DIB holds w*h*4 bytes while the target lives.
            let px = unsafe { std::slice::from_raw_parts(t.dib.bits, (w * h * 4) as usize) };
            let painted = px.chunks(4).filter(|c| c[3] > 0).count();
            assert!(
                painted > (w * h / 2) as usize,
                "{look:?} drew {painted} of {}",
                w * h
            );
            if look == Look::Neon
                && let Ok(path) = std::env::var("NOOKERY_STATS_BMP")
            {
                write_bmp(&path, px, w, h);
            }
        }
    }

    fn write_bmp(path: &str, px: &[u8], w: u32, h: u32) {
        // Over a dark backdrop, so the glass reads as it would on a dark desktop.
        let mut out = Vec::new();
        let size = 54 + px.len() as u32;
        out.extend(b"BM");
        out.extend(size.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(40u32.to_le_bytes());
        out.extend((w as i32).to_le_bytes());
        out.extend((-(h as i32)).to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend([0u8; 24]);
        for c in px.chunks(4) {
            let a = u32::from(c[3]);
            let bg = |v: u8, b: u32| (u32::from(v) + b * (255 - a) / 255) as u8;
            out.extend([bg(c[0], 40), bg(c[1], 30), bg(c[2], 30), 255]);
        }
        std::fs::write(path, out).unwrap();
    }
}
