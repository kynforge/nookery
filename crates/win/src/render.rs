//! Drawing a nook on the CPU: a software Direct2D DC render target bound to a 32-bit top-down
//! DIB section (premultiplied BGRA), DirectWrite for text. The window puts the DIB on screen
//! with `UpdateLayeredWindow(ULW_ALPHA)`. Ported from the spike's `render.rs`, which was
//! measured; extended to everything 0.1.4's `NookWindow.xaml` and `Styles.xaml` show.
//!
//! No GPU device is ever made: the only render target is `D2D1_RENDER_TARGET_TYPE_SOFTWARE`
//! from `CreateDCRenderTarget`. Every rectangle comes from [`NookView`], so what is drawn is
//! what is hit. Drawing is in DIPs; the target carries the monitor's DPI.

use nookery_core::appearance::{self, Fill, NookStyle, Stroke, TitleFont};
use nookery_core::model::{Look, NookTint, Rect};
use nookery_core::view::{Argb, NookView, tints};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_POINT_2U, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED,
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES,
    D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Bitmap, ID2D1BitmapRenderTarget,
    ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush, ID2D1RenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_LINE_SPACING_METHOD_UNIFORM,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING,
    DWRITE_WORD_WRAPPING_EMERGENCY_BREAK, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{BOOL, HSTRING, w};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};

/// An icon's pixels from the shell helper: premultiplied BGRA, top row first, `width * 4`
/// bytes a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Where an item's icon comes from: `(path, px)` to pixels, or `None` while it isn't known
/// (the item then shows its label only).
pub type IconSource<'a> = &'a dyn Fn(&str, u32) -> Option<Arc<IconPixels>>;

// Colours, radii and lines come from `nookery_core::appearance`: a nook's look, colour,
// transparency and theme give its `NookStyle`. Fluent there is WPF's Fluent theme, which
// 0.1.4 ran.

const fn argb(v: u32) -> Argb {
    Argb {
        a: (v >> 24) as u8,
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

const BLACK: Argb = argb(0xFF00_0000);

// ---- the template's own numbers ----------------------------------------------------------------

const BUTTON_RADIUS: f32 = 4.0;
const FOLDER_GLYPH: &str = "\u{E8B7}";
const FOLDER_GLYPH_SIZE: f32 = 13.0;
const FOLDER_GLYPH_OPACITY: f32 = 0.75;
const CHEVRON_SIZE: f32 = 10.0;
const EMPTY_OPACITY: f32 = 0.6;
/// How strongly the drag-to-select box is washed with the accent.
const MARQUEE_FILL_OPACITY: f32 = 0.25;
/// A text halo (`NookStyle::text_halo`): the text drawn first in the halo's colour, a DIP
/// each way, each copy at this opacity, so the copies build a soft rim where they overlap.
/// Four extra text draws, no blur effect (the software target has none worth its cost).
const HALO_OFFSETS: [(f32, f32); 4] = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)];
const HALO_OPACITY: f32 = 0.5;
const TITLE_SIZE: f32 = 13.0;
const MONO_TITLE_SIZE: f32 = 12.5;
const MONO_FAMILY: &str = "Cascadia Mono";
/// A monospaced space is as wide as a letter, so a mono title's words look two spaces apart:
/// they are drawn with a four-per-em space instead (from the font fallback if need be).
const NARROW_SPACE: &str = "\u{2005}";
const SMALL_TITLE_SIZE: f32 = 12.0;
const LABEL_SIZE: f32 = 12.0;
const LABEL_LINE: f32 = nookery_core::view::LABEL_LINE_HEIGHT as f32;
const BANNER_SIZE: f32 = 11.5;
const BADGE_TEXT_SIZE: f32 = 10.0;
/// The overlay scrollbar, collapsed: a thin rounded thumb near the list's right edge.
const THUMB_WIDTH: f32 = 2.0;
const THUMB_RIGHT: f32 = 4.0;
const THUMB_INSET: f32 = 4.0;
const THUMB_MIN: f32 = 16.0;

fn color(c: Argb) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
}

fn d2d(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x as f32,
        top: r.y as f32,
        right: (r.x + r.width) as f32,
        bottom: (r.y + r.height) as f32,
    }
}

fn ltrb(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rounded(rect: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    }
}

fn inset(r: D2D_RECT_F, by: f32) -> D2D_RECT_F {
    ltrb(r.left + by, r.top + by, r.right - by, r.bottom - by)
}

fn intersects(a: D2D_RECT_F, b: D2D_RECT_F) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn io_err(e: windows::core::Error) -> io::Error {
    io::Error::other(e)
}

// ---- renderer ----------------------------------------------------------------------------------

/// Not `Send` or `Sync`: the marker below keeps a value on the thread that made it.
type ThreadBound = PhantomData<*const ()>;

/// The factories and text formats, shared by every nook on one thread. The Direct2D factory
/// is single-threaded, so a renderer (and its surfaces and icons) stays on its thread:
///
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<nookery_win::render::Renderer>();
/// ```
/// ```compile_fail
/// fn sync<T: Sync>() {}
/// sync::<nookery_win::render::Renderer>();
/// ```
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<nookery_win::render::Surface>();
/// ```
/// ```compile_fail
/// fn send<T: Send>() {}
/// send::<nookery_win::render::Icons>();
/// ```
pub struct Renderer {
    /// The Direct2D factory, shared with the surfaces made from it.
    shared: Rc<Shared>,
    dwrite: IDWriteFactory,
    title: IDWriteTextFormat,
    title_mono: IDWriteTextFormat,
    /// The family `title_mono` uses: Cascadia Mono, or Segoe UI where it isn't installed.
    mono_family: String,
    title_small: IDWriteTextFormat,
    label: IDWriteTextFormat,
    banner: IDWriteTextFormat,
    button: IDWriteTextFormat,
    empty: IDWriteTextFormat,
    badge: IDWriteTextFormat,
    folder_glyph: IDWriteTextFormat,
    chevron: IDWriteTextFormat,
    notice_title: IDWriteTextFormat,
    notice_body: IDWriteTextFormat,
    _thread: ThreadBound,
}

struct FormatSpec {
    family: HSTRING,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    align: DWRITE_TEXT_ALIGNMENT,
    centre_vertically: bool,
    wrapping: DWRITE_WORD_WRAPPING,
    ellipsis: bool,
}

impl Renderer {
    pub fn new() -> io::Result<Renderer> {
        Renderer::with_mono_family(MONO_FAMILY)
    }

    /// As [`new`](Self::new), with `family` in place of Cascadia Mono for the monospaced
    /// title, so tests can check the fallback (development use only).
    #[doc(hidden)]
    pub fn with_mono_family(family: &str) -> io::Result<Renderer> {
        unsafe {
            let shared = Rc::new(Shared::default());
            shared.factory()?;
            let dwrite: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(io_err)?;
            // 0.1.4's IconFont: "Segoe Fluent Icons, Segoe MDL2 Assets". DirectWrite takes one
            // family, so pick the first that is installed (Windows 10 has only MDL2).
            let icon_font = if has_family(&dwrite, "Segoe Fluent Icons") {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            };
            let ui = HSTRING::from("Segoe UI");
            let icons = HSTRING::from(icon_font);
            // Neon's title: Cascadia Mono, which Windows 11 ships with Terminal; else Segoe UI.
            let mono_family = if has_family(&dwrite, family) {
                family
            } else {
                "Segoe UI"
            };
            let mono = HSTRING::from(mono_family);
            let make = |spec: FormatSpec| -> io::Result<IDWriteTextFormat> {
                let f = dwrite
                    .CreateTextFormat(
                        &spec.family,
                        None::<&IDWriteFontCollection>,
                        spec.weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        spec.size,
                        w!(""),
                    )
                    .map_err(io_err)?;
                f.SetTextAlignment(spec.align).map_err(io_err)?;
                f.SetParagraphAlignment(if spec.centre_vertically {
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER
                } else {
                    DWRITE_PARAGRAPH_ALIGNMENT_NEAR
                })
                .map_err(io_err)?;
                f.SetWordWrapping(spec.wrapping).map_err(io_err)?;
                if spec.ellipsis {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let sign = dwrite.CreateEllipsisTrimmingSign(&f).map_err(io_err)?;
                    f.SetTrimming(&trimming, &sign).map_err(io_err)?;
                }
                Ok(f)
            };
            let spec = |family: &HSTRING, size, weight| FormatSpec {
                family: family.clone(),
                size,
                weight,
                align: DWRITE_TEXT_ALIGNMENT_CENTER,
                centre_vertically: true,
                wrapping: DWRITE_WORD_WRAPPING_NO_WRAP,
                ellipsis: false,
            };

            let title = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                ellipsis: true,
                ..spec(&ui, TITLE_SIZE, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            })?;
            let title_mono = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                ellipsis: true,
                ..spec(&mono, MONO_TITLE_SIZE, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            })?;
            let title_small = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                ellipsis: true,
                ..spec(&ui, SMALL_TITLE_SIZE, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            })?;
            // Labels: centred, wrapped (a word too long for a line is broken, as Explorer
            // does), two lines of 16 (`LineHeight="16"`, `MaxHeight="32"`), ellipsis.
            let label = make(FormatSpec {
                centre_vertically: false,
                wrapping: DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
                ellipsis: true,
                ..spec(&ui, LABEL_SIZE, DWRITE_FONT_WEIGHT_NORMAL)
            })?;
            label
                .SetLineSpacing(
                    DWRITE_LINE_SPACING_METHOD_UNIFORM,
                    LABEL_LINE,
                    LABEL_LINE * 0.8,
                )
                .map_err(io_err)?;
            let banner = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                wrapping: DWRITE_WORD_WRAPPING_WRAP,
                ..spec(&ui, BANNER_SIZE, DWRITE_FONT_WEIGHT_NORMAL)
            })?;
            let button = make(FormatSpec {
                ellipsis: true,
                ..spec(&ui, LABEL_SIZE, DWRITE_FONT_WEIGHT_NORMAL)
            })?;
            // The empty text wraps and ends in an ellipsis inside the list.
            let empty = make(FormatSpec {
                wrapping: DWRITE_WORD_WRAPPING_WRAP,
                ellipsis: true,
                ..spec(&ui, LABEL_SIZE, DWRITE_FONT_WEIGHT_NORMAL)
            })?;
            let badge = make(spec(&ui, BADGE_TEXT_SIZE, DWRITE_FONT_WEIGHT_BOLD))?;
            let folder_glyph = make(spec(&icons, FOLDER_GLYPH_SIZE, DWRITE_FONT_WEIGHT_NORMAL))?;
            let chevron = make(spec(&icons, CHEVRON_SIZE, DWRITE_FONT_WEIGHT_NORMAL))?;
            // A notice: its title one line of 13 px SemiBold, its body 12 px wrapped, both
            // ending in an ellipsis when they don't fit.
            let notice_title = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                centre_vertically: false,
                ellipsis: true,
                ..spec(&ui, TITLE_SIZE, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            })?;
            let notice_body = make(FormatSpec {
                align: DWRITE_TEXT_ALIGNMENT_LEADING,
                centre_vertically: false,
                wrapping: DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
                ellipsis: true,
                ..spec(&ui, LABEL_SIZE, DWRITE_FONT_WEIGHT_NORMAL)
            })?;
            Ok(Renderer {
                shared,
                dwrite,
                title,
                title_mono,
                title_small,
                mono_family: mono_family.to_owned(),
                label,
                banner,
                button,
                empty,
                badge,
                folder_glyph,
                chevron,
                notice_title,
                notice_body,
                _thread: PhantomData,
            })
        }
    }

    /// The family Neon's monospaced title is drawn in.
    pub fn mono_family(&self) -> &str {
        &self.mono_family
    }

    /// A surface of `width_px` x `height_px` physical pixels at `dpi`. Make a new one when the
    /// window's size or DPI changes. A zero width or height gives a surface that draws
    /// nothing.
    pub fn surface(&self, width_px: u32, height_px: u32, dpi: u32) -> io::Result<Surface> {
        Surface::new(&self.shared, width_px, height_px, dpi)
    }

    /// Measures the banner's text at [`NookView::banner_text_width`] and gives the height to
    /// the view, so its layout uses the real height. Call after the items, the size or the
    /// banner text change, before [`draw`](Self::draw) (which only reads the view).
    pub fn measure_banner(&self, view: &mut NookView) -> io::Result<()> {
        let Some(text) = view.banner() else {
            return Ok(());
        };
        let width = view.banner_text_width() as f32;
        let metrics = unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&wide(&text), &self.banner, width, f32::MAX)
                .map_err(io_err)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).map_err(io_err)?;
            m
        };
        view.set_banner_text_height(f64::from(metrics.height));
        Ok(())
    }

    /// Draws `view` into `s`. Icons come from `icons` (bitmaps already made for this surface)
    /// or else from `icon_source`; an icon that isn't there yet draws nothing.
    ///
    /// Any `Err` (including Direct2D's `D2DERR_RECREATE_TARGET`) means the surface can't be
    /// trusted: drop the `Surface` and the `Icons` and make new ones before drawing again.
    pub fn draw(
        &self,
        s: &mut Surface,
        view: &NookView,
        icons: &mut Icons,
        icon_source: IconSource,
    ) -> io::Result<()> {
        let (Some(target), Some(brush)) = (s.target.clone(), s.brush.clone()) else {
            return Ok(()); // a zero-size surface
        };
        icons.bind(s.id);
        let frame = s.frame.get() + 1;
        s.frame.set(frame);
        icons.frame = frame;
        let style = appearance::style(view.nook(), view.dark());
        let result = unsafe {
            target.BeginDraw();
            let paint = Paint {
                target: &target,
                solid: &brush,
                gradients: &s.gradients,
                failed: RefCell::new(None),
            };
            let drawn = self.draw_nook(s, &paint, &style, view, icons, icon_source);
            let drawn = match paint.failed.into_inner() {
                Some(e) => drawn.and(Err(e)),
                None => drawn,
            };
            let ended = target.EndDraw(None, None).map_err(io_err);
            // The DIB is read straight from memory: make sure GDI has finished with it.
            GdiFlush();
            drawn.and(ended)
        };
        // Keep the bitmaps of the icons on show; the rest are made again if they come back.
        icons.bitmaps.retain(|_, b| b.seen == frame);
        // And the words.
        s.texts.borrow_mut().retain(|_, t| t.seen == frame);
        // And the gradients this draw used.
        s.gradients.borrow_mut().retain(|g| g.used);
        for g in s.gradients.borrow_mut().iter_mut() {
            g.used = false;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_nook(
        &self,
        s: &Surface,
        p: &Paint,
        style: &NookStyle,
        view: &NookView,
        icons: &mut Icons,
        icon_source: IconSource,
    ) -> io::Result<()> {
        let t = p.target;
        let nook = view.nook();
        // The banner and notices keep Fluent's colours and buttons in every look.
        let fluent = appearance::style_for(Look::Fluent, NookTint::None, None, 0, view.dark());
        let fluent_text = fluent.text;
        let (w, h) = (view.width() as f32, view.height() as f32);
        let mut failed = Ok(());
        unsafe {
            t.Clear(Some(&color(argb(0))));
            let drawable = w > 0.0 && h > 0.0; // false for NaN too
            if !drawable {
                return Ok(());
            }
            let whole = ltrb(0.0, 0.0, w, h);
            t.PushAxisAlignedClip(&whole, D2D1_ANTIALIAS_MODE_ALIASED);

            // The glass inside the edge, and its rounded inner shape for clipping strips.
            let radius = style.radius;
            let edge = style.edge_width;
            let inner_rect = inset(whole, edge);
            let inner = rounded(inner_rect, (radius - edge).max(0.0));
            let fill = |f: Fill| p.fill(f, inner_rect);
            t.FillRoundedRectangle(&inner, &fill(style.body));

            // Title strip: the inner shape clipped to the title row, so its top corners are
            // round (and its bottom ones too once rolled up).
            let title = d2d(view.title_rect());
            t.PushAxisAlignedClip(&title, D2D1_ANTIALIAS_MODE_ALIASED);
            if let Some(strip) = style.title {
                t.FillRoundedRectangle(&inner, &fill(strip));
            }
            if let Some(g) = view.folder_glyph_rect() {
                let b = p.solid(style.text, FOLDER_GLYPH_OPACITY * style.title_opacity);
                self.text(t, FOLDER_GLYPH, &self.folder_glyph, d2d(g), &b);
            }
            let format = match style.title_font {
                TitleFont::SegoeSemiBold13 => &self.title,
                TitleFont::MonoSemiBold12_5 => &self.title_mono,
                TitleFont::SegoeSemiBold12 => &self.title_small,
            };
            let title_text = d2d(view.title_text_rect());
            let narrowed;
            let words: &str = if style.title_font == TitleFont::MonoSemiBold12_5
                && self.mono_family == MONO_FAMILY
                && nook.title.contains(' ')
            {
                narrowed = nook.title.replace(' ', NARROW_SPACE);
                &narrowed
            } else {
                &nook.title
            };
            let key = TextKey {
                format: match style.title_font {
                    TitleFont::SegoeSemiBold13 => TextFormat::Title,
                    TitleFont::MonoSemiBold12_5 => TextFormat::MonoTitle,
                    TitleFont::SegoeSemiBold12 => TextFormat::SmallTitle,
                },
                size: (
                    title_text.right - title_text.left,
                    title_text.bottom - title_text.top,
                ),
                ink: (packed(style.text), style.title_opacity),
                halo: style.text_halo.map(packed),
                fraction: (0.0, 0.0),
            };
            let drawn = self.cached_text(s, p, TITLE_SLOT, words, key, title_text, |rt, o| {
                let at = |dx: f32, dy: f32| {
                    ltrb(
                        title_text.left + o.x + dx,
                        title_text.top + o.y + dy,
                        title_text.right + o.x + dx,
                        title_text.bottom + o.y + dy,
                    )
                };
                if let Some(halo) = style.text_halo {
                    let b = p.solid(halo, HALO_OPACITY);
                    for (dx, dy) in HALO_OFFSETS {
                        self.text(rt, words, format, at(dx, dy), &b);
                    }
                }
                let b = p.solid(style.text, style.title_opacity);
                self.text(rt, words, format, at(0.0, 0.0), &b);
                Ok(())
            });
            if let Err(e) = drawn {
                p.failed.borrow_mut().get_or_insert(e);
            }
            let b = p.solid(style.text, style.chevron_opacity);
            let chevron = view.chevron_glyph().to_string();
            self.text(t, &chevron, &self.chevron, d2d(view.chevron_rect()), &b);
            t.PopAxisAlignedClip();

            // The line under the title, while the list shows.
            let list = d2d(view.list_rect());
            if let Some(rule) = style.title_rule
                && list.bottom > list.top
            {
                let r = ltrb(
                    rule.inset,
                    title.bottom,
                    w - rule.inset,
                    title.bottom + rule.thickness,
                );
                if r.right > r.left {
                    t.FillRectangle(&r, &p.fill(rule.fill, r));
                }
            }

            // The list.
            let viewport = d2d(view.viewport());
            if viewport.right > viewport.left && viewport.bottom > viewport.top {
                t.PushAxisAlignedClip(&viewport, D2D1_ANTIALIAS_MODE_ALIASED);
                // An error doesn't leave early: the clips are popped and the frame ended first.
                failed = self.draw_items(s, p, style, view, icons, icon_source);
                // The drag-to-select box: the accent, washed inside and solid at the edge.
                if let Some(m) = view.marquee_rect() {
                    let accent = tints::accent(view.dark());
                    let r = d2d(m);
                    t.FillRectangle(&r, &p.solid(accent, MARQUEE_FILL_OPACITY));
                    if r.right - r.left > 1.0 && r.bottom - r.top > 1.0 {
                        t.DrawRectangle(&inset(r, 0.5), &p.solid(accent, 1.0), 1.0, None);
                    }
                }
                t.PopAxisAlignedClip();
            }
            if let Some(text) = view.empty_text()
                && list.bottom > list.top
            {
                t.PushAxisAlignedClip(&list, D2D1_ANTIALIAS_MODE_ALIASED);
                let b = p.solid(style.text, EMPTY_OPACITY);
                self.text(t, text, &self.empty, list, &b);
                t.PopAxisAlignedClip();
            }
            if view.max_scroll() > 0.0 {
                let track_top = list.top + THUMB_INSET;
                let track = (list.bottom - THUMB_INSET) - track_top;
                let content = view.content_height() as f32;
                let thumb = (track * view.viewport().height as f32 / content)
                    .max(THUMB_MIN)
                    .min(track);
                let top = track_top + (track - thumb) * (view.scroll() / view.max_scroll()) as f32;
                let right = list.right - THUMB_RIGHT;
                if thumb > 0.0 {
                    let r = ltrb(right - THUMB_WIDTH, top, right, top + thumb);
                    t.FillRoundedRectangle(
                        &rounded(r, THUMB_WIDTH / 2.0),
                        &p.solid(style.thumb, 1.0),
                    );
                }
            }

            // The banner: the amber wash (clipped to the inner shape, so its bottom corners
            // are round), its note and its "Hide them" button. Fluent's colours in every look.
            if let (Some(b), Some(note)) = (view.banner_rect(), view.banner()) {
                t.PushAxisAlignedClip(&d2d(b), D2D1_ANTIALIAS_MODE_ALIASED);
                t.FillRoundedRectangle(&inner, &p.solid(tints::BANNER, 1.0));
                if let Some(r) = view.banner_text_rect() {
                    self.text(t, &note, &self.banner, d2d(r), &p.solid(fluent_text, 1.0));
                }
                if let Some(r) = view.banner_button_rect() {
                    let r = d2d(r);
                    self.button(p, &fluent, r);
                    let label = nookery_core::view::BANNER_BUTTON_TEXT;
                    self.text(t, label, &self.button, r, &p.solid(fluent_text, 1.0));
                }
                t.PopAxisAlignedClip();
            }

            // A notice, over the list and the banner: a more opaque panel in the body's tint
            // (clipped to the inner shape, so its bottom corners are round), its title, its
            // body and its buttons, the primary one accented. Fluent's colours in every look.
            if let (Some(panel), Some(notice)) = (view.notice_rect(), view.notice()) {
                let pr = d2d(panel);
                if pr.right > pr.left && pr.bottom > pr.top {
                    t.PushAxisAlignedClip(&pr, D2D1_ANTIALIAS_MODE_ALIASED);
                    t.FillRoundedRectangle(
                        &inner,
                        &p.solid(tints::notice(nook.tint, view.dark()), 1.0),
                    );
                    let words = p.solid(fluent_text, 1.0);
                    if let Some(r) = view.notice_title_rect() {
                        self.clipped_text(t, &notice.title, &self.notice_title, d2d(r), &words);
                    }
                    if let Some(r) = view.notice_body_rect() {
                        self.clipped_text(t, &notice.body, &self.notice_body, d2d(r), &words);
                    }
                    for (i, label) in notice.buttons.iter().enumerate() {
                        let Some(r) = view.notice_button_rect(i) else {
                            continue;
                        };
                        let r = d2d(r);
                        let ink = if Some(i) == notice.accent {
                            t.FillRoundedRectangle(
                                &rounded(r, BUTTON_RADIUS),
                                &p.solid(tints::accent(view.dark()), 1.0),
                            );
                            tints::on_accent(view.dark())
                        } else {
                            self.button(p, &fluent, r);
                            fluent_text
                        };
                        self.clipped_text(t, label, &self.button, r, &p.solid(ink, 1.0));
                    }
                    t.PopAxisAlignedClip();
                }
            }

            // The glow inside the edge, then the edge, over everything.
            if let Some(g) = style.glow
                && g.width > 0.0
            {
                let by = g.inset + g.width / 2.0;
                let shape = rounded(inset(whole, by), (radius - by).max(0.0));
                if let Some(b) = p.stroke(g.stroke, whole) {
                    t.DrawRoundedRectangle(&shape, &b, g.width, None);
                }
            }
            if edge > 0.0
                && let Some(b) = p.stroke(style.edge, whole)
            {
                let by = edge / 2.0;
                let shape = rounded(inset(whole, by), (radius - by).max(0.0));
                t.DrawRoundedRectangle(&shape, &b, edge, None);
            }
            t.PopAxisAlignedClip();
        }
        failed
    }

    /// A Fluent button's fill and border (the banner's, and a notice's plain ones): `fluent`
    /// is the Fluent look's style.
    unsafe fn button(&self, p: &Paint, fluent: &NookStyle, r: D2D_RECT_F) {
        unsafe {
            p.target
                .FillRoundedRectangle(&rounded(r, BUTTON_RADIUS), &p.solid(fluent.button, 1.0));
            p.target.DrawRoundedRectangle(
                &rounded(inset(r, 0.5), BUTTON_RADIUS - 0.5),
                &p.solid(fluent.button_border, 1.0),
                1.0,
                None,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_items(
        &self,
        s: &Surface,
        p: &Paint,
        style: &NookStyle,
        view: &NookView,
        icons: &mut Icons,
        icon_source: IconSource,
    ) -> io::Result<()> {
        let t = p.target;
        let radius = style.item_radius;
        let mut failed = Ok(());
        let viewport = d2d(view.viewport());
        let scale = s.dpi as f32 / 96.0;
        let icon_px = (view.metrics().icon_pixels as f32 * scale).round().max(1.0) as u32;
        for (i, item) in view.items().iter().enumerate() {
            let cell = d2d(view.item_rect(i));
            if !intersects(cell, viewport) {
                continue;
            }
            unsafe {
                // Highlight: selected wins over hover (the later trigger in `NookItem`).
                let shape = rounded(cell, radius);
                if view.is_selected(i) {
                    t.FillRoundedRectangle(&shape, &p.solid(style.selected, 1.0));
                    if let Some(border) = style.selected_border {
                        t.DrawRoundedRectangle(
                            &rounded(inset(cell, 0.5), radius - 0.5),
                            &p.solid(border, 1.0),
                            1.0,
                            None,
                        );
                    }
                } else if view.hovered() == Some(i) {
                    t.FillRoundedRectangle(&shape, &p.solid(style.hover, 1.0));
                }
                if s.focus_visible && view.focused() == Some(i) {
                    // Fluent's focus visual: a 2 px outer stroke and a 1 px inner one.
                    t.DrawRoundedRectangle(
                        &rounded(inset(cell, 1.0), radius - 1.0),
                        &p.solid(style.focus_outer, 1.0),
                        2.0,
                        None,
                    );
                    t.DrawRoundedRectangle(
                        &rounded(inset(cell, 2.5), (radius - 2.5).max(0.0)),
                        &p.solid(style.focus_inner, 1.0),
                        1.0,
                        None,
                    );
                }

                // The icon, on whole physical pixels so it is copied 1:1.
                let path = item.info.path.as_str();
                let bitmap = match icons.bitmaps.get_mut(path) {
                    Some(b) if b.px == icon_px => {
                        b.seen = icons.frame;
                        Some(b.bitmap.clone())
                    }
                    _ => icon_source(path, icon_px)
                        .and_then(|p| s.bitmap(&p))
                        .inspect(|b| {
                            let entry = IconBitmap {
                                px: icon_px,
                                bitmap: b.clone(),
                                seen: icons.frame,
                            };
                            icons.bitmaps.insert(path.to_owned(), entry);
                        }),
                };
                if let Some(bitmap) = bitmap {
                    let r = view.icon_rect(i);
                    let size = bitmap.GetPixelSize();
                    let box_px = icon_px as f32;
                    // `Stretch="Uniform"` in the icon's square.
                    let fit =
                        (box_px / size.width.max(1) as f32).min(box_px / size.height.max(1) as f32);
                    let (dw, dh) = (
                        (size.width as f32 * fit).round(),
                        (size.height as f32 * fit).round(),
                    );
                    let x = ((r.x as f32 * scale).round() + ((box_px - dw) / 2.0).round()) / scale;
                    let y = ((r.y as f32 * scale).round() + ((box_px - dh) / 2.0).round()) / scale;
                    let dest = ltrb(x, y, x + dw / scale, y + dh / scale);
                    t.DrawBitmap(
                        &bitmap,
                        Some(&dest),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                }

                if item.still_on_desktop {
                    let b = d2d(view.badge_rect(i));
                    let (rx, ry) = ((b.right - b.left) / 2.0, (b.bottom - b.top) / 2.0);
                    let ellipse = D2D1_ELLIPSE {
                        point: Vector2 {
                            x: b.left + rx,
                            y: b.top + ry,
                        },
                        radiusX: rx,
                        radiusY: ry,
                    };
                    t.FillEllipse(&ellipse, &p.solid(tints::BADGE, 1.0));
                    self.text(t, "!", &self.badge, b, &p.solid(BLACK, 1.0));
                }

                // The label, drawn once into a bitmap and copied from it while it is unchanged.
                let label = d2d(view.label_rect(i));
                let key = TextKey {
                    format: TextFormat::Label,
                    size: (label.right - label.left, label.bottom - label.top),
                    ink: (packed(style.text), 1.0),
                    halo: style.text_halo.map(packed),
                    fraction: (0.0, 0.0),
                };
                let name = item.info.name.as_str();
                let drawn = self.cached_text(s, p, path, name, key, label, |rt, o| {
                    let layout = self
                        .dwrite
                        .CreateTextLayout(
                            &wide(name),
                            &self.label,
                            label.right - label.left,
                            label.bottom - label.top,
                        )
                        .map_err(io_err)?;
                    if let Some(halo) = style.text_halo {
                        let b = p.solid(halo, HALO_OPACITY);
                        for (dx, dy) in HALO_OFFSETS {
                            rt.DrawTextLayout(
                                point(label.left + o.x + dx, label.top + o.y + dy),
                                &layout,
                                &b,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            );
                        }
                    }
                    rt.DrawTextLayout(
                        point(label.left + o.x, label.top + o.y),
                        &layout,
                        &p.solid(style.text, 1.0),
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                    Ok(())
                });
                if let Err(e) = drawn {
                    // Keep drawing; the caller pops the clips and ends the frame.
                    failed = Err(e);
                }
            }
        }
        failed
    }

    /// Draws words that `draw` paints inside `area` (DIPs) from a bitmap of them kept on the
    /// surface under `slot`, made again only when `text` or `key` changes. The bitmap sits on
    /// whole pixels with the words at their own fraction of a pixel, so it copies 1:1 and they
    /// land exactly where `draw` would have put them. Drawing the same words again and again
    /// is what makes Direct2D's factory grow its glyph cache; a bitmap draws them once.
    #[allow(clippy::too_many_arguments)]
    unsafe fn cached_text(
        &self,
        s: &Surface,
        p: &Paint,
        slot: &str,
        text: &str,
        mut key: TextKey,
        area: D2D_RECT_F,
        draw: impl FnOnce(&ID2D1RenderTarget, Vector2) -> io::Result<()>,
    ) -> io::Result<()> {
        if text.is_empty() || area.right <= area.left || area.bottom <= area.top {
            return Ok(());
        }
        let scale = s.dpi as f32 / 96.0;
        let (x, y) = (
            (area.left - TEXT_MARGIN) * scale,
            (area.top - TEXT_MARGIN) * scale,
        );
        let (x0, y0) = (x.floor(), y.floor());
        let x1 = ((area.right + TEXT_MARGIN) * scale).ceil();
        let y1 = ((area.bottom + TEXT_MARGIN) * scale).ceil();
        key.fraction = (x - x0, y - y0);
        let (w, h) = ((x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32);
        let mut texts = s.texts.borrow_mut();
        let bitmap = match texts.get_mut(slot) {
            Some(t) if t.key == key && t.text == text && t.size == (w, h) => {
                t.seen = s.frame.get();
                t.bitmap.clone()
            }
            _ => {
                let bitmap = unsafe { self.make_text(s, p, (x0, y0), (w, h), draw)? };
                s.owner.texts.set(s.owner.texts.get().saturating_add(1));
                texts.insert(
                    slot.to_owned(),
                    TextBitmap {
                        text: text.to_owned(),
                        key,
                        size: (w, h),
                        bitmap: bitmap.clone(),
                        seen: s.frame.get(),
                    },
                );
                bitmap
            }
        };
        drop(texts);
        let dest = ltrb(
            x0 / scale,
            y0 / scale,
            (x0 + w as f32) / scale,
            (y0 + h as f32) / scale,
        );
        unsafe {
            p.target.DrawBitmap(
                &bitmap,
                Some(&dest),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
            );
        }
        Ok(())
    }

    /// Runs `draw` on the surface's scratch target, moved so that physical pixel `at` is its
    /// origin, and copies the `size` pixels it painted into a new bitmap of the surface.
    unsafe fn make_text(
        &self,
        s: &Surface,
        p: &Paint,
        at: (f32, f32),
        size: (u32, u32),
        draw: impl FnOnce(&ID2D1RenderTarget, Vector2) -> io::Result<()>,
    ) -> io::Result<ID2D1Bitmap> {
        let scale = s.dpi as f32 / 96.0;
        let scratch = s.scratch(p.target, size)?;
        let rt: &ID2D1RenderTarget = &scratch;
        let drawn = unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(argb(0))));
            // Where the target's origin falls on the scratch target, in DIPs.
            let drawn = draw(rt, point(-at.0 / scale, -at.1 / scale));
            let ended = rt.EndDraw(None, None).map_err(io_err);
            drawn.and(ended)
        };
        drawn?;
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: s.dpi as f32,
                dpiY: s.dpi as f32,
            };
            let bitmap = p
                .target
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size.0,
                        height: size.1,
                    },
                    None,
                    0,
                    &props,
                )
                .map_err(io_err)?;
            bitmap
                .CopyFromRenderTarget(
                    Some(&D2D_POINT_2U { x: 0, y: 0 }),
                    rt,
                    Some(&D2D_RECT_U {
                        left: 0,
                        top: 0,
                        right: size.0,
                        bottom: size.1,
                    }),
                )
                .map_err(io_err)?;
            Ok(bitmap)
        }
    }

    /// As [`text`](Self::text), cut off at the rectangle's edges.
    unsafe fn clipped_text(
        &self,
        t: &ID2D1RenderTarget,
        text: &str,
        format: &IDWriteTextFormat,
        r: D2D_RECT_F,
        brush: &ID2D1Brush,
    ) {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        unsafe {
            t.DrawText(
                &wide(text),
                format,
                &r,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    unsafe fn text(
        &self,
        t: &ID2D1RenderTarget,
        text: &str,
        format: &IDWriteTextFormat,
        r: D2D_RECT_F,
        brush: &ID2D1Brush,
    ) {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        unsafe {
            t.DrawText(
                &wide(text),
                format,
                &r,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

fn has_family(dwrite: &IDWriteFactory, name: &str) -> bool {
    unsafe {
        let mut fonts: Option<IDWriteFontCollection> = None;
        if dwrite.GetSystemFontCollection(&mut fonts, false).is_err() {
            return false;
        }
        let Some(fonts) = fonts else { return false };
        let (mut index, mut exists) = (0u32, BOOL(0));
        fonts
            .FindFamilyName(&HSTRING::from(name), &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

// ---- words -------------------------------------------------------------------------------------

/// Room around words' box for the halo's offsets and glyphs that overhang it, in DIPs.
const TEXT_MARGIN: f32 = 2.0;
/// The title's slot among a surface's words (labels use their item's path, never empty).
const TITLE_SLOT: &str = "";
/// Text bitmaps a factory may make before it is let go once no surface needs it, which
/// drops the glyph cache Direct2D grows for words drawn again and again.
const TEXTS_PER_FACTORY: u32 = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextFormat {
    Title,
    MonoTitle,
    SmallTitle,
    Label,
}

/// Everything besides the words that changes how a text bitmap looks.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TextKey {
    format: TextFormat,
    /// The box's width and height, in DIPs.
    size: (f32, f32),
    /// The colour and opacity.
    ink: (u32, f32),
    halo: Option<u32>,
    /// Where the box falls within a physical pixel.
    fraction: (f32, f32),
}

struct TextBitmap {
    text: String,
    key: TextKey,
    /// In physical pixels.
    size: (u32, u32),
    bitmap: ID2D1Bitmap,
    /// The surface's frame that last drew it.
    seen: u64,
}

/// What a renderer and its surfaces share: the Direct2D factory, made when a surface needs it
/// and let go when the last surface goes after it drew many words (see `TEXTS_PER_FACTORY`).
#[derive(Default)]
struct Shared {
    factory: RefCell<Option<ID2D1Factory>>,
    /// Surfaces alive.
    live: Cell<usize>,
    /// Text bitmaps made with the factory.
    texts: Cell<u32>,
}

impl Shared {
    fn factory(&self) -> io::Result<ID2D1Factory> {
        let mut f = self.factory.borrow_mut();
        if let Some(f) = &*f {
            return Ok(f.clone());
        }
        let made: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(io_err)?;
        self.texts.set(0);
        *f = Some(made.clone());
        Ok(made)
    }
}

// ---- paint -------------------------------------------------------------------------------------

/// One draw's brushes: the surface's solid brush, set for each use, and its gradients, made
/// once for the surface and kept while they are used. A gradient that can't be made paints in
/// its first colour, and the draw reports the error (so the surface is made again).
struct Paint<'a> {
    target: &'a ID2D1DCRenderTarget,
    solid: &'a ID2D1SolidColorBrush,
    gradients: &'a RefCell<Vec<GradientBrush>>,
    failed: RefCell<Option<io::Error>>,
}

/// A two-stop linear gradient brush on one surface's target.
struct GradientBrush {
    stops: (u32, u32),
    brush: ID2D1LinearGradientBrush,
    used: bool,
}

fn packed(c: Argb) -> u32 {
    u32::from_be_bytes([c.a, c.r, c.g, c.b])
}

fn point(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

impl Paint<'_> {
    /// The solid brush in `c` at `opacity`. Set it again before each use.
    fn solid(&self, c: Argb, opacity: f32) -> ID2D1Brush {
        unsafe {
            self.solid.SetColor(&color(c));
            self.solid.SetOpacity(opacity);
        }
        let b: &ID2D1Brush = self.solid;
        b.clone()
    }

    /// A fill over `area`: a gradient runs from its top-left corner to its bottom-right.
    fn fill(&self, f: Fill, area: D2D_RECT_F) -> ID2D1Brush {
        match f {
            Fill::Solid(c) => self.solid(c, 1.0),
            Fill::Linear { from, to } => self.gradient(
                from,
                to,
                point(area.left, area.top),
                point(area.right, area.bottom),
            ),
        }
    }

    /// A line around `frame`: a vertical gradient runs from its top to its bottom, a linear one
    /// from its top-left corner to its bottom-right. `None` draws no line.
    fn stroke(&self, s: Stroke, frame: D2D_RECT_F) -> Option<ID2D1Brush> {
        Some(match s {
            Stroke::None => return None,
            Stroke::Solid(c) => self.solid(c, 1.0),
            Stroke::Vertical { top, bottom } => self.gradient(
                top,
                bottom,
                point(frame.left, frame.top),
                point(frame.left, frame.bottom),
            ),
            Stroke::Linear { from, to } => self.gradient(
                from,
                to,
                point(frame.left, frame.top),
                point(frame.right, frame.bottom),
            ),
        })
    }

    fn gradient(&self, from: Argb, to: Argb, start: Vector2, end: Vector2) -> ID2D1Brush {
        let stops = (packed(from), packed(to));
        let mut cache = self.gradients.borrow_mut();
        let index = match cache.iter().position(|g| g.stops == stops) {
            Some(i) => i,
            None => match self.make_gradient(from, to) {
                Ok(brush) => {
                    cache.push(GradientBrush {
                        stops,
                        brush,
                        used: false,
                    });
                    cache.len() - 1
                }
                Err(e) => {
                    self.failed.borrow_mut().get_or_insert(e);
                    drop(cache);
                    return self.solid(from, 1.0);
                }
            },
        };
        let g = &mut cache[index];
        g.used = true;
        unsafe {
            g.brush.SetStartPoint(start);
            g.brush.SetEndPoint(end);
        }
        let b: &ID2D1Brush = &g.brush;
        b.clone()
    }

    fn make_gradient(&self, from: Argb, to: Argb) -> io::Result<ID2D1LinearGradientBrush> {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: color(from),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: color(to),
            },
        ];
        unsafe {
            let collection = self
                .target
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .map_err(io_err)?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: point(0.0, 0.0),
                endPoint: point(1.0, 1.0),
            };
            self.target
                .CreateLinearGradientBrush(&props, None, &collection)
                .map_err(io_err)
        }
    }
}

// ---- surface -----------------------------------------------------------------------------------

static NEXT_SURFACE: AtomicU64 = AtomicU64::new(1);

/// A 32-bit top-down DIB section selected into a memory DC.
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Dib {
    fn new(width: i32, height: i32) -> io::Result<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return Err(io::Error::last_os_error());
            }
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
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                let e = io::Error::last_os_error();
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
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
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// A DIB section and memory DC with a software Direct2D target bound to it at one DPI:
/// premultiplied BGRA, top row first, ready for `UpdateLayeredWindow`.
pub struct Surface {
    /// The gradients its looks use, made on its target and dropped with it.
    gradients: RefCell<Vec<GradientBrush>>,
    /// The words it shows, as bitmaps of its target, by slot (see `Renderer::cached_text`).
    texts: RefCell<HashMap<String, TextBitmap>>,
    /// Where text bitmaps are drawn before they are copied out.
    scratch: RefCell<Option<(ID2D1BitmapRenderTarget, (u32, u32))>>,
    /// Draws so far.
    frame: Cell<u64>,
    // Declared (and so dropped) before the DIB it is bound to. `None` for a zero-size
    // surface, which draws nothing.
    target: Option<ID2D1DCRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    dib: Dib,
    id: u64,
    width: u32,
    height: u32,
    dpi: u32,
    focus_visible: bool,
    owner: Rc<Shared>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        let live = self.owner.live.get().saturating_sub(1);
        self.owner.live.set(live);
        if live == 0 && self.owner.texts.get() >= TEXTS_PER_FACTORY {
            // The factory goes once this surface's own resources (its fields) have.
            self.owner.factory.borrow_mut().take();
        }
    }
}

impl Surface {
    fn new(owner: &Rc<Shared>, width: u32, height: u32, dpi: u32) -> io::Result<Surface> {
        let dpi = if dpi == 0 { 96 } else { dpi };
        if width > 16_384 || height > 16_384 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("surface too large: {width}x{height}"),
            ));
        }
        // The DIB is at least 1x1, so even a zero-size surface has a DC to hand out.
        let dib = Dib::new(width.max(1) as i32, height.max(1) as i32)?;
        let (target, brush) = if width == 0 || height == 0 {
            (None, None)
        } else {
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
                let target = owner
                    .factory()?
                    .CreateDCRenderTarget(&props)
                    .map_err(io_err)?;
                let all = RECT {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                };
                target
                    .BindDC(windows::Win32::Graphics::Gdi::HDC(dib.dc), &all)
                    .map_err(io_err)?;
                // ClearType needs an opaque background.
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush = target
                    .CreateSolidColorBrush(&color(BLACK), None)
                    .map_err(io_err)?;
                (Some(target), Some(brush))
            }
        };
        owner.live.set(owner.live.get() + 1);
        Ok(Surface {
            gradients: RefCell::default(),
            texts: RefCell::default(),
            scratch: RefCell::default(),
            frame: Cell::new(0),
            owner: owner.clone(),
            target,
            brush,
            dib,
            id: NEXT_SURFACE.fetch_add(1, Ordering::Relaxed),
            width,
            height,
            dpi,
            focus_visible: false,
        })
    }

    /// The pixels: premultiplied BGRA, top row first, `width * 4` bytes a row. Empty for a
    /// zero-size surface.
    pub fn pixels(&self) -> &[u8] {
        let len = self.width as usize * self.height as usize * 4;
        // SAFETY: the DIB section holds at least `len` bytes and lives as long as `self`.
        unsafe { std::slice::from_raw_parts(self.dib.bits, len) }
    }

    /// The scratch target for words, at least `size` physical pixels.
    fn scratch(
        &self,
        target: &ID2D1DCRenderTarget,
        size: (u32, u32),
    ) -> io::Result<ID2D1BitmapRenderTarget> {
        let mut scratch = self.scratch.borrow_mut();
        if let Some((rt, have)) = &*scratch
            && have.0 >= size.0
            && have.1 >= size.1
        {
            return Ok(rt.clone());
        }
        let have = scratch.as_ref().map_or((0, 0), |(_, h)| *h);
        let want = (have.0.max(size.0), have.1.max(size.1));
        let scale = self.dpi as f32 / 96.0;
        let rt = unsafe {
            let rt = target
                .CreateCompatibleRenderTarget(
                    Some(&D2D_SIZE_F {
                        width: want.0 as f32 / scale,
                        height: want.1 as f32 / scale,
                    }),
                    Some(&D2D_SIZE_U {
                        width: want.0,
                        height: want.1,
                    }),
                    None,
                    D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
                )
                .map_err(io_err)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt
        };
        *scratch = Some((rt.clone(), want));
        Ok(rt)
    }

    /// How many words the surface holds as bitmaps.
    #[doc(hidden)]
    pub fn texts_held(&self) -> usize {
        self.texts.borrow().len()
    }

    /// How many gradient brushes the surface holds (only those its last draw used).
    #[doc(hidden)]
    pub fn gradients_held(&self) -> usize {
        self.gradients.borrow().len()
    }

    /// The memory DC with the DIB selected, for `UpdateLayeredWindow`.
    pub fn hdc(&self) -> HDC {
        self.dib.dc
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    /// Whether the focused item shows its focus ring: on while the keyboard is in use (as
    /// WPF shows focus visuals only after keyboard input), off after a mouse click.
    pub fn set_focus_visible(&mut self, on: bool) {
        self.focus_visible = on;
    }

    /// A Direct2D bitmap of `p` for this surface's target, or `None` if the pixels are
    /// malformed or the bitmap can't be made.
    fn bitmap(&self, p: &IconPixels) -> Option<ID2D1Bitmap> {
        let target = self.target.as_ref()?;
        let need = (p.width as usize)
            .checked_mul(p.height as usize)?
            .checked_mul(4)?;
        if p.width == 0 || p.height == 0 || p.pixels.len() < need {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
        };
        let size = D2D_SIZE_U {
            width: p.width,
            height: p.height,
        };
        unsafe {
            target
                .CreateBitmap(size, Some(p.pixels.as_ptr().cast()), p.width * 4, &props)
                .ok()
        }
    }
}

// ---- icons -------------------------------------------------------------------------------------

struct IconBitmap {
    /// Its size in physical pixels.
    px: u32,
    bitmap: ID2D1Bitmap,
    /// The surface's frame that last drew it.
    seen: u64,
}

/// The Direct2D bitmaps of one surface's icons, by (path, physical pixels). Bitmaps belong
/// to the surface's target, so a new surface starts the cache again. Only the icons drawn
/// last time are kept, so it stays as small as what is on show.
#[derive(Default)]
pub struct Icons {
    surface: u64,
    /// By path.
    bitmaps: HashMap<String, IconBitmap>,
    /// The surface's frame being drawn.
    frame: u64,
    _thread: ThreadBound,
}

impl Icons {
    pub fn new() -> Icons {
        Icons::default()
    }

    /// How many bitmaps are held.
    pub fn len(&self) -> usize {
        self.bitmaps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bitmaps.is_empty()
    }

    /// Drops every bitmap of `path` (its icon changed).
    pub fn forget(&mut self, path: &str) {
        self.bitmaps.remove(path);
    }

    pub fn clear(&mut self) {
        self.bitmaps.clear();
    }

    fn bind(&mut self, surface: u64) {
        if self.surface != surface {
            self.bitmaps.clear();
            self.surface = surface;
        }
    }
}
