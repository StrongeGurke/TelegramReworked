//! Thin Direct2D/DirectWrite layer. GPU rendering, colour emoji and the system
//! fonts come with Windows, so nothing has to be shipped or kept in memory.

use std::{cell::RefCell, collections::HashMap, mem::ManuallyDrop};

use windows::{
    Win32::{
        Foundation::{CloseHandle, DXGI_STATUS_OCCLUDED, HANDLE, HMODULE, HWND, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
        System::Threading::WaitForSingleObject,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
    },
    core::{HSTRING, Interface, Result, w},
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{image::Pixels, model::Style};

/// 0xAARRGGBB
pub type Color = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn inset(&self, d: f32) -> Rect {
        rect(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Caption,
    CaptionBold,
    Body,
    Bold,
    Title,
    Huge,
    Icon,
    IconSmall,
    IconBig,
    Emoji,
    /// Message text, in the size the user picked.
    Msg,
}

const FONTS: usize = 11;
const FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Image {
    bitmap: ID2D1Bitmap1,
    brush: ID2D1BitmapBrush1,
    pub w: f32,
    pub h: f32,
}

type Key = (String, Font, u32);

/// Everything that lives on the graphics card.
struct Gpu {
    d3d: ID3D11Device,
    ctx: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    /// Signalled when the screen is ready for the next frame.
    ready: HANDLE,
    brush: ID2D1SolidColorBrush,
    link: ID2D1SolidColorBrush,
    /// Puts a see-through window's picture on the desktop.
    _glass: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.ready) };
    }
}

pub struct Gfx {
    hwnd: HWND,
    /// Whatever is not drawn shows the desktop.
    glass: bool,
    /// `None` while minimised: even an idle driver keeps threads ticking.
    gpu: Option<Gpu>,
    dw: IDWriteFactory,
    formats: Vec<IDWriteTextFormat>,
    /// Single-line layouts by (text, font, width): layout, height, last frame used.
    labels: RefCell<HashMap<Key, (IDWriteTextLayout, f32, u32)>>,
    frame: u32,
    pub scale: f32,
    pub w: f32,
    pub h: f32,
    /// Multiplied into every colour; used for fades.
    pub alpha: f32,
    /// Accent colour for links and highlights.
    pub link: Color,
    msg_size: f32,
    /// Development builds record (time since the last frame, time spent drawing) in ms.
    #[cfg(debug_assertions)]
    pub times: Vec<(f32, f32)>,
    #[cfg(debug_assertions)]
    started: std::time::Instant,
}

impl Gpu {
    fn new(hwnd: HWND, glass: bool) -> Result<Self> {
        unsafe {
            let mut device = None;
            for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                let flags =
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
                if D3D11CreateDevice(None, driver, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None).is_ok() {
                    break;
                }
            }
            let device = device.ok_or_else(windows::core::Error::empty)?;
            let dxgi: IDXGIDevice3 = device.cast()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                // Resized before the first frame.
                Width: 8,
                Height: 8,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: if glass { DXGI_SCALING_STRETCH } else { DXGI_SCALING_NONE },
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: if glass { DXGI_ALPHA_MODE_PREMULTIPLIED } else { DXGI_ALPHA_MODE_IGNORE },
                Flags: FLAGS.0 as u32,
                ..Default::default()
            };
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let (swap, glass) = if glass {
                let swap = factory.CreateSwapChainForComposition(&device, &desc, None)?;
                let screen: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
                let (target, visual) = (screen.CreateTargetForHwnd(hwnd, true)?, screen.CreateVisual()?);
                visual.SetContent(&swap)?;
                target.SetRoot(&visual)?;
                screen.Commit()?;
                (swap, Some((screen, target, visual)))
            } else {
                let swap = factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?;
                factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES)?;
                (swap, None)
            };
            let paced: IDXGISwapChain2 = swap.cast()?;
            paced.SetMaximumFrameLatency(1)?;
            let ready = paced.GetFrameLatencyWaitableObject();
            let ctx = D2D1CreateDevice(&dxgi, None)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = ctx.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let link = ctx.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            Ok(Self { d3d: device, ctx, swap, ready, brush, link, _glass: glass })
        }
    }
}

impl Gfx {
    pub fn new(hwnd: HWND, glass: bool) -> Result<Self> {
        let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let formats = formats(&dw)?;
        let mut g = Self {
            #[cfg(debug_assertions)]
            times: Vec::new(),
            #[cfg(debug_assertions)]
            started: std::time::Instant::now(),
            hwnd,
            glass,
            gpu: None,
            dw,
            formats,
            labels: Default::default(),
            frame: 0,
            scale: 1.0,
            w: 0.0,
            h: 0.0,
            alpha: 1.0,
            link: 0,
            msg_size: 14.0,
        };
        g.resize()?;
        Ok(g)
    }

    fn gpu(&self) -> &Gpu {
        self.gpu.as_ref().expect("drawing only happens while visible")
    }

    /// Match the window size, waking the graphics card if it was released.
    pub fn resize(&mut self) -> Result<()> {
        unsafe {
            let mut r = RECT::default();
            GetClientRect(self.hwnd, &mut r)?;
            let (pw, ph) = (r.right.max(1) as u32, r.bottom.max(1) as u32);
            self.scale = GetDpiForWindow(self.hwnd) as f32 / 96.0;
            (self.w, self.h) = (pw as f32 / self.scale, ph as f32 / self.scale);
            let gpu = match &mut self.gpu {
                Some(gpu) => gpu,
                none => none.insert(Gpu::new(self.hwnd, self.glass)?),
            };
            gpu.ctx.SetTarget(None);
            gpu.swap.ResizeBuffers(0, pw, ph, DXGI_FORMAT_UNKNOWN, FLAGS)?;
            let surface: IDXGISurface = gpu.swap.GetBuffer(0)?;
            let dpi = self.scale * 96.0;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: if self.glass { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE },
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target = gpu.ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            gpu.ctx.SetTarget(&target);
            gpu.ctx.SetDpi(dpi, dpi);
            Ok(())
        }
    }

    pub fn begin(&mut self) {
        self.frame += 1;
        self.alpha = 1.0;
        unsafe {
            // Starting right after the last vsync keeps input lag and frame times even.
            WaitForSingleObject(self.gpu().ready, 100);
            #[cfg(debug_assertions)]
            {
                self.times.push((self.started.elapsed().as_secs_f32() * 1000.0, 0.0));
                self.started = std::time::Instant::now();
            }
            self.gpu().ctx.BeginDraw();
            self.gpu().ctx.Clear(Some(&color(if self.glass { 0 } else { 0xff000000 })));
        }
    }

    /// Finish the frame and wait for vsync. `Ok(false)` means nobody can see the window.
    pub fn end(&mut self) -> Result<bool> {
        unsafe {
            self.gpu().ctx.EndDraw(None, None)?;
            #[cfg(debug_assertions)]
            if let Some(t) = self.times.last_mut() {
                t.1 = self.started.elapsed().as_secs_f32() * 1000.0;
            }
            let hr = self.gpu().swap.Present(1, DXGI_PRESENT(0));
            hr.ok()?;
            let mut labels = self.labels.borrow_mut();
            if labels.len() > 600 {
                let now = self.frame;
                labels.retain(|_, l| now - l.2 < 60);
            }
            Ok(hr != DXGI_STATUS_OCCLUDED)
        }
    }

    /// Development builds tell how even and how expensive the frames were.
    #[cfg(debug_assertions)]
    pub fn report(&self, name: &str) {
        // Gaps above 100 ms are rests, not animation.
        let mut gaps: Vec<f32> = self.times.iter().map(|t| t.0).filter(|t| *t < 100.0).collect();
        let mut work: Vec<f32> = self.times.iter().map(|t| t.1).collect();
        gaps.sort_by(f32::total_cmp);
        work.sort_by(f32::total_cmp);
        let at = |v: &[f32], p: f32| v.get((v.len() as f32 * p) as usize).copied().unwrap_or(0.0);
        let line = |v: &[f32]| format!("median {:.2} p95 {:.2} p99 {:.2} max {:.2} ms", at(v, 0.5), at(v, 0.95), at(v, 0.99), at(v, 0.99999));
        eprintln!("{name}: {} frames, gap {}, drawing {}", self.times.len(), line(&gaps), line(&work));
    }

    /// Let go of the graphics card completely. Images and layouts must be gone by now.
    pub fn release(&mut self) {
        self.labels.borrow_mut().clear();
        let Some(gpu) = self.gpu.take() else { return };
        unsafe {
            gpu.ctx.SetTarget(None);
            let Ok(d3d) = gpu.d3d.GetImmediateContext() else { return };
            drop(gpu);
            // Destruction of the swap chain is deferred until a flush.
            d3d.ClearState();
            d3d.Flush();
        }
    }

    /// Scale around a point and shift everything drawn until `unpose`.
    pub fn pose(&self, scale: f32, (cx, cy): (f32, f32), (dx, dy): (f32, f32)) -> Matrix3x2 {
        let mut old = Matrix3x2::default();
        unsafe { self.gpu().ctx.GetTransform(&mut old) };
        let (x, y) = (cx - cx * scale + dx, cy - cy * scale + dy);
        let m = Matrix3x2 { m11: old.m11 * scale, m22: old.m22 * scale, m31: x * old.m11 + old.m31, m32: y * old.m22 + old.m32, ..old };
        unsafe { self.gpu().ctx.SetTransform(&m) };
        old
    }

    /// Everything drawn until `unfade` is blended in as one picture. Changing the colours'
    /// own opacity instead would make DirectWrite render every emoji again for each step.
    pub fn fade(&self, opacity: f32) -> bool {
        let needed = opacity < 0.999;
        if needed {
            let all = D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX };
            let layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: all,
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                maskTransform: Matrix3x2::identity(),
                opacity: opacity.max(0.0),
                ..Default::default()
            };
            unsafe { self.gpu().ctx.PushLayer(&layer, None) }
        }
        needed
    }

    pub fn unfade(&self, faded: bool) {
        if faded {
            unsafe { self.gpu().ctx.PopLayer() }
        }
    }

    /// Draw a spot at its natural size inside a scaled area, which keeps emoji cached.
    pub fn unscaled(&self, (cx, cy): (f32, f32)) -> Matrix3x2 {
        let mut old = Matrix3x2::default();
        unsafe { self.gpu().ctx.GetTransform(&mut old) };
        let (x, y) = (cx * old.m11 + old.m31, cy * old.m22 + old.m32);
        let m = Matrix3x2 { m11: 1.0, m22: 1.0, m31: self.snap(x - cx), m32: self.snap(y - cy), ..old };
        unsafe { self.gpu().ctx.SetTransform(&m) };
        old
    }

    pub fn unpose(&self, old: Matrix3x2) {
        unsafe { self.gpu().ctx.SetTransform(&old) }
    }

    /// Nearest whole device pixel, so moving text and shapes stay in step.
    pub fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    /// Accent colour and message text size.
    pub fn set_look(&mut self, link: Color, size: f32) {
        self.link = link;
        self.msg_size = size;
        if let Ok(f) = format(&self.dw, "Segoe UI Variable Text", DWRITE_FONT_WEIGHT_NORMAL, size) {
            self.formats[Font::Msg as usize] = f;
        }
        self.labels.borrow_mut().clear();
    }

    fn paint(&self, c: Color) -> &ID2D1SolidColorBrush {
        let mut c = color(c);
        c.a *= self.alpha;
        unsafe { self.gpu().brush.SetColor(&c) }
        &self.gpu().brush
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.gpu().ctx.FillRoundedRectangle(&rr, self.paint(c)) }
    }

    pub fn stroke(&self, r: Rect, radius: f32, c: Color) {
        let r = r.inset(0.5);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius - 0.5, radiusY: radius - 0.5 };
        unsafe { self.gpu().ctx.DrawRoundedRectangle(&rr, self.paint(c), 1.0, None) }
    }

    /// A soft shadow around `r`.
    pub fn shadow(&self, r: Rect, radius: f32, size: f32) {
        const STEPS: i32 = 12;
        for i in (1..=STEPS).rev() {
            let d = size * i as f32 / STEPS as f32;
            self.fill(rect(r.x - d, r.y - d + 5.0, r.w + 2.0 * d, r.h + 2.0 * d), radius + d, 0x09000000);
        }
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.gpu().ctx.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
    }

    pub fn unclip(&self) {
        unsafe { self.gpu().ctx.PopAxisAlignedClip() }
    }

    pub fn upload(&self, p: &Pixels) -> Result<Image> {
        let Some(gpu) = &self.gpu else { return Err(windows::core::Error::empty()) };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        let look = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        };
        unsafe {
            let bmp = gpu.ctx.CreateBitmap(D2D_SIZE_U { width: p.w, height: p.h }, Some(p.data.as_ptr() as _), p.w * 4, &props)?;
            let brush = gpu.ctx.CreateBitmapBrush(&bmp, Some(&look), None)?;
            Ok(Image { bitmap: bmp, brush, w: p.w as f32, h: p.h as f32 })
        }
    }

    /// Show the next picture of something that moves, in place if the size is the same.
    pub fn refresh(&self, old: &mut Option<Image>, p: &Pixels) {
        match old {
            Some(i) if (i.w, i.h) == (p.w as f32, p.h as f32) => _ = unsafe { i.bitmap.CopyFromMemory(None, p.data.as_ptr() as _, p.w * 4) },
            _ => *old = self.upload(p).ok(),
        }
    }

    /// Draw an image cropped to fill `r`, with rounded corners.
    pub fn image(&self, i: &Image, r: Rect, radius: f32) {
        let s = (r.w / i.w).max(r.h / i.h);
        let m = Matrix3x2 { m11: s, m12: 0.0, m21: 0.0, m22: s, m31: r.x + (r.w - i.w * s) / 2.0, m32: r.y + (r.h - i.h * s) / 2.0 };
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            i.brush.SetTransform(&m);
            i.brush.SetOpacity(self.alpha);
            self.gpu().ctx.FillRoundedRectangle(&rr, &i.brush);
        }
    }

    pub fn layout(&self, text: &[u16], font: Font, width: f32) -> IDWriteTextLayout {
        unsafe { self.dw.CreateTextLayout(text, &self.formats[font as usize], width.max(1.0), 1e6).expect("text layout") }
    }

    /// Apply a message entity to part of a layout.
    pub fn style(&self, l: &IDWriteTextLayout, start: u32, len: u32, style: &Style) {
        let r = DWRITE_TEXT_RANGE { startPosition: start, length: len };
        let _ = unsafe {
            match style {
                Style::Bold => l.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, r),
                Style::Italic => l.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, r),
                Style::Underline => l.SetUnderline(true, r),
                Style::Strike => l.SetStrikethrough(true, r),
                Style::Code => l.SetFontFamilyName(w!("Cascadia Mono"), r).and_then(|_| l.SetFontSize(self.msg_size - 1.0, r)),
                Style::Link(_) => l.SetDrawingEffect(&self.gpu().link, r),
                Style::Spoiler => Ok(()),
            }
        };
    }

    pub fn text(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: Color) {
        let mut link = color(self.link);
        link.a *= self.alpha;
        unsafe { self.gpu().link.SetColor(&link) }
        unsafe { self.gpu().ctx.DrawTextLayout(Vector2 { x, y }, l, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) }
    }

    /// One cached line of text, ellipsised to fit and centred vertically.
    pub fn label(&self, text: &str, font: Font, r: Rect, align: Align, c: Color) {
        if r.w < 1.0 || text.is_empty() {
            return;
        }
        let (l, w, h) = self.line(text, font, r.w);
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) / 2.0,
            Align::Right => r.right() - w,
        };
        self.text(&l, x, r.y + (r.h - h) / 2.0, c);
    }

    pub fn icon(&self, glyph: char, font: Font, r: Rect, c: Color) {
        self.label(glyph.encode_utf8(&mut [0; 4]), font, r, Align::Center, c);
    }

    pub fn width(&self, text: &str, font: Font) -> f32 {
        self.line(text, font, 4000.0).1
    }

    fn line(&self, text: &str, font: Font, max: f32) -> (IDWriteTextLayout, f32, f32) {
        let mut labels = self.labels.borrow_mut();
        let key = (text.to_string(), font, max.to_bits());
        let hit = labels.entry(key).or_insert_with(|| unsafe {
            let wide: Vec<u16> = text.encode_utf16().map(|c| if c == 10 { 32 } else { c }).collect();
            let l = self.layout(&wide, font, max);
            let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(dots) = self.dw.CreateEllipsisTrimmingSign(&self.formats[font as usize]) {
                let _ = l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots);
            }
            let h = metrics(&l).height;
            (l, h, 0)
        });
        hit.2 = self.frame;
        let m = metrics(&hit.0);
        (hit.0.clone(), m.widthIncludingTrailingWhitespace.min(max), hit.1)
    }
}

pub fn metrics(l: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
    let mut m = DWRITE_TEXT_METRICS::default();
    let _ = unsafe { l.GetMetrics(&mut m) };
    m
}

/// Rectangles covering a UTF-16 range, relative to the layout origin.
pub fn range_rects(l: &IDWriteTextLayout, start: u32, len: u32) -> Vec<Rect> {
    let mut n = 0;
    unsafe {
        let _ = l.HitTestTextRange(start, len, 0.0, 0.0, None, &mut n);
        let mut hits = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
        if n == 0 || l.HitTestTextRange(start, len, 0.0, 0.0, Some(&mut hits), &mut n).is_err() {
            return Vec::new();
        }
        hits.iter().map(|m| rect(m.left, m.top, m.width, m.height)).collect()
    }
}

/// Caret rectangle (zero width) before the UTF-16 position `at`.
pub fn caret_rect(l: &IDWriteTextLayout, at: usize) -> Rect {
    let (mut x, mut y, mut m) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
    let _ = unsafe { l.HitTestTextPosition(at as u32, false, &mut x, &mut y, &mut m) };
    rect(x, y, 0.0, m.height)
}

/// UTF-16 position closest to a point.
pub fn position_at(l: &IDWriteTextLayout, x: f32, y: f32) -> usize {
    let (mut trailing, mut inside, mut m) = Default::default();
    let _ = unsafe { l.HitTestPoint(x, y, &mut trailing, &mut inside, &mut m) };
    let m: DWRITE_HIT_TEST_METRICS = m;
    (m.textPosition + if trailing.as_bool() { m.length } else { 0 }) as usize
}

fn color(c: Color) -> D2D1_COLOR_F {
    let f = |s: u32| (c >> s & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a: f(24) }
}

fn formats(dw: &IDWriteFactory) -> Result<Vec<IDWriteTextFormat>> {
    let ui = "Segoe UI Variable Text";
    let display = "Segoe UI Variable Display";
    let icons = "Segoe Fluent Icons";
    let (n, b) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
    // Order matches `Font`.
    let list: [(&str, DWRITE_FONT_WEIGHT, f32); FONTS] = [
        (ui, n, 11.5),
        (ui, b, 11.5),
        (ui, n, 14.0),
        (ui, b, 14.0),
        (display, b, 17.0),
        (display, b, 28.0),
        (icons, n, 16.0),
        (icons, n, 10.0),
        (icons, n, 22.0),
        ("Segoe UI Emoji", n, 56.0),
        (ui, n, 14.0),
    ];
    list.into_iter().map(|(name, weight, size)| format(dw, name, weight, size)).collect()
}

fn format(dw: &IDWriteFactory, name: &str, weight: DWRITE_FONT_WEIGHT, size: f32) -> Result<IDWriteTextFormat> {
    unsafe { dw.CreateTextFormat(&HSTRING::from(name), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us")) }
}
