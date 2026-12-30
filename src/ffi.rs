use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::ptr::null_mut;
use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, GlyphId, PxScale, ScaleFont, VariableFont};
use memmap2::Mmap;
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap,
    PixmapMut, PixmapPaint, Rect as SkRect, Stroke, Transform,
};

use crate::theme::Rgba;

// ---------- Pure Rust Font Loader & Glyph Cache (ab_glyph + memmap2) ----------

struct LoadedFont {
    _mmap: Mmap,
    ptr: (*const u8, usize),
    index: u32,
    /// For a variable font: how bold it is to be.
    weight: Option<f32>,
}

// SAFETY: `_mmap` is immutable read-only memory mapped for the lifetime of `OnceLock`.
unsafe impl Send for LoadedFont {}
unsafe impl Sync for LoadedFont {}

impl LoadedFont {
    fn load(path: &str, index: u32, weight: Option<f32>) -> Option<Self> {
        let file = File::open(path).ok()?;
        let mmap = unsafe { Mmap::map(&file).ok()? };
        let slice: &[u8] = &mmap;
        let mut fr = FontRef::try_from_slice_and_index(slice, index).ok()?;
        if let Some(w) = weight
            && !fr.set_variation(b"wght", w)
        {
            return None;
        }
        let ptr = (slice.as_ptr(), slice.len());
        Some(Self {
            _mmap: mmap,
            ptr,
            index,
            weight,
        })
    }

    fn font_ref(&self) -> FontRef<'_> {
        let slice = unsafe { std::slice::from_raw_parts(self.ptr.0, self.ptr.1) };
        let mut fr = FontRef::try_from_slice_and_index(slice, self.index).expect("validated font");
        if let Some(w) = self.weight {
            fr.set_variation(b"wght", w);
        }
        fr
    }
}

struct FontPack {
    latin_regular: Option<LoadedFont>,
    latin_bold: Option<LoadedFont>,
    cjk_regular: Option<LoadedFont>,
    cjk_bold: Option<LoadedFont>,
    symbols: Vec<LoadedFont>,
}

fn font_pack() -> &'static FontPack {
    static PACK: OnceLock<FontPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let latin_regular_candidates = [
            ("/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf", 0),
            ("/usr/share/fonts/noto/NotoSans-Regular.ttf", 0),
            ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
        ];
        // The same family as the regular one first, so that bold words don't look like another font's.
        let latin_bold_candidates = [
            ("/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf", Some(700.0)),
            ("/usr/share/fonts/noto/NotoSans-Bold.ttf", None),
            ("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf", None),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", None),
        ];
        let cjk_regular_candidates = [
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
            ("/usr/share/fonts/adobe-source-han-sans/SourceHanSansCN-Regular.otf", 0),
            ("/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc", 0),
        ];
        let cjk_bold_candidates = [
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc", 2),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc", 0),
            ("/usr/share/fonts/adobe-source-han-sans/SourceHanSansCN-Bold.otf", 0),
        ];
        let symbol_candidates = [
            ("/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf", 0),
            ("/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf", 0),
            ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0),
        ];

        let latin_regular = latin_regular_candidates
            .iter()
            .find_map(|(p, idx)| LoadedFont::load(p, *idx, None));
        let latin_bold = latin_bold_candidates
            .iter()
            .find_map(|(p, weight)| LoadedFont::load(p, 0, *weight));
        let cjk_regular = cjk_regular_candidates
            .iter()
            .find_map(|(p, idx)| LoadedFont::load(p, *idx, None));
        let cjk_bold = cjk_bold_candidates
            .iter()
            .find_map(|(p, idx)| LoadedFont::load(p, *idx, None));
        let symbols = symbol_candidates
            .iter()
            .filter_map(|(p, idx)| LoadedFont::load(p, *idx, None))
            .collect();

        FontPack {
            latin_regular,
            latin_bold,
            cjk_regular,
            cjk_bold,
            symbols,
        }
    })
}

impl FontPack {
    #[inline]
    fn em_px_scale(fr: &FontRef<'_>, em_px: f32) -> PxScale {
        let upm = fr.units_per_em().unwrap_or(1000.0).max(1.0);
        let h = fr.height_unscaled().max(upm);
        PxScale::from(em_px * (h / upm))
    }

    #[inline]
    fn prefer_latin(ch: char) -> bool {
        ch.is_ascii()
            || ('\u{00A0}'..='\u{024F}').contains(&ch)
            || matches!(ch, '·' | '…' | '—' | '–' | '×' | '↓' | '↑' | '✓')
    }

    fn resolve(&self, ch: char, bold: bool) -> Option<(u8, FontRef<'_>, GlyphId)> {
        let (latin, latin_slot) = if bold && self.latin_bold.is_some() {
            (self.latin_bold.as_ref(), 1u8)
        } else {
            (self.latin_regular.as_ref(), 0u8)
        };
        let (cjk, cjk_slot) = if bold && self.cjk_bold.is_some() {
            (self.cjk_bold.as_ref(), 3u8)
        } else {
            (self.cjk_regular.as_ref(), 2u8)
        };

        let order = if Self::prefer_latin(ch) {
            [(latin, latin_slot), (cjk, cjk_slot)]
        } else {
            [(cjk, cjk_slot), (latin, latin_slot)]
        };

        for (cand, slot) in order {
            if let Some(f) = cand {
                let fr = f.font_ref();
                let gid = fr.glyph_id(ch);
                if gid.0 != 0 {
                    return Some((slot, fr, gid));
                }
            }
        }
        for (i, sym) in self.symbols.iter().enumerate() {
            let fr = sym.font_ref();
            let gid = fr.glyph_id(ch);
            if gid.0 != 0 {
                return Some((4 + i as u8, fr, gid));
            }
        }
        cjk.or(latin).map(|f| {
            let fr = f.font_ref();
            let gid = fr.glyph_id(ch);
            (cjk_slot, fr, gid)
        })
    }

    /// Returns `(line_height, visual_center_to_baseline)` in physical pixels.
    fn metrics(&self, bold: bool, px: f32) -> (f32, f32) {
        let primary = if bold {
            self.latin_bold
                .as_ref()
                .or(self.latin_regular.as_ref())
                .or(self.cjk_bold.as_ref())
                .or(self.cjk_regular.as_ref())
        } else {
            self.latin_regular.as_ref().or(self.cjk_regular.as_ref())
        };
        if let Some(f) = primary {
            let fr = f.font_ref();
            let scale = Self::em_px_scale(&fr, px);
            let sf = fr.as_scaled(scale);
            let ascent = sf.ascent().min(px * 0.96);
            let descent = sf.descent().max(-px * 0.30);
            let line_h = (ascent - descent).max(px);
            let gid = fr.glyph_id('H');
            let center_off = if gid.0 != 0 {
                let qg = gid.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
                fr.outline_glyph(qg)
                    .map(|og| {
                        let bb = og.px_bounds();
                        -(bb.min.y + bb.max.y) * 0.5
                    })
                    .unwrap_or(px * 0.36)
            } else {
                px * 0.36
            };
            (line_h, center_off)
        } else {
            (px * 1.2, px * 0.36)
        }
    }
}

struct CachedGlyph {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct GlyphKey {
    font_slot: u8,
    glyph_id: u16,
    px_tenths: u16,
}

thread_local! {
    static GLYPH_CACHE: RefCell<HashMap<GlyphKey, CachedGlyph>> = RefCell::new(HashMap::with_capacity(256));
}

// ---------- Pure Rust 2D Surface & Context (tiny-skia + ab_glyph) ----------

pub struct Surface {
    data: *mut u8,
    width: u32,
    height: u32,
    stride: u32,
}

impl Surface {
    pub unsafe fn for_data(data: *mut u8, width: u32, height: u32, stride: u32) -> Option<Self> {
        if data.is_null() || width == 0 || height == 0 || stride < width * 4 {
            return None;
        }
        Some(Self {
            data,
            width,
            height,
            stride,
        })
    }

    pub fn flush(&self) {}

    pub fn context(&self) -> Context {
        self.context_at((0, 0))
    }

    /// Draws as if the top left pixel here were this one of the window.
    pub fn context_at(&self, origin: (i32, i32)) -> Context {
        Context {
            inner: RefCell::new(Canvas {
                origin,
                data: self.data,
                width: self.width,
                height: self.height,
                stride: self.stride,
                state: DrawState::default(),
                stack: Vec::with_capacity(8),
                path: PathBuilder::new(),
                cur_pt: None,
                clip_mask_rect: None,
                clip_mask: None,
            }),
        }
    }
}

#[derive(Clone, Copy)]
struct DrawState {
    scale: f32,
    alpha: f32,
    clip: Option<(i32, i32, i32, i32)>,
    color: Rgba,
    line_width: f32,
    round_caps: bool,
}

impl Default for DrawState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            alpha: 1.0,
            clip: None,
            color: Rgba::rgb(255, 255, 255),
            line_width: 1.0,
            round_caps: false,
        }
    }
}

struct Canvas {
    /// The window's pixel that comes first here. Not (0, 0) only for a [`Layer`].
    origin: (i32, i32),
    data: *mut u8,
    width: u32,
    height: u32,
    stride: u32,
    state: DrawState,
    stack: Vec<DrawState>,
    path: PathBuilder,
    cur_pt: Option<(f32, f32)>,
    clip_mask_rect: Option<(i32, i32, i32, i32)>,
    clip_mask: Option<Mask>,
}

impl Canvas {
    #[inline]
    fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.data, (self.stride * self.height) as usize) }
    }

    /// Wayland `wl_shm::Format::Xrgb8888` on little-endian stores `[B, G, R, X]`.
    /// Swapping R and B when constructing `tiny_skia::Color` lets tiny-skia write
    /// directly into the SHM buffer with zero post-pass swizzle.
    #[inline]
    fn skia_paint(c: Rgba) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(c.2, c.1, c.0, c.3));
        paint.anti_alias = true;
        paint
    }

    fn ensure_clip_mask(&mut self) -> Option<&Mask> {
        let Some((x0, y0, x1, y1)) = self.state.clip else {
            return None;
        };
        if x0 <= 0 && y0 <= 0 && x1 >= self.width as i32 && y1 >= self.height as i32 {
            return None;
        }
        if self.clip_mask_rect != Some((x0, y0, x1, y1)) {
            let mut mask = Mask::new(self.width, self.height)?;
            let w = self.width as usize;
            let data = mask.data_mut();
            let cy0 = y0.clamp(0, self.height as i32) as usize;
            let cy1 = y1.clamp(0, self.height as i32) as usize;
            let cx0 = x0.clamp(0, self.width as i32) as usize;
            let cx1 = x1.clamp(0, self.width as i32) as usize;
            if cx0 < cx1 {
                for y in cy0..cy1 {
                    let row = y * w;
                    data[row + cx0..row + cx1].fill(255);
                }
            }
            self.clip_mask = Some(mask);
            self.clip_mask_rect = Some((x0, y0, x1, y1));
        }
        self.clip_mask.as_ref()
    }

    #[inline]
    fn mul_alpha(c: Rgba, alpha: f32) -> Rgba {
        if alpha >= 0.999 {
            c
        } else {
            Rgba(c.0, c.1, c.2, ((c.3 as f32 * alpha).round().clamp(0.0, 255.0)) as u8)
        }
    }

    /// Whether some of this path has to be cut off, for which the mask is then ready. None if all of it would be.
    fn clips(&mut self, path: &Path, tf: Transform, around: f32) -> Option<bool> {
        let Some((x0, y0, x1, y1)) = self.state.clip else { return Some(false) };
        if let Some(b) = path.bounds().transform(tf) {
            let around = around + 1.0;
            let (l, t, r, b) = (b.left() - around, b.top() - around, b.right() + around, b.bottom() + around);
            let (x0, y0, x1, y1) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32);
            if r <= x0 || l >= x1 || b <= y0 || t >= y1 {
                return None;
            }
            if l >= x0 && t >= y0 && r <= x1 && b <= y1 {
                return Some(false);
            }
        }
        Some(self.ensure_clip_mask().is_some())
    }

    fn transform(&self) -> Transform {
        Transform::from_scale(self.state.scale, self.state.scale)
            .post_translate(-self.origin.0 as f32, -self.origin.1 as f32)
    }

    fn fill_path(&mut self, path: &Path) {
        let col = Self::mul_alpha(self.state.color, self.state.alpha);
        if col.3 == 0 {
            return;
        }
        let paint = Self::skia_paint(col);
        let tf = self.transform();
        let Some(has_clip) = self.clips(path, tf, 0.0) else { return };
        let w = self.width;
        let h = self.height;
        let len = (self.stride * self.height) as usize;
        let slice = unsafe { std::slice::from_raw_parts_mut(self.data, len) };
        if let Some(mut pixmap) = PixmapMut::from_bytes(slice, w, h) {
            let mask = if has_clip { self.clip_mask.as_ref() } else { None };
            pixmap.fill_path(path, &paint, FillRule::Winding, tf, mask);
        }
    }

    fn stroke_path(&mut self, path: &Path) {
        let col = Self::mul_alpha(self.state.color, self.state.alpha);
        if col.3 == 0 {
            return;
        }
        let paint = Self::skia_paint(col);
        let mut stroke = Stroke {
            width: self.state.line_width,
            ..Stroke::default()
        };
        if self.state.round_caps {
            stroke.line_cap = LineCap::Round;
            stroke.line_join = LineJoin::Round;
        }
        let tf = self.transform();
        let Some(has_clip) = self.clips(path, tf, stroke.width * self.state.scale) else { return };
        let w = self.width;
        let h = self.height;
        let len = (self.stride * self.height) as usize;
        let slice = unsafe { std::slice::from_raw_parts_mut(self.data, len) };
        if let Some(mut pixmap) = PixmapMut::from_bytes(slice, w, h) {
            let mask = if has_clip { self.clip_mask.as_ref() } else { None };
            pixmap.stroke_path(path, &paint, &stroke, tf, mask);
        }
    }

    fn add_arc(&mut self, xc: f32, yc: f32, r: f32, mut a1: f32, mut a2: f32) {
        if r <= 0.0 {
            return;
        }
        while a2 < a1 {
            a2 += std::f32::consts::TAU;
        }
        let total = (a2 - a1).min(std::f32::consts::TAU);
        let segs = ((total / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
        let step = total / segs as f32;
        let k = (4.0 / 3.0) * (step * 0.25).tan();

        let sx = xc + r * a1.cos();
        let sy = yc + r * a1.sin();
        if self.cur_pt.is_none() {
            self.path.move_to(sx, sy);
        } else {
            self.path.line_to(sx, sy);
        }

        for i in 0..segs {
            let t0 = a1 + step * i as f32;
            let t1 = t0 + step;
            let (c0, s0) = (t0.cos(), t0.sin());
            let (c1, s1) = (t1.cos(), t1.sin());
            let x1 = xc + r * (c0 - k * s0);
            let y1 = yc + r * (s0 + k * c0);
            let x2 = xc + r * (c1 + k * s1);
            let y2 = yc + r * (s1 - k * c1);
            let ex = xc + r * c1;
            let ey = yc + r * s1;
            self.path.cubic_to(x1, y1, x2, y2, ex, ey);
            self.cur_pt = Some((ex, ey));
        }
        a1 = a2;
        let _ = a1;
    }

    /// The corners are those of the desktop: a superellipse that goes over into the edges, as in niri's
    /// `geometry-corner-smoothing`. What ends in half circles stays as it is.
    fn push_rounded_rect_subpath(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32, scale: f32) {
        let half = w.min(h) * 0.5;
        let r = r.min(half).max(0.0);
        if r <= 0.1 {
            if let Some(rect) = SkRect::from_xywh(x, y, w, h) {
                pb.push_rect(rect);
            }
            return;
        }
        // Without room for all of it there's less smoothing.
        let smooth = SMOOTHING.get().min(half / r - 1.0).max(0.0);
        if smooth < 0.01 {
            const K: f32 = 0.5522848; // 4/3 * tan(pi/8)
            let kr = r * K;
            pb.move_to(x + r, y);
            pb.line_to(x + w - r, y);
            pb.cubic_to(x + w - r + kr, y, x + w, y + r - kr, x + w, y + r);
            pb.line_to(x + w, y + h - r);
            pb.cubic_to(x + w, y + h - r + kr, x + w - r + kr, y + h, x + w - r, y + h);
            pb.line_to(x + r, y + h);
            pb.cubic_to(x + r - kr, y + h, x, y + h - r + kr, x, y + h - r);
            pb.line_to(x, y + r);
            pb.cubic_to(x, y + r - kr, x + r - kr, y, x + r, y);
            pb.close();
            return;
        }
        let (n, bend) = Self::corner(r, smooth, scale);
        let (right, bottom) = (x + w, y + h);
        for i in 0..=n {
            let (a, b) = bend(i);
            if i == 0 { pb.move_to(right - a, y + b) } else { pb.line_to(right - a, y + b) }
        }
        for i in (0..=n).rev() {
            let (a, b) = bend(i);
            pb.line_to(right - a, bottom - b);
        }
        for i in 0..=n {
            let (a, b) = bend(i);
            pb.line_to(x + a, bottom - b);
        }
        for i in (0..=n).rev() {
            let (a, b) = bend(i);
            pb.line_to(x + a, y + b);
        }
        pb.close();
    }

    /// How many steps a corner takes from the top edge to the right one, and each as distances from where they'd meet.
    fn corner(r: f32, smooth: f32, scale: f32) -> (usize, impl Fn(usize) -> (f32, f32)) {
        let reach = (1.0 + smooth) * r;
        let n = ((reach * scale * 0.7).ceil() as usize).clamp(8, 48);
        let e = 2.0 / superellipse_power(smooth);
        (n, move |i| {
            let (sin, cos) = (i as f32 / n as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
            (reach * (1.0 - sin.max(0.0).powf(e)), reach * (1.0 - cos.max(0.0).powf(e)))
        })
    }

    /// The top or the bottom of a rounded rectangle, at least as high as its corners reach.
    #[allow(clippy::too_many_arguments)]
    fn push_rounded_end(pb: &mut PathBuilder, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, scale: f32, top: bool) {
        let half = (x1 - x0) * 0.5;
        let r = r.min(half);
        let smooth = SMOOTHING.get().min(half / r.max(0.01) - 1.0).max(0.0);
        let (n, bend) = Self::corner(r, smooth, scale);
        // From the edge that's square to the round one.
        let (flat, round, way) = if top { (y1, y0, 1.0) } else { (y0, y1, -1.0) };
        pb.move_to(x0, flat);
        for i in (0..=n).rev() {
            let (a, b) = bend(i);
            pb.line_to(x0 + a, round + b * way);
        }
        for i in 0..=n {
            let (a, b) = bend(i);
            pb.line_to(x1 - a, round + b * way);
        }
        pb.line_to(x1, flat);
        pb.close();
    }

    /// The same place with its edges on whole pixels, so that they're sharp at any scale.
    fn snapped(&self, x: f64, y: f64, w: f64, h: f64) -> (f32, f32, f32, f32) {
        let s = self.state.scale;
        let on = |v: f64| (v as f32 * s).round() / s;
        let (x0, y0) = (on(x), on(y));
        (x0, y0, on(x + w) - x0, on(y + h) - y0)
    }
}

thread_local! {
    static SMOOTHING: Cell<f32> = const { Cell::new(0.45) };
}

/// How far corners reach past their radius along the edges, in radii, from 0 to 1.
pub fn set_smoothing(s: f64) {
    SMOOTHING.set(s.clamp(0.0, 1.0) as f32);
}

/// The whole points inside of a rounded rectangle, as rows of it.
pub fn rounded_rows(x: f64, y: f64, w: f64, h: f64, r: f64) -> Vec<(i32, i32, i32, i32)> {
    let half = w.min(h) * 0.5;
    let r = r.min(half);
    let smooth = (SMOOTHING.get() as f64).min(half / r.max(0.01) - 1.0).max(0.0);
    let (reach, p) = ((1.0 + smooth) * r, superellipse_power(smooth as f32) as f64);
    let (up, down) = (|v: f64| (v - 0.01).ceil() as i32, |v: f64| (v + 0.01).floor() as i32);
    let mut rows: Vec<(i32, i32, i32, i32)> = Vec::new();
    for row in up(y)..down(y + h) {
        // How far into a corner its middle is.
        let v = reach - (row as f64 + 0.5 - y).min(y + h - row as f64 - 0.5);
        let inset = if v > 0.0 { reach * (1.0 - (1.0 - (v / reach).min(1.0).powf(p)).powf(1.0 / p)) } else { 0.0 };
        let (from, to) = (up(x + inset), down(x + w - inset));
        match rows.last_mut() {
            Some(l) if l.0 == from && l.2 == to - from => l.3 += 1,
            _ if to > from => rows.push((from, row, to - from, 1)),
            _ => {}
        }
    }
    rows
}

/// `u^p + v^p <= 1` is what's inside of a corner.
fn superellipse_power(smooth: f32) -> f32 {
    2f32.ln() / -(1.0 - 0.29289 / (1.0 + smooth)).ln()
}

/// A picture of a part of the window, to be drawn again smaller and fainter.
pub struct Layer {
    pixels: Pixmap,
    origin: (i32, i32),
}

pub struct Context {
    inner: RefCell<Canvas>,
}

impl Context {
    pub fn save(&self) {
        let mut c = self.inner.borrow_mut();
        let st = c.state;
        c.stack.push(st);
    }

    pub fn restore(&self) {
        let mut c = self.inner.borrow_mut();
        if let Some(st) = c.stack.pop() {
            c.state = st;
        }
    }

    pub fn set_color(&self, color: Rgba) {
        self.inner.borrow_mut().state.color = color;
    }

    pub fn scale(&self, sx: f64, _sy: f64) {
        self.inner.borrow_mut().state.scale *= sx as f32;
    }

    pub fn set_alpha(&self, a: f32) {
        self.inner.borrow_mut().state.alpha *= a.clamp(0.0, 1.0);
    }

    pub fn new_path(&self) {
        let mut c = self.inner.borrow_mut();
        c.path = PathBuilder::new();
        c.cur_pt = None;
    }

    pub fn move_to(&self, x: f64, y: f64) {
        let mut c = self.inner.borrow_mut();
        let (x, y) = (x as f32, y as f32);
        c.path.move_to(x, y);
        c.cur_pt = Some((x, y));
    }

    pub fn line_to(&self, x: f64, y: f64) {
        let mut c = self.inner.borrow_mut();
        let (x, y) = (x as f32, y as f32);
        c.path.line_to(x, y);
        c.cur_pt = Some((x, y));
    }

    pub fn arc(&self, xc: f64, yc: f64, r: f64, a1: f64, a2: f64) {
        self.inner
            .borrow_mut()
            .add_arc(xc as f32, yc as f32, r as f32, a1 as f32, a2 as f32);
    }

    pub fn close_path(&self) {
        let mut c = self.inner.borrow_mut();
        c.path.close();
        c.cur_pt = None;
    }

    pub fn set_line_width(&self, w: f64) {
        self.inner.borrow_mut().state.line_width = w as f32;
    }

    pub fn set_round_caps(&self) {
        self.inner.borrow_mut().state.round_caps = true;
    }

    pub fn clip_rect(&self, x: f64, y: f64, w: f64, h: f64) {
        let mut c = self.inner.borrow_mut();
        let s = c.state.scale;
        let (ox, oy) = c.origin;
        let nx0 = (x as f32 * s).floor() as i32 - ox;
        let ny0 = (y as f32 * s).floor() as i32 - oy;
        let nx1 = ((x + w) as f32 * s).ceil() as i32 - ox;
        let ny1 = ((y + h) as f32 * s).ceil() as i32 - oy;
        c.state.clip = Some(match c.state.clip {
            Some((ox0, oy0, ox1, oy1)) => (ox0.max(nx0), oy0.max(ny0), ox1.min(nx1), oy1.min(ny1)),
            None => (nx0, ny0, nx1, ny1),
        });
    }

    pub fn stroke(&self) {
        let mut c = self.inner.borrow_mut();
        let pb = std::mem::replace(&mut c.path, PathBuilder::new());
        c.cur_pt = None;
        if let Some(path) = pb.finish() {
            c.stroke_path(&path);
        }
    }

    pub fn fill(&self) {
        let mut c = self.inner.borrow_mut();
        let pb = std::mem::replace(&mut c.path, PathBuilder::new());
        c.cur_pt = None;
        if let Some(path) = pb.finish() {
            c.fill_path(&path);
        }
    }

    pub fn fill_rect(&self, x: f64, y: f64, w: f64, h: f64, color: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let mut c = self.inner.borrow_mut();
        let color = Canvas::mul_alpha(color, c.state.alpha);
        if color.3 == 0 {
            return;
        }
        let s = c.state.scale;
        let (ox, oy) = c.origin;
        let mut x0 = (x as f32 * s).round() as i32 - ox;
        let mut y0 = (y as f32 * s).round() as i32 - oy;
        let mut x1 = ((x + w) as f32 * s).round() as i32 - ox;
        let mut y1 = ((y + h) as f32 * s).round() as i32 - oy;
        if let Some((cx0, cy0, cx1, cy1)) = c.state.clip {
            x0 = x0.max(cx0);
            y0 = y0.max(cy0);
            x1 = x1.min(cx1);
            y1 = y1.min(cy1);
        }
        x0 = x0.clamp(0, c.width as i32);
        y0 = y0.clamp(0, c.height as i32);
        x1 = x1.clamp(0, c.width as i32);
        y1 = y1.clamp(0, c.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let stride = c.stride as usize;
        let buf = c.bytes_mut();
        if color.3 == 255 {
            let px = u32::from_le_bytes([color.2, color.1, color.0, 255]);
            for row in y0 as usize..y1 as usize {
                let start = row * stride + x0 as usize * 4;
                let end = row * stride + x1 as usize * 4;
                let (_, pixels, _) = unsafe { buf[start..end].align_to_mut::<u32>() };
                pixels.fill(px);
            }
        } else {
            let sa = color.3 as u32;
            let inv = 255 - sa;
            let sr = color.0 as u32 * sa;
            let sg = color.1 as u32 * sa;
            let sb = color.2 as u32 * sa;
            for row in y0 as usize..y1 as usize {
                let base = row * stride;
                for col in x0 as usize..x1 as usize {
                    let i = base + col * 4;
                    buf[i] = ((sb + buf[i] as u32 * inv + 127) / 255) as u8;
                    buf[i + 1] = ((sg + buf[i + 1] as u32 * inv + 127) / 255) as u8;
                    buf[i + 2] = ((sr + buf[i + 2] as u32 * inv + 127) / 255) as u8;
                    buf[i + 3] = ((255 * sa + buf[i + 3] as u32 * inv + 127) / 255) as u8;
                }
            }
        }
    }

    pub fn fill_rounded_rect(&self, x: f64, y: f64, w: f64, h: f64, r: f64, color: Rgba) {
        if w <= 0.0 || h <= 0.0 || color.3 == 0 {
            return;
        }
        let mut c = self.inner.borrow_mut();
        let scale = c.state.scale;
        // Dots and thin bars would change their shape.
        let (x, y, w, h) = if w.min(h) >= 12.0 { c.snapped(x, y, w, h) } else { (x as f32, y as f32, w as f32, h as f32) };
        // Between its corners a high one is a plain rectangle, which is quicker. The parts meet on whole pixels.
        let end = ((r as f32 * (1.0 + SMOOTHING.get()) * scale).ceil() + 1.0) / scale;
        let middle = h - end * 2.0;
        let prev = c.state.color;
        c.state.color = color;
        if middle * scale >= 32.0 {
            let (px0, py0) = ((x * scale).round(), (y * scale).round());
            let (px1, py1) = (((x + w) * scale).round(), ((y + h) * scale).round());
            let reach = (end * scale).round();
            for top in [true, false] {
                let (from, to) = if top { (py0, py0 + reach) } else { (py1 - reach, py1) };
                let mut pb = PathBuilder::new();
                Canvas::push_rounded_end(&mut pb, px0 / scale, from / scale, px1 / scale, to / scale, r as f32, scale, top);
                if let Some(path) = pb.finish() {
                    c.fill_path(&path);
                }
            }
            c.state.color = prev;
            drop(c);
            let (y0, y1) = (((py0 + reach) / scale) as f64, ((py1 - reach) / scale) as f64);
            self.fill_rect(x as f64, y0, w as f64, y1 - y0, color);
            return;
        }
        let mut pb = PathBuilder::new();
        Canvas::push_rounded_rect_subpath(&mut pb, x, y, w, h, r as f32, scale);
        if let Some(path) = pb.finish() {
            c.fill_path(&path);
        }
        c.state.color = prev;
    }

    /// A line along the inside of a rounded rectangle's edge.
    pub fn border(&self, x: f64, y: f64, w: f64, h: f64, r: f64, width: f64, color: Rgba) {
        if w <= 0.0 || h <= 0.0 || color.3 == 0 {
            return;
        }
        let mut c = self.inner.borrow_mut();
        let scale = c.state.scale;
        let (x, y, w, h) = c.snapped(x, y, w, h);
        let width = (width as f32 * scale).round().max(1.0) / scale;
        let half = width * 0.5;
        let mut pb = PathBuilder::new();
        Canvas::push_rounded_rect_subpath(&mut pb, x + half, y + half, w - width, h - width, r as f32 - half, scale);
        if let Some(path) = pb.finish() {
            let (color_before, width_before) = (c.state.color, c.state.line_width);
            (c.state.color, c.state.line_width) = (color, width);
            c.stroke_path(&path);
            (c.state.color, c.state.line_width) = (color_before, width_before);
        }
    }

    /// The shadow of what floats, a little below it. There's none under that itself.
    pub fn shadow(&self, x: f64, y: f64, w: f64, h: f64, r: f64, blur: f64) {
        let mut c = self.inner.borrow_mut();
        let (scale, origin) = (c.state.scale, c.origin);
        let strength = 102.0 * c.state.alpha;
        let (x, y, w, h) = c.snapped(x, y, w, h);
        let (x, y, w, h) = (x * scale - origin.0 as f32, y * scale - origin.1 as f32, w * scale, h * scale);
        let (r, blur) = ((r as f32 * scale).min(w * 0.5).min(h * 0.5), (blur as f32 * scale).max(1.0));
        let drop = blur * 0.25;
        // How far a point is from the edge of such a rectangle, this far down.
        let away = |px: f32, py: f32, down: f32| {
            let dx = (px - x - w * 0.5).abs() - w * 0.5 + r;
            let dy = (py - y - down - h * 0.5).abs() - h * 0.5 + r;
            dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
        };
        let (x0, x1) = ((x - blur).floor().max(0.0) as usize, (x + w + blur).ceil().clamp(0.0, c.width as f32) as usize);
        let (y0, y1) = ((y + drop - blur).floor().max(0.0) as usize, (y + h + drop + blur).ceil().clamp(0.0, c.height as f32) as usize);
        let stride = c.stride as usize;
        let buf = c.bytes_mut();
        for row in y0..y1 {
            let py = row as f32 + 0.5;
            // Between the corners a row is the same all along, and hidden where what floats is.
            let level = py > y + r && py < y + h - r;
            let flat = (x + r + 1.0).ceil() as usize..(x + w - r - 1.0).max(0.0) as usize;
            let mut col = x0;
            while col < x1 {
                let px = col as f32 + 0.5;
                if level && px > x + 1.0 && px < x + w - 1.0 {
                    col = ((x + w - 1.0) as usize).max(col + 1);
                    continue;
                }
                let end = if flat.contains(&col) { flat.end.min(x1) } else { col + 1 };
                let k = if away(px, py, 0.0) > -2.0 { (0.5 - away(px, py, drop) / blur * 0.5).clamp(0.0, 1.0) } else { 0.0 };
                let a = (k * k * (3.0 - 2.0 * k) * strength).round() as u32;
                if a > 0 {
                    for px in buf[row * stride + col * 4..row * stride + end * 4].chunks_exact_mut(4) {
                        for b in &mut px[..3] {
                            *b = ((*b as u32 * (255 - a) + 127) / 255) as u8;
                        }
                        px[3] = ((255 * a + px[3] as u32 * (255 - a) + 127) / 255) as u8;
                    }
                }
                col = end;
            }
        }
    }

    /// Goes through `draw` without anything to be seen of it.
    pub fn nowhere(&self, draw: impl FnOnce(&Context)) {
        let mut pixel = [0u32; 1];
        // SAFETY: the pixel outlives the surface.
        if let Some(surface) = unsafe { Surface::for_data(pixel.as_mut_ptr().cast(), 1, 1, 4) } {
            let cr = surface.context();
            cr.scale(self.inner.borrow().state.scale as f64, 1.0);
            draw(&cr);
        }
    }

    /// What `draw` draws within this part of the window, by itself.
    pub fn layer(&self, x: f64, y: f64, w: f64, h: f64, draw: impl FnOnce(&Context)) -> Option<Layer> {
        let (scale, width, height) = {
            let c = self.inner.borrow();
            (c.state.scale, c.width as i32, c.height as i32)
        };
        let px = |v: f64| (v as f32 * scale).round() as i32;
        let (x0, y0) = (px(x).max(0), px(y).max(0));
        let (x1, y1) = (px(x + w).min(width), px(y + h).min(height));
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        let mut pixels = Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32)?;
        let (pw, ph) = (pixels.width(), pixels.height());
        {
            // SAFETY: the pixels outlive the surface, and nothing else touches them meanwhile.
            let surface = unsafe { Surface::for_data(pixels.data_mut().as_mut_ptr(), pw, ph, pw * 4) }?;
            let cr = surface.context_at((x0, y0));
            cr.scale(scale as f64, scale as f64);
            draw(&cr);
        }
        Some(Layer { pixels, origin: (x0, y0) })
    }

    /// Draws all of it at `size`, up to 1, where the point `at` stays in its place.
    pub fn draw_layer(&self, layer: &Layer, at: (f64, f64), size: f32, alpha: f32) {
        let mut c = self.inner.borrow_mut();
        let k = 1.0 - size;
        let (ax, ay) = (at.0 as f32 * c.state.scale, at.1 as f32 * c.state.scale);
        let tf = Transform::from_row(
            size,
            0.0,
            0.0,
            size,
            layer.origin.0 as f32 * size + ax * k - c.origin.0 as f32,
            layer.origin.1 as f32 * size + ay * k - c.origin.1 as f32,
        );
        let paint = PixmapPaint { opacity: alpha.clamp(0.0, 1.0), quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
        let (w, h) = (c.width, c.height);
        if let Some(mut to) = PixmapMut::from_bytes(c.bytes_mut(), w, h) {
            to.draw_pixmap(0, 0, layer.pixels.as_ref(), &paint, tf, None);
        }
    }

    pub fn measure_text(&self, text: &str, size_px: f64, bold: bool) -> (f64, f64) {
        let scale = self.inner.borrow().state.scale;
        let px = (size_px as f32 * scale).max(6.0);
        let pack = font_pack();
        let (line_h, _) = pack.metrics(bold, px);
        let mut pen_x = 0.0f32;
        for ch in text.chars() {
            if let Some((_, fr, gid)) = pack.resolve(ch, bold) {
                pen_x += fr.as_scaled(FontPack::em_px_scale(&fr, px)).h_advance(gid);
            }
        }
        ((pen_x / scale) as f64, (line_h / scale) as f64)
    }

    /// Draws text left-aligned at `x` and optically vertically centered on `cy`.
    pub fn draw_text_vcentered(
        &self,
        text: &str,
        x: f64,
        cy: f64,
        size_px: f64,
        color: Rgba,
        bold: bool,
        max_w: Option<f64>,
    ) {
        if text.is_empty() || color.3 == 0 {
            return;
        }
        let mut c = self.inner.borrow_mut();
        let color = Canvas::mul_alpha(color, c.state.alpha);
        if color.3 == 0 {
            return;
        }
        let scale = c.state.scale;
        let px = (size_px as f32 * scale).max(6.0);
        let px_tenths = (px * 10.0).round().clamp(10.0, u16::MAX as f32) as u16;
        let pack = font_pack();
        let (_, center_off) = pack.metrics(bold, px);

        let max_phys_w = max_w.map(|mw| (mw.max(1.0) as f32) * scale);
        let ellip_w = if max_phys_w.is_some() {
            pack.resolve('…', bold)
                .map(|(_, fr, gid)| fr.as_scaled(FontPack::em_px_scale(&fr, px)).h_advance(gid))
                .unwrap_or(px * 0.6)
        } else {
            0.0
        };

        // Determine characters to render (with clean ellipsis if max_w exceeded)
        let mut draw_chars: Vec<char> = Vec::with_capacity(text.chars().count());
        let mut total_w = 0.0f32;
        let mut truncated = false;
        for ch in text.chars() {
            let adv = pack
                .resolve(ch, bold)
                .map(|(_, fr, gid)| fr.as_scaled(FontPack::em_px_scale(&fr, px)).h_advance(gid))
                .unwrap_or(0.0);
            if let Some(lim) = max_phys_w
                && total_w + adv > lim
            {
                truncated = true;
                break;
            }
            total_w += adv;
            draw_chars.push(ch);
        }
        if truncated && let Some(lim) = max_phys_w {
            while let Some(last) = draw_chars.pop() {
                if total_w + ellip_w <= lim {
                    draw_chars.push(last);
                    break;
                }
                let adv = pack
                    .resolve(last, bold)
                    .map(|(_, fr, gid)| fr.as_scaled(FontPack::em_px_scale(&fr, px)).h_advance(gid))
                    .unwrap_or(0.0);
                total_w -= adv;
                if total_w + ellip_w <= lim {
                    break;
                }
            }
            draw_chars.push('…');
        }

        let (clip_x0, clip_y0, clip_x1, clip_y1) = match c.state.clip {
            Some((cx0, cy0, cx1, cy1)) => (
                cx0.clamp(0, c.width as i32),
                cy0.clamp(0, c.height as i32),
                cx1.clamp(0, c.width as i32),
                cy1.clamp(0, c.height as i32),
            ),
            None => (0, 0, c.width as i32, c.height as i32),
        };
        if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            return;
        }

        let mut pen_x = (x as f32) * scale - c.origin.0 as f32;
        let base_y = (cy as f32) * scale - c.origin.1 as f32 + center_off;
        let stride = c.stride as usize;
        let buf = c.bytes_mut();
        let (cr, cg, cb, ca) = (color.0 as u32, color.1 as u32, color.2 as u32, color.3 as u32);

        GLYPH_CACHE.with(|cache_cell| {
            let mut cache = cache_cell.borrow_mut();
            for ch in draw_chars {
                let Some((font_slot, fr, gid)) = pack.resolve(ch, bold) else {
                    continue;
                };
                let em_scale = FontPack::em_px_scale(&fr, px);
                let sf = fr.as_scaled(em_scale);
                let adv = sf.h_advance(gid);
                let key = GlyphKey {
                    font_slot,
                    glyph_id: gid.0,
                    px_tenths,
                };
                let glyph = cache.entry(key).or_insert_with(|| {
                    let qg = gid.with_scale_and_position(em_scale, ab_glyph::point(0.0, 0.0));
                    if let Some(og) = fr.outline_glyph(qg) {
                        let bb = og.px_bounds();
                        let gw = bb.width().ceil().max(0.0) as u32;
                        let gh = bb.height().ceil().max(0.0) as u32;
                        let mut alpha = vec![0u8; (gw * gh) as usize];
                        og.draw(|gx, gy, cov| {
                            let idx = (gy * gw + gx) as usize;
                            if idx < alpha.len() {
                                alpha[idx] = (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                            }
                        });
                        CachedGlyph {
                            left: bb.min.x.floor() as i32,
                            top: bb.min.y.floor() as i32,
                            width: gw,
                            height: gh,
                            alpha,
                        }
                    } else {
                        CachedGlyph {
                            left: 0,
                            top: 0,
                            width: 0,
                            height: 0,
                            alpha: Vec::new(),
                        }
                    }
                });

                if glyph.width > 0 && glyph.height > 0 {
                    let gx0 = pen_x.round() as i32 + glyph.left;
                    let gy0 = base_y.round() as i32 + glyph.top;
                    let gw = glyph.width as i32;
                    let gh = glyph.height as i32;

                    let sx0 = (clip_x0 - gx0).max(0);
                    let sy0 = (clip_y0 - gy0).max(0);
                    let sx1 = (clip_x1 - gx0).min(gw);
                    let sy1 = (clip_y1 - gy0).min(gh);

                    for sy in sy0..sy1 {
                        let dst_row = (gy0 + sy) as usize * stride;
                        let src_row = (sy as u32 * glyph.width) as usize;
                        for sx in sx0..sx1 {
                            let cov = glyph.alpha[src_row + sx as usize] as u32;
                            if cov == 0 {
                                continue;
                            }
                            let a = if ca == 255 { cov } else { (cov * ca + 127) / 255 };
                            let i = dst_row + (gx0 + sx) as usize * 4;
                            if a == 255 {
                                buf[i] = cb as u8;
                                buf[i + 1] = cg as u8;
                                buf[i + 2] = cr as u8;
                                buf[i + 3] = 255;
                            } else {
                                let inv = 255 - a;
                                buf[i] = ((cb * a + buf[i] as u32 * inv + 127) / 255) as u8;
                                buf[i + 1] = ((cg * a + buf[i + 1] as u32 * inv + 127) / 255) as u8;
                                buf[i + 2] = ((cr * a + buf[i + 2] as u32 * inv + 127) / 255) as u8;
                                buf[i + 3] = ((255 * a + buf[i + 3] as u32 * inv + 127) / 255) as u8;
                            }
                        }
                    }
                }
                pen_x += adv;
            }
        });
    }

    pub fn draw_text_centered(
        &self,
        text: &str,
        cx: f64,
        cy: f64,
        size_px: f64,
        color: Rgba,
        bold: bool,
    ) {
        let (w, _) = self.measure_text(text, size_px, bold);
        self.draw_text_vcentered(text, cx - w * 0.5, cy, size_px, color, bold, None);
    }
}

// ---------- libxkbcommon FFI ----------

#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_context_new(flags: c_int) -> *mut c_void;
    fn xkb_context_unref(ctx: *mut c_void);
    fn xkb_keymap_new_from_string(
        ctx: *mut c_void,
        string: *const c_char,
        format: c_int,
        flags: c_int,
    ) -> *mut c_void;
    fn xkb_keymap_unref(keymap: *mut c_void);
    fn xkb_keymap_key_repeats(keymap: *mut c_void, key: u32) -> c_int;
    fn xkb_state_new(keymap: *mut c_void) -> *mut c_void;
    fn xkb_state_unref(state: *mut c_void);
    fn xkb_state_update_mask(
        state: *mut c_void,
        depressed_mods: u32,
        latched_mods: u32,
        locked_mods: u32,
        depressed_layout: u32,
        latched_layout: u32,
        locked_layout: u32,
    ) -> c_int;
    fn xkb_state_key_get_one_sym(state: *mut c_void, key: u32) -> u32;
    fn xkb_state_key_get_utf8(state: *mut c_void, key: u32, buf: *mut c_char, size: usize) -> c_int;
    fn xkb_state_mod_name_is_active(state: *mut c_void, name: *const c_char, ty: c_int) -> c_int;
}

pub struct Xkb {
    ctx: *mut c_void,
    keymap: *mut c_void,
    state: *mut c_void,
}

impl Xkb {
    pub fn new() -> Self {
        Self {
            ctx: unsafe { xkb_context_new(0) },
            keymap: null_mut(),
            state: null_mut(),
        }
    }

    pub fn load_keymap_fd(&mut self, fd: i32, size: u32) {
        unsafe {
            let ptr = libc::mmap(null_mut(), size as usize, libc::PROT_READ, libc::MAP_PRIVATE, fd, 0);
            if ptr == libc::MAP_FAILED {
                return;
            }
            if !self.state.is_null() {
                xkb_state_unref(self.state);
                self.state = null_mut();
            }
            if !self.keymap.is_null() {
                xkb_keymap_unref(self.keymap);
                self.keymap = null_mut();
            }
            self.keymap = xkb_keymap_new_from_string(self.ctx, ptr.cast(), 1, 0);
            libc::munmap(ptr, size as usize);
            if !self.keymap.is_null() {
                self.state = xkb_state_new(self.keymap);
            }
        }
    }

    pub fn update_mods(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if !self.state.is_null() {
            unsafe {
                xkb_state_update_mask(self.state, depressed, latched, locked, 0, 0, group);
            }
        }
    }

    pub fn key_sym(&self, wl_key: u32) -> u32 {
        if self.state.is_null() {
            return 0;
        }
        unsafe { xkb_state_key_get_one_sym(self.state, wl_key + 8) }
    }

    pub fn repeats(&self, wl_key: u32) -> bool {
        !self.keymap.is_null() && unsafe { xkb_keymap_key_repeats(self.keymap, wl_key + 8) == 1 }
    }

    pub fn key_utf8(&self, wl_key: u32) -> String {
        if self.state.is_null() {
            return String::new();
        }
        let mut buf = [0u8; 32];
        let n = unsafe { xkb_state_key_get_utf8(self.state, wl_key + 8, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return String::new();
        }
        CStr::from_bytes_until_nul(&buf)
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or("")
            .to_string()
    }

    pub fn mod_active(&self, name: &CStr) -> bool {
        if self.state.is_null() {
            return false;
        }
        unsafe { xkb_state_mod_name_is_active(self.state, name.as_ptr(), 8) == 1 }
    }

    pub fn mods(&self) -> Mods {
        Mods { ctrl: self.mod_active(c"Control"), shift: self.mod_active(c"Shift") }
    }
}

/// Which of the keys that change what others do are down.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
}

impl Drop for Xkb {
    fn drop(&mut self) {
        unsafe {
            if !self.state.is_null() {
                xkb_state_unref(self.state);
            }
            if !self.keymap.is_null() {
                xkb_keymap_unref(self.keymap);
            }
            if !self.ctx.is_null() {
                xkb_context_unref(self.ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_lands_in_the_same_place_on_a_part() {
        let at = |origin: (i32, i32)| {
            let mut bytes = vec![0u8; 40 * 40 * 4];
            // SAFETY: the bytes outlive the surface.
            let surface = unsafe { Surface::for_data(bytes.as_mut_ptr(), 40, 40, 160) }.unwrap();
            let cr = surface.context_at(origin);
            let mut pixels = Pixmap::new(4, 4).unwrap();
            pixels.fill(tiny_skia::Color::WHITE);
            cr.draw_layer(&Layer { pixels, origin: (105, 210) }, (0.0, 0.0), 1.0, 1.0);
            bytes.chunks(4).position(|p| p[3] != 0)
        };
        assert_eq!(at((100, 200)), Some(10 * 40 + 5));
        assert_eq!(at((0, 0)), None);
    }

    #[test]
    fn rows_fill_a_rounded_rectangle() {
        let rows = rounded_rows(10.0, 20.0, 100.0, 60.0, 16.0);
        assert_eq!(rows.iter().map(|r| r.3).sum::<i32>(), 60);
        assert!(rows.iter().all(|r| r.0 >= 10 && r.0 + r.2 <= 110 && r.0 - 10 == 110 - r.0 - r.2));
        // Narrow at the top, and all of it in the middle.
        assert!(rows[0].0 > 14 && rows.iter().any(|r| (r.0, r.2) == (10, 100) && r.3 > 10));
        assert_eq!(rounded_rows(0.0, 0.0, 30.0, 20.0, 0.0), [(0, 0, 30, 20)]);
        assert!(rounded_rows(3.2, 3.2, 0.5, 0.5, 4.0).is_empty());
    }
}
