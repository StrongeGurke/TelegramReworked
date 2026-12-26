//! Animated stickers: vector drawings that move, stored as compressed JSON. This covers
//! what Telegram allows in them, plus masks and gradient strokes, which some use anyway.

use std::{io::Read, mem::ManuallyDrop};

use windows::{
    Win32::{
        Graphics::{
            Direct2D::{Common::*, *},
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Imaging::*,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::Result,
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{image::Pixels, json::Json};

type P = (f32, f32);
const MAX_JSON: u64 = 8 << 20;

pub struct Lottie {
    doc: Json,
    side: u32,
    pub fps: f32,
    first: f32,
    last: f32,
    size: (f32, f32),
    d2d: ID2D1Factory,
    wic: IWICImagingFactory,
}

/// One open or closed run of cubic curves: corner, and the handles before and after it.
#[derive(Clone, Default)]
struct Path {
    points: Vec<(P, P, P)>,
    closed: bool,
}

enum Paint {
    Solid([f32; 4]),
    Gradient { radial: bool, from: P, to: P, stops: Vec<D2D1_GRADIENT_STOP> },
}

struct Stroke {
    width: f32,
    cap: i32,
    join: i32,
    miter: f32,
    dashes: Vec<f32>,
    offset: f32,
}

struct Draw {
    paths: Vec<Path>,
    at: Matrix3x2,
    paint: Paint,
    opacity: f32,
    stroke: Option<Stroke>,
    even_odd: bool,
}

impl Lottie {
    /// COM must be ready on this thread, and frames can only be drawn on it.
    pub fn open(bytes: &[u8], side: u32) -> Option<Self> {
        let mut text = String::new();
        if bytes.starts_with(&[0x1f, 0x8b]) {
            flate2::read::GzDecoder::new(bytes).take(MAX_JSON).read_to_string(&mut text).ok()?;
        } else {
            text = String::from_utf8(bytes.to_vec()).ok()?;
        }
        let doc = Json::parse(&text)?;
        let num = |n| doc.get(n).num();
        let (w, h, fps, first, last) = (num("w")?, num("h")?, num("fr")?, num("ip")?, num("op")?);
        if !(1.0..=4096.0).contains(&w) || !(1.0..=4096.0).contains(&h) || !(1.0..=120.0).contains(&fps) || last <= first || last - first > 60.0 * fps {
            return None;
        }
        unsafe {
            let d2d = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let wic = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            Some(Self { doc, side: side.clamp(16, 512), fps, first, last, size: (w, h), d2d, wic })
        }
    }

    pub fn frames(&self) -> usize {
        (self.last - self.first).ceil().max(1.0) as usize
    }

    pub fn frame(&self, i: usize) -> Result<Pixels> {
        let k = self.side as f32 / self.size.0.max(self.size.1);
        let (w, h) = (((self.size.0 * k) as u32).max(1), ((self.size.1 * k) as u32).max(1));
        let (bitmap, rt) = self.canvas(w, h)?;
        unsafe {
            rt.BeginDraw();
            rt.Clear(None);
            self.layers(&rt, self.doc.get("layers").list(), self.first + i as f32, scale(k), 1.0, (w, h), 0);
            rt.EndDraw(None, None)?;
        }
        Ok(Pixels { w, h, data: read(&bitmap, w, h)? })
    }

    fn canvas(&self, w: u32, h: u32) -> Result<(IWICBitmap, ID2D1RenderTarget)> {
        let props =
            D2D1_RENDER_TARGET_PROPERTIES { r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE, pixelFormat: FORMAT, dpiX: 96.0, dpiY: 96.0, ..Default::default() };
        unsafe {
            let bitmap = self.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
            Ok((bitmap, rt))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layers(&self, rt: &ID2D1RenderTarget, layers: &[Json], t: f32, at: Matrix3x2, opacity: f32, size: (u32, u32), depth: usize) {
        // A drawing inside a drawing, but never inside itself for ever.
        if depth > 6 {
            return;
        }
        for (i, layer) in layers.iter().enumerate().rev() {
            // Mattes only show through the layer below them.
            if layer.get("td").yes() {
                continue;
            }
            let matte = layer.get("tt").num().unwrap_or(0.0) as i32;
            let above = i.checked_sub(1).map(|i| &layers[i]).filter(|_| matte > 0);
            let Some(above) = above else {
                self.layer(rt, layer, layers, t, at, opacity, size, depth);
                continue;
            };
            let brush = self.matte(rt, above, layers, t, at, size, depth, matte);
            let Ok(brush) = brush else { continue };
            let mut full = D2D1_LAYER_PARAMETERS { opacityBrush: ManuallyDrop::new(Some(brush.into())), ..plain_layer() };
            unsafe {
                rt.SetTransform(&Matrix3x2::identity());
                rt.PushLayer(&full, None);
                self.layer(rt, layer, layers, t, at, opacity, size, depth);
                rt.PopLayer();
                ManuallyDrop::drop(&mut full.opacityBrush);
            }
        }
    }

    /// Draw a layer on its own and turn it into a brush whose opacity decides what shows.
    #[allow(clippy::too_many_arguments)]
    fn matte(
        &self,
        rt: &ID2D1RenderTarget,
        layer: &Json,
        all: &[Json],
        t: f32,
        at: Matrix3x2,
        (w, h): (u32, u32),
        depth: usize,
        mode: i32,
    ) -> Result<ID2D1BitmapBrush> {
        let (bitmap, own) = self.canvas(w, h)?;
        unsafe {
            own.BeginDraw();
            own.Clear(None);
            self.layer(&own, layer, all, t, at, 1.0, (w, h), depth);
            own.EndDraw(None, None)?;
            let mut data = read(&bitmap, w, h)?;
            if mode > 1 {
                for p in data.as_chunks_mut::<4>().0 {
                    let light = (p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8;
                    let a = if mode > 2 { light as u8 } else { p[3] };
                    *p = [if mode % 2 == 0 { 255 - a } else { a }; 4];
                }
            }
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: FORMAT, dpiX: 96.0, dpiY: 96.0 };
            let copy = rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(data.as_ptr() as _), w * 4, &props)?;
            rt.CreateBitmapBrush(&copy, None, None)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layer(&self, rt: &ID2D1RenderTarget, layer: &Json, all: &[Json], t: f32, at: Matrix3x2, opacity: f32, size: (u32, u32), depth: usize) {
        let num = |n| layer.get(n).num();
        if layer.get("hd").yes() || t < num("ip").unwrap_or(f32::MIN) || t >= num("op").unwrap_or(f32::MAX) {
            return;
        }
        let mut place = transform(layer.get("ks"), t) * at_parents(layer, all, t) * at;
        if !place.m11.is_finite() || !place.m31.is_finite() {
            place = at;
        }
        let opacity = opacity * first(layer.get("ks").get("o"), t, 100.0) / 100.0;
        if opacity <= 0.002 {
            return;
        }
        let mask = self.mask(layer.get("masksProperties").list(), t);
        if let Some(mask) = &mask {
            let mut params = D2D1_LAYER_PARAMETERS { geometricMask: ManuallyDrop::new(Some(mask.clone())), maskTransform: place, ..plain_layer() };
            unsafe {
                rt.SetTransform(&Matrix3x2::identity());
                rt.PushLayer(&params, None);
                ManuallyDrop::drop(&mut params.geometricMask);
            }
        }
        match num("ty").unwrap_or(-1.0) as i32 {
            0 => {
                let id = layer.get("refId").text();
                if let Some(a) = self.doc.get("assets").list().iter().find(|a| a.get("id").text() == id && !id.is_empty()) {
                    let inner = (t - num("st").unwrap_or(0.0)) / num("sr").filter(|s| *s > 0.0).unwrap_or(1.0);
                    self.layers(rt, a.get("layers").list(), inner, place, opacity, size, depth + 1);
                }
            }
            4 => {
                let mut draws = Vec::new();
                collect(layer.get("shapes").list(), t, place, opacity, &[], &mut draws, 0);
                for d in draws.iter().rev() {
                    let _ = self.draw(rt, d);
                }
            }
            _ => {}
        }
        if mask.is_some() {
            unsafe { rt.PopLayer() }
        }
    }

    fn mask(&self, masks: &[Json], t: f32) -> Option<ID2D1Geometry> {
        let mut out: Option<ID2D1Geometry> = None;
        for m in masks {
            let mode = m.get("mode").text();
            if mode == "n" {
                continue;
            }
            let shape: ID2D1Geometry = self.geometry(&[curve(m.get("pt"), t)?], false, true).ok()?.into();
            let subtract = (mode == "s") != m.get("inv").yes();
            let base = match out.take() {
                Some(g) => g,
                None if subtract => {
                    let all = D2D_RECT_F { left: -1e4, top: -1e4, right: 1e4, bottom: 1e4 };
                    unsafe { self.d2d.CreateRectangleGeometry(&all).ok()?.into() }
                }
                None => {
                    out = Some(shape);
                    continue;
                }
            };
            let how = match mode {
                _ if subtract => D2D1_COMBINE_MODE_EXCLUDE,
                "i" => D2D1_COMBINE_MODE_INTERSECT,
                _ => D2D1_COMBINE_MODE_UNION,
            };
            unsafe {
                let joined = self.d2d.CreatePathGeometry().ok()?;
                let sink = joined.Open().ok()?;
                base.CombineWithGeometry(&shape, how, None, 0.25, &sink).ok()?;
                sink.Close().ok()?;
                out = Some(joined.into());
            }
        }
        out
    }

    fn geometry(&self, paths: &[Path], even_odd: bool, filled: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let g = self.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            sink.SetFillMode(if even_odd { D2D1_FILL_MODE_ALTERNATE } else { D2D1_FILL_MODE_WINDING });
            for p in paths {
                let Some(start) = p.points.first() else { continue };
                sink.BeginFigure(v2(start.0), if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
                for c in p.curves() {
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(c[1]), point2: v2(c[2]), point3: v2(c[3]) });
                }
                sink.EndFigure(if p.closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            }
            sink.Close()?;
            Ok(g)
        }
    }

    fn draw(&self, rt: &ID2D1RenderTarget, d: &Draw) -> Result<()> {
        unsafe {
            let brush: ID2D1Brush = match &d.paint {
                Paint::Solid([r, g, b, a]) => rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: *r, g: *g, b: *b, a: *a }, None)?.into(),
                Paint::Gradient { radial, from, to, stops } => {
                    let stops = rt.CreateGradientStopCollection(stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                    if *radial {
                        let r = len(*from, *to).max(0.01);
                        let look = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: v2(*from), radiusX: r, radiusY: r, ..Default::default() };
                        rt.CreateRadialGradientBrush(&look, None, &stops)?.into()
                    } else {
                        rt.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(*from), endPoint: v2(*to) }, None, &stops)?.into()
                    }
                }
            };
            brush.SetOpacity(d.opacity.clamp(0.0, 1.0));
            rt.SetTransform(&d.at);
            let g = self.geometry(&d.paths, d.even_odd, d.stroke.is_none())?;
            let Some(s) = &d.stroke else {
                rt.FillGeometry(&g, &brush, None);
                return Ok(());
            };
            let cap = [D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND, D2D1_CAP_STYLE_SQUARE][s.cap.clamp(1, 3) as usize - 1];
            let join = [D2D1_LINE_JOIN_MITER_OR_BEVEL, D2D1_LINE_JOIN_ROUND, D2D1_LINE_JOIN_BEVEL][s.join.clamp(1, 3) as usize - 1];
            // Dashes are measured in stroke widths here.
            let dashes: Vec<f32> = s.dashes.iter().map(|d| (d / s.width).max(0.0)).collect();
            let dashed = dashes.iter().sum::<f32>() > 0.01;
            let look = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: cap,
                endCap: cap,
                dashCap: cap,
                lineJoin: join,
                miterLimit: s.miter.max(1.0),
                dashStyle: if dashed { D2D1_DASH_STYLE_CUSTOM } else { D2D1_DASH_STYLE_SOLID },
                dashOffset: s.offset / s.width,
            };
            let style = self.d2d.CreateStrokeStyle(&look, dashed.then_some(&dashes[..]))?;
            rt.DrawGeometry(&g, &brush, s.width, &style);
            Ok(())
        }
    }
}

const FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn plain_layer() -> D2D1_LAYER_PARAMETERS {
    D2D1_LAYER_PARAMETERS {
        contentBounds: D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX },
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: 1.0,
        ..Default::default()
    }
}

fn read(b: &IWICBitmap, w: u32, h: u32) -> Result<Vec<u8>> {
    let mut data = vec![0; (w * h * 4) as usize];
    unsafe { b.CopyPixels(std::ptr::null(), w * 4, &mut data)? };
    Ok(data)
}

fn v2((x, y): P) -> Vector2 {
    Vector2 { x, y }
}

fn len(a: P, b: P) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn lerp(a: P, b: P, t: f32) -> P {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn scale(k: f32) -> Matrix3x2 {
    Matrix3x2 { m11: k, m12: 0.0, m21: 0.0, m22: k, m31: 0.0, m32: 0.0 }
}

fn apply(m: &Matrix3x2, (x, y): P) -> P {
    (x * m.m11 + y * m.m21 + m.m31, x * m.m12 + y * m.m22 + m.m32)
}

// ---------------------------------------------------------------- values over time

/// The value of a property at `t`, which may be fixed or go through keyframes.
fn value(prop: &Json, t: f32) -> Vec<f32> {
    let k = prop.get("k");
    let flat = |j: &Json| match j.num() {
        Some(n) => vec![n],
        None => j.list().iter().filter_map(Json::num).collect(),
    };
    let keys = k.list();
    if keys.first().is_none_or(|f| f.get("t").num().is_none()) {
        return flat(k);
    }
    let (a, next, p) = between(keys, t);
    let from = flat(a.get("s"));
    let Some(next) = next else {
        // The last key may leave its value to the end of the one before.
        let before = keys.len().checked_sub(2).map(|i| flat(keys[i].get("e"))).unwrap_or_default();
        return if from.is_empty() { before } else { from };
    };
    let to = [flat(a.get("e")), flat(next.get("s"))].into_iter().find(|v| !v.is_empty()).unwrap_or_else(|| from.clone());
    let (out, into) = (flat(a.get("to")), flat(a.get("ti")));
    if from.len() >= 2 && to.len() >= 2 && out.len() >= 2 && into.len() >= 2 && (out[0] != 0.0 || out[1] != 0.0 || into[0] != 0.0 || into[1] != 0.0) {
        // Moves along a curve, at the speed the easing asks for.
        let (s, e) = ((from[0], from[1]), (to[0], to[1]));
        let c = [s, (s.0 + out[0], s.1 + out[1]), (e.0 + into[0], e.1 + into[1]), e];
        let (x, y) = point(&c, at_length(&c, p(0)));
        return vec![x, y];
    }
    from.iter().enumerate().map(|(i, v)| v + (to.get(i).unwrap_or(v) - v) * p(i)).collect()
}

fn first(prop: &Json, t: f32, default: f32) -> f32 {
    value(prop, t).first().copied().unwrap_or(default)
}

fn pair(prop: &Json, t: f32, default: P) -> P {
    // Position may come as two separate properties.
    if prop.get("s").yes() {
        return (first(prop.get("x"), t, default.0), first(prop.get("y"), t, default.1));
    }
    let v = value(prop, t);
    (v.first().copied().unwrap_or(default.0), v.get(1).copied().unwrap_or(default.1))
}

/// The key before `t`, the one after it, and how far between them each dimension is.
fn between(keys: &[Json], t: f32) -> (&Json, Option<&Json>, impl Fn(usize) -> f32) {
    let time = |k: &Json| k.get("t").num().unwrap_or(0.0);
    let i = keys.iter().rposition(|k| time(k) <= t).unwrap_or(0);
    let (a, next) = (&keys[i], keys.get(i + 1));
    let span = next.map_or(0.0, |n| time(n) - time(a));
    let x = if span > 0.0 { ((t - time(a)) / span).clamp(0.0, 1.0) } else { 0.0 };
    let hold = a.get("h").yes();
    let ease = move |i: usize| {
        if hold {
            return 0.0;
        }
        let side = |name: &str, axis: &str, d: f32| {
            let v = a.get(name).get(axis);
            v.num().or_else(|| v.list().get(i).or(v.list().last()).and_then(Json::num)).unwrap_or(d)
        };
        bezier_ease((side("o", "x", 0.0), side("o", "y", 0.0)), (side("i", "x", 1.0), side("i", "y", 1.0)), x)
    };
    (a, next, ease)
}

fn bezier_ease(a: P, b: P, x: f32) -> f32 {
    if (a.0 - a.1).abs() < 1e-4 && (b.0 - b.1).abs() < 1e-4 {
        return x;
    }
    let c = [(0.0, 0.0), a, b, (1.0, 1.0)];
    let (mut low, mut high) = (0.0f32, 1.0f32);
    for _ in 0..18 {
        let mid = (low + high) / 2.0;
        if point(&c, mid).0 < x { low = mid } else { high = mid }
    }
    point(&c, (low + high) / 2.0).1
}

fn point(c: &[P; 4], t: f32) -> P {
    let u = 1.0 - t;
    let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    (0..4).fold((0.0, 0.0), |s, i| (s.0 + c[i].0 * k[i], s.1 + c[i].1 * k[i]))
}

const STEPS: usize = 24;

fn curve_length(c: &[P; 4]) -> f32 {
    (0..STEPS).map(|i| len(point(c, i as f32 / STEPS as f32), point(c, (i + 1) as f32 / STEPS as f32))).sum()
}

/// Where on the curve this part of its length is reached.
fn at_length(c: &[P; 4], part: f32) -> f32 {
    let want = curve_length(c) * part;
    if part <= 0.0 || part >= 1.0 || want <= 0.0 {
        return part;
    }
    let mut done = 0.0;
    for i in 0..STEPS {
        let (a, b) = (i as f32 / STEPS as f32, (i + 1) as f32 / STEPS as f32);
        let step = len(point(c, a), point(c, b));
        if done + step >= want {
            return a + (b - a) * (want - done) / step.max(1e-6);
        }
        done += step;
    }
    1.0
}

fn transform(ks: &Json, t: f32) -> Matrix3x2 {
    let (ax, ay) = pair(ks.get("a"), t, (0.0, 0.0));
    let (px, py) = pair(ks.get("p"), t, (0.0, 0.0));
    let (sx, sy) = pair(ks.get("s"), t, (100.0, 100.0));
    let turn = first(ks.get("r"), t, 0.0);
    let (skew, axis) = (first(ks.get("sk"), t, 0.0), first(ks.get("sa"), t, 0.0));
    let rotate = |deg: f32| {
        let (s, c) = deg.to_radians().sin_cos();
        Matrix3x2 { m11: c, m12: s, m21: -s, m22: c, m31: 0.0, m32: 0.0 }
    };
    let shift = |x: f32, y: f32| Matrix3x2 { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, m31: x, m32: y };
    let mut m = shift(-ax, -ay) * Matrix3x2 { m11: sx / 100.0, m22: sy / 100.0, ..shift(0.0, 0.0) };
    if skew != 0.0 {
        m = m * rotate(axis) * Matrix3x2 { m21: (-skew).to_radians().tan(), ..shift(0.0, 0.0) } * rotate(-axis);
    }
    m * rotate(turn) * shift(px, py)
}

fn at_parents(layer: &Json, all: &[Json], t: f32) -> Matrix3x2 {
    let mut m = Matrix3x2::identity();
    let mut next = layer.get("parent").num();
    // Files from strangers may name each other as parents.
    for _ in 0..32 {
        let Some(p) = next.and_then(|id| all.iter().find(|l| l.get("ind").num() == Some(id))) else { break };
        m = m * transform(p.get("ks"), t);
        next = p.get("parent").num();
    }
    m
}

// ---------------------------------------------------------------- shapes

/// Go through a group from top to bottom. Every paint covers the paths above it.
fn collect(items: &[Json], t: f32, at: Matrix3x2, opacity: f32, trims: &[(f32, f32)], draws: &mut Vec<Draw>, depth: usize) -> Vec<Path> {
    let mut paths = Vec::new();
    if depth > 12 {
        return paths;
    }
    let own = items.iter().find(|i| i.get("ty").text() == "tr");
    let local = own.map_or(Matrix3x2::identity(), |tr| transform(tr, t));
    let at = local * at;
    let opacity = opacity * own.map_or(1.0, |tr| first(tr.get("o"), t, 100.0) / 100.0);
    for (i, item) in items.iter().enumerate() {
        if item.get("hd").yes() {
            continue;
        }
        let kind = item.get("ty").text();
        let trims = || -> Vec<(f32, f32)> {
            let below = items[i + 1..].iter().filter(|x| x.get("ty").text() == "tm" && !x.get("hd").yes());
            below.filter_map(|x| trim_range(x, t)).chain(trims.iter().copied()).collect()
        };
        match kind {
            "gr" => paths.extend(collect(item.get("it").list(), t, at, opacity, &trims(), draws, depth + 1)),
            "sh" | "el" | "rc" => {
                let mut new = shape(kind, item, t).into_iter().collect::<Vec<_>>();
                for (s, e) in trims() {
                    new = new.iter().flat_map(|p| p.trim(s, e)).collect();
                }
                paths.extend(new);
            }
            "fl" | "st" | "gf" | "gs" if !paths.is_empty() => {
                let alpha = first(item.get("o"), t, 100.0) / 100.0;
                let stroke = (kind == "st" || kind == "gs").then(|| {
                    let dash =
                        |offset: bool| item.get("d").list().iter().filter(move |d| (d.get("n").text() == "o") == offset).map(|d| first(d.get("v"), t, 0.0));
                    Stroke {
                        width: first(item.get("w"), t, 1.0),
                        cap: item.get("lc").num().unwrap_or(1.0) as i32,
                        join: item.get("lj").num().unwrap_or(1.0) as i32,
                        miter: item.get("ml").num().unwrap_or(4.0),
                        dashes: dash(false).collect(),
                        offset: dash(true).next().unwrap_or(0.0),
                    }
                });
                if alpha * opacity <= 0.002 || stroke.as_ref().is_some_and(|s| s.width <= 0.001) {
                    continue;
                }
                let paint = if kind.starts_with('g') {
                    let from = pair(item.get("s"), t, (0.0, 0.0));
                    let stops = gradient(item.get("g"), t);
                    if stops.is_empty() {
                        continue;
                    }
                    Paint::Gradient { radial: item.get("t").num() == Some(2.0), from, to: pair(item.get("e"), t, from), stops }
                } else {
                    let mut c = value(item.get("c"), t);
                    c.resize(3, 0.0);
                    Paint::Solid([c[0], c[1], c[2], 1.0])
                };
                let even_odd = item.get("r").num() == Some(2.0) && stroke.is_none();
                draws.push(Draw { paths: paths.clone(), at, paint, opacity: alpha * opacity, stroke, even_odd });
            }
            _ => {}
        }
    }
    // The group around this one sees them where they really are.
    paths.iter().map(|p| p.moved(&local)).collect()
}

fn trim_range(tm: &Json, t: f32) -> Option<(f32, f32)> {
    let (s, e) = (first(tm.get("s"), t, 0.0) / 100.0, first(tm.get("e"), t, 100.0) / 100.0);
    let shift = first(tm.get("o"), t, 0.0) / 360.0;
    let (s, e) = (s.min(e).clamp(0.0, 1.0), s.max(e).clamp(0.0, 1.0));
    if e - s >= 0.9999 {
        return None;
    }
    let from = (s + shift).rem_euclid(1.0);
    Some((from, from + e - s))
}

fn gradient(g: &Json, t: f32) -> Vec<D2D1_GRADIENT_STOP> {
    let n = g.get("p").num().unwrap_or(0.0) as usize;
    let all = value(g.get("k"), t);
    let Some((colours, alphas)) = all.split_at_checked(n * 4) else { return vec![] };
    let colours: Vec<[f32; 4]> = colours.as_chunks::<4>().0.to_vec();
    let alphas: Vec<[f32; 2]> = alphas.as_chunks::<2>().0.to_vec();
    let mut places: Vec<f32> = colours.iter().map(|c| c[0]).chain(alphas.iter().map(|a| a[0])).filter(|p| p.is_finite()).collect();
    places.sort_by(f32::total_cmp);
    places.dedup();
    fn mix<const N: usize>(stops: &[[f32; N]], at: f32, i: usize, default: f32) -> f32 {
        let after = stops.iter().position(|s| s[0] >= at);
        match after {
            _ if stops.is_empty() => default,
            Some(0) => stops[0][i],
            None => stops[stops.len() - 1][i],
            Some(k) => {
                let (a, b) = (stops[k - 1], stops[k]);
                a[i] + (b[i] - a[i]) * (at - a[0]) / (b[0] - a[0]).max(1e-6)
            }
        }
    }
    let stop = |at: f32| {
        let c = |i| mix(&colours, at, i, 0.0);
        D2D1_GRADIENT_STOP { position: at.clamp(0.0, 1.0), color: D2D1_COLOR_F { r: c(1), g: c(2), b: c(3), a: mix(&alphas, at, 1, 1.0) } }
    };
    if n == 0 { vec![] } else { places.into_iter().map(stop).collect() }
}

fn shape(kind: &str, item: &Json, t: f32) -> Option<Path> {
    if kind == "sh" {
        return curve(item.get("ks"), t);
    }
    let ((x, y), (w, h)) = (pair(item.get("p"), t, (0.0, 0.0)), pair(item.get("s"), t, (0.0, 0.0)));
    let (w, h) = (w / 2.0, h / 2.0);
    // How far the handles of a quarter circle reach.
    const K: f32 = 0.5523;
    let mut points = if kind == "el" {
        let (a, b) = (w * K, h * K);
        vec![
            ((x, y - h), (x - a, y - h), (x + a, y - h)),
            ((x + w, y), (x + w, y - b), (x + w, y + b)),
            ((x, y + h), (x + a, y + h), (x - a, y + h)),
            ((x - w, y), (x - w, y + b), (x - w, y - b)),
        ]
    } else {
        let r = first(item.get("r"), t, 0.0).clamp(0.0, w.min(h).max(0.0));
        let corner = |cx: f32, cy: f32, from: P, to: P| {
            let (a, b) = ((cx + from.0 * r, cy + from.1 * r), (cx + to.0 * r, cy + to.1 * r));
            let k = r * (1.0 - K);
            [(a, a, (cx + from.0 * k, cy + from.1 * k)), (b, (cx + to.0 * k, cy + to.1 * k), b)]
        };
        [
            corner(x + w, y - h, (-1.0, 0.0), (0.0, 1.0)),
            corner(x + w, y + h, (0.0, -1.0), (-1.0, 0.0)),
            corner(x - w, y + h, (1.0, 0.0), (0.0, -1.0)),
            corner(x - w, y - h, (0.0, 1.0), (1.0, 0.0)),
        ]
        .concat()
    };
    if item.get("d").num() == Some(3.0) {
        points.reverse();
        points.iter_mut().for_each(|p| std::mem::swap(&mut p.1, &mut p.2));
    }
    Some(Path { points, closed: true })
}

/// A drawn path, possibly on its way from one form to another.
fn curve(prop: &Json, t: f32) -> Option<Path> {
    let k = prop.get("k");
    let keys = k.list();
    if keys.first().is_none_or(|f| f.get("t").num().is_none()) {
        return read_curve(k);
    }
    let form = |j: &Json| read_curve(j.list().first()?);
    let (a, next, p) = between(keys, t);
    let from = form(a.get("s")).or_else(|| keys.len().checked_sub(2).and_then(|i| form(keys[i].get("e"))))?;
    let Some(to) = next.and_then(|n| form(a.get("e")).or_else(|| form(n.get("s")))) else { return Some(from) };
    let p = p(0);
    let points = from.points.iter().zip(&to.points).map(|(a, b)| (lerp(a.0, b.0, p), lerp(a.1, b.1, p), lerp(a.2, b.2, p)));
    Some(Path { points: points.collect(), closed: from.closed })
}

fn read_curve(j: &Json) -> Option<Path> {
    let points = |name: &str| -> Vec<P> {
        j.get(name).list().iter().map(|p| (p.list().first().and_then(Json::num).unwrap_or(0.0), p.list().get(1).and_then(Json::num).unwrap_or(0.0))).collect()
    };
    let (v, i, o) = (points("v"), points("i"), points("o"));
    let add = |a: P, b: Option<&P>| b.map_or(a, |b| (a.0 + b.0, a.1 + b.1));
    let all: Vec<_> = v.iter().enumerate().map(|(n, p)| (*p, add(*p, i.get(n)), add(*p, o.get(n)))).collect();
    (!all.is_empty()).then(|| Path { points: all, closed: j.get("c").yes() })
}

impl Path {
    fn curves(&self) -> impl Iterator<Item = [P; 4]> {
        let n = self.points.len();
        let count = if self.closed { n } else { n.saturating_sub(1) };
        (0..count).map(move |i| {
            let (a, b) = (&self.points[i], &self.points[(i + 1) % n]);
            [a.0, a.2, b.1, b.0]
        })
    }

    fn moved(&self, m: &Matrix3x2) -> Self {
        Self { points: self.points.iter().map(|p| (apply(m, p.0), apply(m, p.1), apply(m, p.2))).collect(), closed: self.closed }
    }

    /// Only the part between two places along its length. `to` may pass 1 and start over.
    fn trim(&self, from: f32, to: f32) -> Vec<Self> {
        let curves: Vec<_> = self.curves().map(|c| (c, curve_length(&c))).collect();
        let total: f32 = curves.iter().map(|c| c.1).sum();
        if total <= 0.0 || to - from <= 0.0 {
            return vec![];
        }
        let mut out = Vec::new();
        let ranges = if to > 1.0 { vec![(from, 1.0), (0.0, to - 1.0)] } else { vec![(from, to)] };
        for (from, to) in ranges {
            let (from, to) = (from * total, to * total);
            let mut done = 0.0;
            let mut points: Vec<(P, P, P)> = Vec::new();
            for (c, l) in &curves {
                let (a, b) = ((from - done).max(0.0), (to - done).min(*l));
                done += l;
                if *l <= 0.0 || b - a <= 1e-4 {
                    continue;
                }
                let part = cut(c, at_length(c, a / l), at_length(c, b / l));
                match points.last_mut() {
                    Some(last) => last.2 = part[1],
                    None => points.push((part[0], part[0], part[1])),
                }
                points.push((part[3], part[2], part[3]));
            }
            if points.len() > 1 {
                out.push(Self { points, closed: false });
            }
        }
        out
    }
}

/// The piece of a curve between two parameters (de Casteljau).
fn cut(c: &[P; 4], a: f32, b: f32) -> [P; 4] {
    let split = |c: &[P; 4], t: f32| {
        let (p, q, r) = (lerp(c[0], c[1], t), lerp(c[1], c[2], t), lerp(c[2], c[3], t));
        let (s, u) = (lerp(p, q, t), lerp(q, r, t));
        let m = lerp(s, u, t);
        ([c[0], p, s, m], [m, u, r, c[3]])
    };
    let right = split(c, a).1;
    if a >= 1.0 { right } else { split(&right, ((b - a) / (1.0 - a)).clamp(0.0, 1.0)).0 }
}
