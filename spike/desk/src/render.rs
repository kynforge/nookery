//! Drawing on the CPU: a software Direct2D DC render target bound to a 32-bit top-down DIB section, DirectWrite for
//! text, and `UpdateLayeredWindow(ULW_ALPHA)` to put each frame on screen. Layout is in DIPs; 0.1.4's metrics.

use crate::icons::IconPixels;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{
                Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT},
                D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
                D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
                D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
                D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget,
                ID2D1Factory, ID2D1SolidColorBrush,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
                DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC,
        },
    },
    core::{Result, w},
};
use windows::Foundation::Numerics::Vector2;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC as RawHdc, HGDIOBJ, SelectObject,
    },
    UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
};

/// The nook's size and place (DIPs, on the main monitor).
pub const LEFT: f32 = 100.0;
pub const TOP: f32 = 100.0;
pub const WIDTH: f32 = 300.0;
pub const HEIGHT: f32 = 400.0;
/// 0.1.4's `ItemMetrics.TitleHeight`: the header strip, and the rolled-up height.
pub const HEADER: f32 = 34.0;
/// Icons are asked for and drawn at this many physical pixels.
pub const ICON_PX: u32 = 48;

const PADDING: f32 = 8.0;
const CELL_W: f32 = 88.0; // 0.1.4's Medium cell
const CELL_H: f32 = 98.0;
const LABEL_W: f32 = CELL_W - 8.0;
const LINE: f32 = 16.0; // two lines of 16, as 0.1.4's labels
const RADIUS: f32 = 8.0;

/// A 32-bit top-down DIB section selected into a memory DC.
struct Surface {
    dc: RawHdc,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if dc.is_null() || bitmap.is_null() {
                let e = windows::core::Error::from_thread();
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                return Err(e);
            }
            let old = SelectObject(dc, bitmap);
            Ok(Self { dc, bitmap, old, width, height })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn color(argb: u32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((argb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a: c(24) }
}

/// 0.1.4's `Tints.Mix` for a nook with no tint: the near-black or near-white base washed with grey, as one ARGB colour.
fn mix(dark: bool, base_alpha: u32, wash_alpha: u32) -> u32 {
    let base: [u32; 3] = if dark { [0x1C, 0x1C, 0x1E] } else { [0xF6, 0xF6, 0xF8] };
    let t = f64::from(wash_alpha) / 255.0;
    let ch = |b: u32| (f64::from(b) + (f64::from(0x80u32) - f64::from(b)) * t) as u32;
    ((base_alpha + wash_alpha / 3).min(255) << 24) | (ch(base[0]) << 16) | (ch(base[1]) << 8) | ch(base[2])
}

/// The top-left corner of item `i`'s `CELL_W` × `CELL_H` cell, in DIPs.
fn cell(i: usize) -> (f32, f32) {
    let columns = (((WIDTH - 2.0 * PADDING) / CELL_W).floor() as usize).max(1);
    let x0 = (WIDTH - columns as f32 * CELL_W) / 2.0;
    (x0 + (i % columns) as f32 * CELL_W, HEADER + PADDING + (i / columns) as f32 * CELL_H)
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

struct Brushes {
    body: ID2D1SolidColorBrush,
    header: ID2D1SolidColorBrush,
    edge: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
}

pub struct Renderer {
    _factory: ID2D1Factory,
    target: ID2D1DCRenderTarget,
    surface: Surface,
    scale: f32,
    dpi: f32,
    title: IDWriteTextLayout,
    labels: Vec<IDWriteTextLayout>,
    icons: Vec<Option<ID2D1Bitmap>>,
    brushes: Brushes,
}

impl Renderer {
    /// A renderer for a nook of `WIDTH` × `HEIGHT` DIPs at `dpi`, with a title and one label per item.
    pub fn new(dpi: u32, title: &str, labels: &[String], dark: bool) -> Result<Self> {
        let scale = dpi as f32 / 96.0;
        let dpi = dpi as f32;
        let surface = Surface::new((WIDTH * scale).round() as i32, (HEIGHT * scale).round() as i32)?;
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = factory.CreateDCRenderTarget(&props)?;
            target.BindDC(HDC(surface.dc), &RECT { left: 0, top: 0, right: surface.width, bottom: surface.height })?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType needs an opaque background

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |size: f32, weight| -> Result<IDWriteTextFormat> {
                dwrite.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))
            };

            let title_format = format(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            title_format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            title_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            title_format.SetTrimming(&trimming, &dwrite.CreateEllipsisTrimmingSign(&title_format)?)?;
            let wide: Vec<u16> = title.encode_utf16().collect();
            let title = dwrite.CreateTextLayout(&wide, &title_format, WIDTH - 12.0 - 8.0, HEADER)?;

            // Labels: centred, wrapped (a word too long for a line is broken, as Explorer does), at most two lines,
            // trimmed with an ellipsis.
            let label_format = format(12.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            label_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            label_format.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
            label_format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, LINE, LINE * 0.8)?;
            label_format.SetTrimming(&trimming, &dwrite.CreateEllipsisTrimmingSign(&label_format)?)?;
            let labels = labels
                .iter()
                .map(|l| {
                    let wide: Vec<u16> = l.encode_utf16().collect();
                    dwrite.CreateTextLayout(&wide, &label_format, LABEL_W, LINE * 2.0)
                })
                .collect::<Result<Vec<_>>>()?;

            let brush = |argb| target.CreateSolidColorBrush(&color(argb), None);
            let brushes = Brushes {
                body: brush(mix(dark, 0x9C, 0))?,
                header: brush(mix(dark, 0x40, 0x18))?,
                edge: brush(if dark { 0x50FF_FFFF } else { 0x3000_0000 })?,
                text: brush(if dark { 0xFFFF_FFFF } else { 0xE400_0000 })?,
            };
            let icons = vec![None; labels.len()];
            Ok(Self { _factory: factory, target, surface, scale, dpi, title, labels, icons, brushes })
        }
    }

    /// DIPs to physical pixels.
    pub fn px(&self, dip: f32) -> i32 {
        (dip * self.scale).round() as i32
    }

    pub fn size_px(&self) -> (i32, i32) {
        (self.surface.width, self.surface.height)
    }

    /// Turns the worker's pixels into D2D bitmaps, in item order. Returns how many there are.
    pub fn set_icons(&mut self, icons: Vec<std::result::Result<IconPixels, i32>>) -> usize {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: self.dpi,
            dpiY: self.dpi,
        };
        for (slot, icon) in self.icons.iter_mut().zip(icons) {
            *slot = icon.ok().and_then(|p| unsafe {
                let size = D2D_SIZE_U { width: p.width, height: p.height };
                self.target.CreateBitmap(size, Some(p.pixels.as_ptr().cast()), p.width * 4, &props).ok()
            });
        }
        self.icons.iter().flatten().count()
    }

    /// Drops every icon bitmap.
    pub fn release_icons(&mut self) {
        self.icons.iter_mut().for_each(|i| *i = None);
    }

    /// The item under client point (`x`, `y`) in physical pixels, when the nook is `height` DIPs tall.
    pub fn item_at(&self, x: i32, y: i32, height: f32) -> Option<usize> {
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        if y < HEADER || y >= height {
            return None;
        }
        (0..self.labels.len()).find(|&i| {
            let (cx, cy) = cell(i);
            (cx..cx + CELL_W).contains(&x) && (cy..cy + CELL_H).contains(&y)
        })
    }

    /// The centre of item `i`'s icon, as a client point in physical pixels.
    pub fn item_point(&self, i: usize) -> (i32, i32) {
        let (x, y) = cell(i);
        (self.px(x + CELL_W / 2.0), self.px(y + 6.0 + ICON_PX as f32 / self.scale / 2.0))
    }

    /// Draws the nook at `height` DIPs (header-only at `HEADER`) into the top of the DIB.
    pub fn draw(&self, height: f32) -> Result<()> {
        let t = &self.target;
        let b = &self.brushes;
        let frame = D2D1_ROUNDED_RECT { rect: rect(0.5, 0.5, WIDTH - 0.5, height - 0.5), radiusX: RADIUS, radiusY: RADIUS };
        unsafe {
            t.BeginDraw();
            t.PushAxisAlignedClip(&rect(0.0, 0.0, WIDTH, height), D2D1_ANTIALIAS_MODE_ALIASED);
            t.Clear(Some(&color(0)));
            t.FillRoundedRectangle(&frame, &b.body);

            // Header strip: the frame's shape clipped to the header, so its top corners are round (and its bottom
            // ones too, once rolled up).
            t.PushAxisAlignedClip(&rect(0.0, 0.0, WIDTH, HEADER.min(height)), D2D1_ANTIALIAS_MODE_ALIASED);
            t.FillRoundedRectangle(&frame, &b.header);
            t.PopAxisAlignedClip();
            t.DrawTextLayout(Vector2 { x: 12.0, y: 0.0 }, &self.title, &b.text, D2D1_DRAW_TEXT_OPTIONS_NONE);

            // The grid: every item is drawn; the clip leaves out what falls below the current height.
            if height > HEADER + 1.0 {
                t.PushAxisAlignedClip(&rect(1.0, HEADER, WIDTH - 1.0, height - 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
                let icon = ICON_PX as f32 / self.scale;
                for (i, label) in self.labels.iter().enumerate() {
                    let (x, y) = cell(i);
                    if let Some(bitmap) = &self.icons[i] {
                        // Whole physical pixels, so the icon is copied 1:1.
                        let px = ((x + (CELL_W - icon) / 2.0) * self.scale).round() / self.scale;
                        let py = ((y + 6.0) * self.scale).round() / self.scale;
                        let dest = rect(px, py, px + icon, py + icon);
                        t.DrawBitmap(bitmap, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    }
                    let origin = Vector2 { x: x + (CELL_W - LABEL_W) / 2.0, y: y + 6.0 + icon + 4.0 };
                    t.DrawTextLayout(origin, label, &b.text, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                t.PopAxisAlignedClip();
            }

            t.DrawRoundedRectangle(&frame, &b.edge, 1.0, None);
            t.PopAxisAlignedClip();
            t.EndDraw(None, None)
        }
    }

    /// Puts the top `height_px` rows of the DIB on screen as the window's content, at `pos`.
    pub fn push(&self, hwnd: HWND, pos: POINT, height_px: i32) -> bool {
        let size = SIZE { cx: self.surface.width, cy: height_px.clamp(1, self.surface.height) };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe { UpdateLayeredWindow(hwnd, std::ptr::null_mut(), &pos, &size, self.surface.dc, &src, 0, &blend, ULW_ALPHA) != 0 }
    }
}
