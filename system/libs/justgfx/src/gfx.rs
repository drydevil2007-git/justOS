//! Drawing: pixel buffers and the shapes the interface is made of.
//!
//! The kernel is built without floating point, so everything here is integer
//! arithmetic: alpha blending in 0..=255, anti-aliased rounded corners from an
//! integer square root at 1/16 pixel, box blurs with running sums.
//!
//! Colours are `0xAARRGGBB`. A [`Canvas`] used as a screen ignores alpha; one
//! holding an icon keeps it (straight, not premultiplied).

use alloc::vec;
use alloc::vec::Vec;

#[cfg(test)]
mod covers;
mod goo;
#[cfg(test)]
mod same_pixels;
mod squircle;
pub use squircle::{even, SMOOTHING};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub const EMPTY: Rect = Rect::new(0, 0, 0, 0);

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= x || b <= y {
            Rect::EMPTY
        } else {
            Rect::new(x, y, r - x, b - y)
        }
    }

    pub fn overlaps(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    pub fn grow(&self, d: i32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d)
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// `dst` with `src` drawn over it at opacity `a` (0..=255).
#[inline]
pub fn blend(dst: u32, src: u32, a: u32) -> u32 {
    if a >= 255 {
        return src | 0xFF00_0000;
    }
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    // Red and blue side by side in one word, 16 bits each: every sum stays
    // under 65536 in its own half, so this is the per-channel
    // `x = s * a + d * inv + 128; (x + (x >> 8)) >> 8` with half the
    // multiplications.
    const RB: u32 = 0x00FF_00FF;
    let x = (src & RB) * a + (dst & RB) * inv + 0x0080_0080;
    let rb = ((x + ((x >> 8) & RB)) >> 8) & RB;
    let x = ((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * inv + 128;
    let g = (x + (x >> 8)) >> 8;
    0xFF00_0000 | rb | (g << 8)
}

/// Linear mix of two colours, `t` in 0..=255.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let alpha = |c: u32| c >> 24;
    let ch = |x: u32, y: u32| (x * (255 - t) + y * t + 127) / 255;
    let out = blend(a, b, t) & 0xFF_FFFF;
    (ch(alpha(a), alpha(b)) << 24) | out
}

/// Linear mix of two straight-alpha colours, ignoring RGB under transparent pixels.
#[inline]
fn mix_alpha_weighted(a: u32, b: u32, t: u32) -> u32 {
    if t == 0 {
        return a;
    }
    if t >= 255 {
        return b;
    }
    let (aa, ab) = (a >> 24, b >> 24);
    let (wa, wb) = (aa * (255 - t), ab * t);
    let alpha_weight = wa + wb;
    if alpha_weight == 0 {
        return 0;
    }
    let ch = |shift: u32| {
        let ca = (a >> shift) & 0xFF;
        let cb = (b >> shift) & 0xFF;
        (ca * wa + cb * wb + alpha_weight / 2) / alpha_weight
    };
    let alpha = (alpha_weight + 127) / 255;
    (alpha << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Integer square root.
pub fn isqrt(n: u32) -> u32 {
    if n < 2 {
        return n;
    }
    // Newton's steps from a power of two at or above the root: they come
    // down to it in a few steps (from n / 2 they took up to ~20, each with
    // a division, and every anti-aliased edge pixel asks for a root).
    let mut x = 1u32 << (32 - n.leading_zeros()).div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// How much of the pixel at (`px`, `py`) a rounded rectangle covers, 0..=16.
#[inline]
fn round_cover(r: &Rect, rad: i32, px: i32, py: i32) -> u32 {
    if rad <= 0 {
        return 16;
    }
    let cx = if px < r.x + rad {
        r.x + rad
    } else if px >= r.right() - rad {
        r.right() - rad
    } else {
        return 16;
    };
    let cy = if py < r.y + rad {
        r.y + rad
    } else if py >= r.bottom() - rad {
        r.bottom() - rad
    } else {
        return 16;
    };
    let dx = px * 16 + 8 - cx * 16;
    let dy = py * 16 + 8 - cy * 16;
    let d = isqrt((dx * dx + dy * dy) as u32) as i32;
    (rad * 16 - d + 8).clamp(0, 16) as u32
}


/// The columns `start..end` a loop over a row leaves out, or none if that
/// is empty (a shape too small to have any): the loops go over the columns
/// before and after it, which must not overlap.
fn skipped(start: i32, end: i32) -> (i32, i32) {
    if start < end { (start, end) } else { (i32::MAX, i32::MAX) }
}

/// The columns of `area` from `x0` to `x1` (an empty range at its right end
/// if there are none), for a loop over the columns before and after them.
fn between(area: &Rect, x0: i32, x1: i32) -> (i32, i32) {
    let (a, b) = (x0.max(area.x), x1.min(area.right()));
    if a < b {
        (a, b)
    } else {
        (area.right(), area.right())
    }
}

/// How much of pixel (`px`, `py`) a rectangle with a radius of its own at
/// each corner (top left, top right, bottom right, bottom left, in pixels)
/// covers, in sixteenths.
fn corners_cover(r: &Rect, rads: [i32; 4], px: i32, py: i32) -> u32 {
    let left = px < r.x + r.w / 2;
    let rad = match (py < r.y + r.h / 2, left) {
        (true, true) => rads[0],
        (true, false) => rads[1],
        (false, false) => rads[2],
        (false, true) => rads[3],
    };
    round_cover(r, rad, px, py)
}

/// A picture to draw on: the screen, a window, an icon.
///
/// Sizes and every drawing call are in *units*; a canvas has `scale` pixels
/// per unit (2 on a high-density screen), so the same drawing code gives a
/// sharper picture there. [`px`](Self::px) holds the pixels, row by row:
/// `w * scale` by `h * scale` of them.
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    scale: i32,
    /// The size in pixels.
    pw: i32,
    ph: i32,
    /// Where drawing goes, in pixels.
    clip: Rect,
    /// A layer keeps its alpha: drawing composites over what is there
    /// instead of treating it as opaque.
    layer: bool,
}

/// `p` (0xRRGGBB, any alpha ignored) with every channel scaled by `k`/256:
/// the screen dimmed in software. The result has no alpha.
#[inline]
pub fn dim(p: u32, k: u32) -> u32 {
    // Red and blue together, 16 bits each (255 * 256 fits in 16 bits).
    const RB: u32 = 0x00FF_00FF;
    let k = k.min(256);
    (((p & RB) * k) >> 8) & RB | (((p & 0xFF00) * k) >> 8) & 0xFF00
}

/// `src` at opacity `a` over `dst`, both with their own alpha (straight).
#[inline]
pub fn over(dst: u32, src: u32, a: u32) -> u32 {
    let da = dst >> 24;
    if da == 255 {
        return blend(dst, src, a);
    }
    if a == 0 {
        return dst;
    }
    // out = a + da * (1 - a)
    let keep = da * (255 - a) / 255;
    let oa = a + keep;
    if oa == 0 {
        return 0;
    }
    let ch = |s: u32, d: u32| (s * a + d * keep) / oa;
    let r = ch((src >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = ch((src >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = ch(src & 0xFF, dst & 0xFF);
    (oa << 24) | (r << 16) | (g << 8) | b
}

/// Integer angle of (`dx`, `dy`) clockwise from straight up, in 1/1000 of
/// a turn (screen coordinates: y grows downwards).
pub fn angle_permille(dx: i32, dy: i32) -> u32 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    // atan(t) for t in 0..=1, in 1/1000 turn: t * (125 + 43 * (1 - t))
    // (within 0.3 degrees).
    let (ax, ay) = (dx.unsigned_abs() as i64, dy.unsigned_abs() as i64);
    let (small, big) = if ax < ay { (ax, ay) } else { (ay, ax) };
    let t = small * 1024 / big; // 0..=1024
    let mut a = (t * (125 * 1024 + 43 * (1024 - t)) / (1024 * 1024)) as i64; // 0..=125
    if ax > ay {
        a = 250 - a; // measured from the vertical axis
    }
    // a: 0..=250 from up towards the side, in the quadrant of (dx, dy).
    let a = match (dx >= 0, dy < 0) {
        (true, true) => a,
        (true, false) => 500 - a,
        (false, false) => 500 + a,
        (false, true) => 1000 - a,
    };
    (a as u32) % 1000
}

/// The most pixels per unit a canvas may have.
pub const MAX_SCALE: i32 = 4;

impl Canvas {
    /// `w` x `h` units at one pixel each, filled with `fill`.
    pub fn new(w: i32, h: i32, fill: u32) -> Canvas {
        Canvas::new_at(w, h, fill, 1)
    }

    /// `w` x `h` units at `scale` pixels per unit.
    pub fn new_at(w: i32, h: i32, fill: u32, scale: i32) -> Canvas {
        let s = scale.clamp(1, MAX_SCALE);
        let (w, h) = (w.max(0), h.max(0));
        let len = (w as usize)
            .checked_mul(s as usize)
            .and_then(|pw| (h as usize).checked_mul(s as usize).and_then(|ph| pw.checked_mul(ph)))
            .expect("canvas size overflow");
        Canvas::from_pixels_at(w, h, s, vec![fill; len])
    }

    /// [`new_at`](Self::new_at) for a picture that can be done without: None
    /// when there is no memory for it.
    pub fn try_new_at(w: i32, h: i32, fill: u32, scale: i32) -> Option<Canvas> {
        let s = scale.clamp(1, MAX_SCALE) as usize;
        let len = (w.max(0) as usize).checked_mul(s)?.checked_mul((h.max(0) as usize).checked_mul(s)?)?;
        let mut px = Vec::new();
        px.try_reserve_exact(len).ok()?;
        px.resize(len, fill);
        Some(Canvas::from_pixels_at(w.max(0), h.max(0), scale, px))
    }

    /// A canvas around `px`, `w` x `h` pixels (one per unit).
    pub fn from_pixels(w: i32, h: i32, px: Vec<u32>) -> Canvas {
        Canvas::from_pixels_at(w, h, 1, px)
    }

    /// A canvas of `w` x `h` units around `px`, which holds `w * scale` by
    /// `h * scale` pixels.
    pub fn from_pixels_at(w: i32, h: i32, scale: i32, px: Vec<u32>) -> Canvas {
        let s = scale.clamp(1, MAX_SCALE);
        let (pw, ph) = (w * s, h * s);
        Canvas { w, h, px, scale: s, pw, ph, clip: Rect::new(0, 0, pw, ph), layer: false }
    }

    /// A transparent canvas that keeps alpha (a window drawn on its own).
    pub fn new_layer(w: i32, h: i32) -> Canvas {
        Canvas::new_layer_at(w, h, 1)
    }

    /// [`new_layer`](Self::new_layer) at `scale` pixels per unit.
    pub fn new_layer_at(w: i32, h: i32, scale: i32) -> Canvas {
        let mut c = Canvas::new_at(w, h, 0, scale);
        c.layer = true;
        c
    }

    /// Pixels per unit.
    pub fn scale(&self) -> i32 {
        self.scale
    }

    /// The width in pixels (`w * scale`).
    pub fn pixel_width(&self) -> i32 {
        self.pw
    }

    /// The height in pixels.
    pub fn pixel_height(&self) -> i32 {
        self.ph
    }

    /// A rectangle in units, in pixels.
    #[inline]
    fn up(&self, r: Rect) -> Rect {
        let s = self.scale;
        Rect::new(r.x * s, r.y * s, r.w * s, r.h * s)
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    fn pixel_bounds(&self) -> Rect {
        Rect::new(0, 0, self.pw, self.ph)
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = self.up(r).intersect(&self.pixel_bounds());
    }

    pub fn clip(&self) -> Rect {
        let (s, c) = (self.scale, self.clip);
        if c.is_empty() {
            return Rect::EMPTY;
        }
        let (x, y) = (c.x / s, c.y / s);
        Rect::new(x, y, (c.right() + s - 1) / s - x, (c.bottom() + s - 1) / s - y)
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.pixel_bounds();
    }

    /// The colour at (`x`, `y`) in units (the first pixel of that unit).
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.scale * self.pw + x * self.scale) as usize]
    }

    /// The colour of pixel (`x`, `y`).
    #[inline]
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.pw + x) as usize]
    }

    /// Sets pixel (`x`, `y`) to `c`, as it is (nothing outside the canvas).
    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, c: u32) {
        if x >= 0 && y >= 0 && x < self.pw && y < self.ph {
            self.px[(y * self.pw + x) as usize] = c;
        }
    }

    /// The clip in pixels.
    pub fn pixel_clip(&self) -> Rect {
        self.clip
    }

    /// Blends `c` (by its alpha) into pixel (`x`, `y`) if it is inside the
    /// clip.
    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, c: u32) {
        if self.clip.contains(x, y) {
            self.put(x, y, c, c >> 24);
        }
    }

    /// Fills `r`, given in pixels rather than units (for pixel art that must
    /// stay crisp at any scale).
    pub fn fill_pixels(&mut self, r: Rect, c: u32) {
        let s = self.scale;
        self.scale = 1;
        self.fill(r, c);
        self.scale = s;
    }

    /// Blends `c` at opacity `a` into pixel (`x`, `y`).
    #[inline]
    fn put(&mut self, x: i32, y: i32, c: u32, a: u32) {
        let i = (y * self.pw + x) as usize;
        self.px[i] = if self.layer { over(self.px[i], c, a) } else { blend(self.px[i], c, a) };
    }

    /// [`put`](Self::put) for the pixels `x0..x1` of row `y`, which are on
    /// the canvas: most of what a panel is, without a look at each corner.
    #[inline]
    fn span(&mut self, y: i32, x0: i32, x1: i32, c: u32, a: u32) {
        if x1 <= x0 || a == 0 {
            return;
        }
        let row = (y * self.pw) as usize;
        let line = &mut self.px[row + x0 as usize..row + x1 as usize];
        if a >= 255 {
            line.fill(c | 0xFF00_0000);
        } else if self.layer {
            line.iter_mut().for_each(|p| *p = over(*p, c, a));
        } else {
            line.iter_mut().for_each(|p| *p = blend(*p, c, a));
        }
    }

    /// Glass on the pixels `x.0..x.1` of row `y`: `src` from (`at`), tinted,
    /// at `opacity`.
    fn glass_span(&mut self, src: &Canvas, y: i32, x: (i32, i32), at: (i32, i32), tint: u32, opacity: u32) {
        if x.1 <= x.0 {
            return;
        }
        let (row, from) = ((y * self.pw + x.0) as usize, (at.1 * src.pw + at.0) as usize);
        let n = (x.1 - x.0) as usize;
        let ta = tint >> 24;
        let layer = self.layer;
        for (p, &px) in self.px[row..row + n].iter_mut().zip(&src.px[from..from + n]) {
            let s = blend(px, tint, ta);
            let a = (px >> 24) * opacity / 255;
            *p = if a >= 255 {
                s | 0xFF00_0000
            } else if layer {
                over(*p, s, a)
            } else {
                blend(*p, s, a)
            };
        }
    }

    /// Fills a rectangle (blended by the colour's alpha).
    pub fn fill(&mut self, r: Rect, c: u32) {
        let a = c >> 24;
        let r = self.up(r).intersect(&self.clip);
        if r.is_empty() || a == 0 {
            return;
        }
        for y in r.y..r.bottom() {
            let row = (y * self.pw) as usize;
            let line = &mut self.px[row + r.x as usize..row + r.right() as usize];
            if a == 255 {
                line.fill(c);
            } else if self.layer {
                for p in line {
                    *p = over(*p, c, a);
                }
            } else {
                for p in line {
                    *p = blend(*p, c, a);
                }
            }
        }
    }

    /// Fills a rounded rectangle with anti-aliased corners.
    pub fn fill_round(&mut self, r: Rect, rad: i32, c: u32) {
        self.fill_round_grad(r, rad, c, c);
    }

    /// A rounded rectangle with a vertical gradient from `top` to `bottom`.
    pub fn fill_round_grad(&mut self, r: Rect, rad: i32, top: u32, bottom: u32) {
        let r = self.up(r);
        let rad = (rad * self.scale).min(r.w / 2).min(r.h / 2);
        let area = r.intersect(&self.clip);
        if area.is_empty() {
            return;
        }
        for y in area.y..area.bottom() {
            let t = if r.h > 1 { ((y - r.y) * 255 / (r.h - 1)) as u32 } else { 0 };
            let c = if top == bottom { top } else { mix(top, bottom, t) };
            let a = c >> 24;
            let corner_row = y < r.y + rad || y >= r.bottom() - rad;
            if !corner_row {
                self.span(y, area.x, area.right(), c, a);
                continue;
            }
            // The columns between the two corners are covered whole.
            let (left, right) = between(&area, r.x + rad, r.right() - rad);
            for x in (area.x..left).chain(right..area.right()) {
                let cov = round_cover(&r, rad, x, y);
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
            self.span(y, left, right, c, a);
        }
    }

    /// A rounded rectangle with its own radius at each corner (top left,
    /// top right, bottom right, bottom left), in one pass so that a
    /// translucent colour is even all over.
    pub fn fill_round_corners(&mut self, r: Rect, rads: [i32; 4], c: u32) {
        let r = self.up(r);
        let rads = rads.map(|v| (v * self.scale).min(r.w / 2).min(r.h / 2).max(0));
        let [tl, tr, br, bl] = rads;
        let area = r.intersect(&self.clip);
        let a = c >> 24;
        if area.is_empty() || a == 0 {
            return;
        }
        for y in area.y..area.bottom() {
            let (l, t) = match (y < r.y + tl.max(tr), y >= r.bottom() - bl.max(br)) {
                (false, false) => (0, 0),
                (true, _) => (tl, tr),
                (_, true) => (bl, br),
            };
            let (left, right) = between(&area, r.x + l, r.right() - t);
            for x in (area.x..left).chain(right..area.right()) {
                let cov = corners_cover(&r, rads, x, y);
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
            self.span(y, left, right, c, a);
        }
    }

    /// Runs `draw`, then gives back what was under the four corners of `r`
    /// outside its rounded shape (radii as in
    /// [`fill_round_corners`](Self::fill_round_corners)): whatever `draw`
    /// paints, even a picture that fills `r` to its square corners, stays
    /// inside the rounded rectangle, with smooth edges.
    pub fn with_round_corners(&mut self, r: Rect, rads: [i32; 4], draw: impl FnOnce(&mut Canvas)) {
        let pr = self.up(r);
        let lim = |v: i32| (v * self.scale).min(pr.w / 2).min(pr.h / 2).max(0);
        let rads = rads.map(lim);
        // The corner boxes, on the canvas: top left, top right, bottom
        // right, bottom left.
        let boxes = [
            Rect::new(pr.x, pr.y, rads[0], rads[0]),
            Rect::new(pr.right() - rads[1], pr.y, rads[1], rads[1]),
            Rect::new(pr.right() - rads[2], pr.bottom() - rads[2], rads[2], rads[2]),
            Rect::new(pr.x, pr.bottom() - rads[3], rads[3], rads[3]),
        ]
        .map(|b| b.intersect(&self.pixel_bounds()));
        let mut saved = Vec::new();
        for b in &boxes {
            for y in b.y..b.bottom() {
                for x in b.x..b.right() {
                    saved.push(self.pixel(x, y));
                }
            }
        }
        draw(self);
        let mut i = 0;
        for (k, b) in boxes.iter().enumerate() {
            for y in b.y..b.bottom() {
                for x in b.x..b.right() {
                    let cov = round_cover(&pr, rads[k], x, y);
                    if cov < 16 {
                        let now = self.pixel(x, y);
                        self.px[(y * self.pw + x) as usize] = mix(saved[i], now, cov * 255 / 16);
                    }
                    i += 1;
                }
            }
        }
    }

    /// A soft radial glow of `c` around (`cx`, `cy`), fading out at `radius`;
    /// `strength` is the opacity at the centre (0..=255).
    pub fn glow(&mut self, cx: i32, cy: i32, radius: i32, c: u32, strength: u32) {
        let r = Rect::new(cx - radius, cy - radius, radius * 2, radius * 2);
        self.glow_round(r, 0, cx, cy, radius, c, strength);
    }

    /// [`glow`](Self::glow), kept inside the rounded rectangle `r` (the rust
    /// glow in the corner of a card).
    #[allow(clippy::too_many_arguments)]
    pub fn glow_round(&mut self, r: Rect, rad: i32, cx: i32, cy: i32, radius: i32, c: u32, strength: u32) {
        let s = self.scale;
        let r = self.up(r);
        let (cx, cy) = (cx * s, cy * s);
        let radius = (radius * s).max(1);
        let rad = (rad * s).min(r.w / 2).min(r.h / 2);
        let area = r.intersect(&Rect::new(cx - radius, cy - radius, radius * 2, radius * 2)).intersect(&self.clip);
        let r2 = radius as i64 * radius as i64;
        for y in area.y..area.bottom() {
            let dy = (y - cy) as i64;
            for x in area.x..area.right() {
                let dx = (x - cx) as i64;
                let d2 = dx * dx + dy * dy;
                if d2 >= r2 {
                    continue;
                }
                // (1 - d/r)^2, smooth at the centre and at the edge.
                let f = 1024 - (isqrt((d2 * 1024 * 1024 / r2) as u32) as i64);
                let a = (strength as i64 * f * f / (1024 * 1024)) as u32;
                let cov = round_cover(&r, rad, x, y);
                if a > 0 && cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// The outline of a rounded rectangle, `width` units wide.
    pub fn stroke_round(&mut self, r: Rect, rad: i32, width: i32, c: u32) {
        self.stroke_round_corners(r, [rad; 4], width, c);
    }

    /// The outline of a rectangle with its own radius at each corner (top
    /// left, top right, bottom right, bottom left), `width` units wide: the
    /// border of joined panels and segments.
    pub fn stroke_round_corners(&mut self, r: Rect, rads: [i32; 4], width: i32, c: u32) {
        let s = self.scale;
        let r = self.up(r);
        let width = width * s;
        let inner = r.grow(-width);
        let lim = |v: i32, r: &Rect| (v * s).min(r.w / 2).min(r.h / 2).max(0);
        let outer_rads = rads.map(|v| lim(v, &r));
        let inner_rads = outer_rads.map(|v| (v - width).max(0));
        let area = r.intersect(&self.clip);
        let a = c >> 24;
        if area.is_empty() || a == 0 {
            return;
        }
        // Where both the outline's outer and inner edge cover a pixel whole
        // there is nothing to draw (the outline is a thin ring): inside the
        // inner edge, away from its corners.
        let big = outer_rads.iter().copied().max().unwrap_or(0);
        let inside = r.grow(-width.max(0));
        for y in area.y..area.bottom() {
            let (skip0, skip1) = if y < inside.y || y >= inside.bottom() {
                (i32::MAX, i32::MAX)
            } else if y >= inside.y + big && y < inside.bottom() - big {
                (inside.x, inside.right())
            } else {
                (inside.x + big, inside.right() - big)
            };
            let (skip0, skip1) = skipped(skip0, skip1);
            for x in (area.x..area.right().min(skip0)).chain(area.x.max(skip1)..area.right()) {
                let outer = corners_cover(&r, outer_rads, x, y);
                let inn = if inner.contains(x, y) { corners_cover(&inner, inner_rads, x, y) } else { 0 };
                let cov = outer.saturating_sub(inn);
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// The light edge along the top of a rounded rectangle, inside it,
    /// `width` units thick: full along the straight top, thinning out round
    /// the corners (what CSS draws for `box-shadow: inset 0 1px 0`).
    pub fn sheen_round(&mut self, r: Rect, rad: i32, width: i32, c: u32) {
        let s = self.scale;
        let r = self.up(r);
        let width = (width * s).max(1);
        let rad = (rad * s).min(r.w / 2).min(r.h / 2).max(0);
        // What the rectangle covers and the same rectangle moved down by
        // `width` does not: only the top rows can have any.
        let below = r.offset(0, width);
        let area = Rect::new(r.x, r.y, r.w, (rad + width).min(r.h)).intersect(&self.clip);
        let a = c >> 24;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let outer = round_cover(&r, rad, x, y);
                let inner = if below.contains(x, y) { round_cover(&below, rad, x, y) } else { 0 };
                let cov = outer.saturating_sub(inner);
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// Pixel art with soft corners ("soft pixels"): a grid of cells, `cols`
    /// to a row, given by `keys` row by row (0: an empty cell). Each cell is
    /// a square `cell` thousandths of a unit wide and the grid's top-left
    /// corner is at (`x`, `y`), also in thousandths of a unit, so cells of
    /// any size (2.5 units, 3.4 units...) fit any scale. A corner that
    /// sticks out is rounded by half a cell; where two filled cells meet
    /// round an empty one, the inside corner is filled in with a curve of
    /// 0.38 cell. A filled cell is drawn in `color(key)` (the fill of an
    /// inside corner takes the colour of the cell beside it). The edges are
    /// anti-aliased; the corner snaps to a whole pixel, so cells of a whole
    /// number of pixels come out crisp.
    #[allow(clippy::too_many_arguments)]
    pub fn soft_grid(&mut self, keys: &[u8], cols: i32, x: i32, y: i32, cell: i32, color: &dyn Fn(u8) -> u32) {
        let cols = cols.max(1) as i64;
        let rows = keys.len() as i64 / cols;
        if rows == 0 || cell <= 0 {
            return;
        }
        // Positions in 1/256 of a pixel.
        let s = self.scale as i64;
        let q = |m: i32| m as i64 * s * 256 / 1000;
        let (ox, oy) = ((q(x) + 128) & !255, (q(y) + 128) & !255);
        let cs = q(cell).max(1);
        let (x0, y0) = ((ox >> 8) as i32, (oy >> 8) as i32);
        let x1 = ((ox + cols * cs + 255) >> 8) as i32;
        let y1 = ((oy + rows * cs + 255) >> 8) as i32;
        let area = Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(&self.clip);
        if area.is_empty() {
            return;
        }
        let at = |cx: i64, cy: i64| -> u8 {
            if cx < 0 || cy < 0 || cx >= cols || cy >= rows {
                0
            } else {
                keys[(cy * cols + cx) as usize]
            }
        };
        // The key that covers the point (`gx`, `gy`) of the grid, in 1/256
        // of a cell (0: none).
        let owner = |gx: i64, gy: i64| -> u8 {
            const HALF: i64 = 128;
            const FILLET: i64 = 97; // 0.38 of a cell
            let (cx, cy, u, v) = (gx >> 8, gy >> 8, gx & 255, gy & 255);
            if cx >= cols || cy >= rows {
                return 0;
            }
            let (k, l, r, up, d) = (at(cx, cy), at(cx - 1, cy), at(cx + 1, cy), at(cx, cy - 1), at(cx, cy + 1));
            let outside = |du: i64, dv: i64, rad: i64| du * du + dv * dv > rad * rad;
            if k != 0 {
                // A rounded corner where neither neighbour is filled.
                let cut = (u < HALF && v < HALF && l == 0 && up == 0 && outside(HALF - u, HALF - v, HALF))
                    || (u >= HALF && v < HALF && r == 0 && up == 0 && outside(u - HALF, HALF - v, HALF))
                    || (u >= HALF && v >= HALF && r == 0 && d == 0 && outside(u - HALF, v - HALF, HALF))
                    || (u < HALF && v >= HALF && l == 0 && d == 0 && outside(HALF - u, v - HALF, HALF));
                return if cut { 0 } else { k };
            }
            // An empty cell: the fillets of its corners.
            let far = 256 - FILLET;
            if u < FILLET && v < FILLET && l != 0 && up != 0 && outside(FILLET - u, FILLET - v, FILLET) {
                l
            } else if u > far && v < FILLET && r != 0 && up != 0 && outside(u - far, FILLET - v, FILLET) {
                r
            } else if u > far && v > far && r != 0 && d != 0 && outside(u - far, v - far, FILLET) {
                r
            } else if u < FILLET && v > far && l != 0 && d != 0 && outside(FILLET - u, v - far, FILLET) {
                l
            } else {
                0
            }
        };
        for py in area.y..area.bottom() {
            for px in area.x..area.right() {
                // Sixteen samples per pixel, counted by key.
                const KINDS: usize = 4;
                let mut seen = [(0u8, 0u32); KINDS];
                let mut kinds = 0;
                for j in 0..4i64 {
                    let gy = (py as i64 * 256 + j * 64 + 32 - oy) * 256 / cs;
                    for i in 0..4i64 {
                        let gx = (px as i64 * 256 + i * 64 + 32 - ox) * 256 / cs;
                        let k = owner(gx, gy);
                        if k == 0 {
                            continue;
                        }
                        match seen[..kinds].iter_mut().find(|e| e.0 == k) {
                            Some(e) => e.1 += 1,
                            None if kinds < KINDS => {
                                seen[kinds] = (k, 1);
                                kinds += 1;
                            }
                            None => {}
                        }
                    }
                }
                for &(k, n) in &seen[..kinds] {
                    let c = color(k);
                    self.put(px, py, c, (c >> 24) * n / 16);
                }
            }
        }
    }

    /// A filled anti-aliased circle.
    pub fn fill_circle(&mut self, cx: i32, cy: i32, rad: i32, c: u32) {
        self.fill_round(Rect::new(cx - rad, cy - rad, rad * 2, rad * 2), rad, c);
    }

    /// Copies part of an opaque canvas (`src` at `sx`, `sy`) to `dst`.
    pub fn blit(&mut self, src: &Canvas, sx: i32, sy: i32, dst: Rect) {
        if src.scale != self.scale {
            return self.copy_from(src, sx, sy, dst, 255);
        }
        let s = self.scale;
        let (sx, sy, dst) = (sx * s, sy * s, self.up(dst));
        let d = dst.intersect(&self.clip);
        if d.is_empty() {
            return;
        }
        let (ox, oy) = (sx + d.x - dst.x, sy + d.y - dst.y);
        for y in 0..d.h {
            let syy = oy + y;
            if syy < 0 || syy >= src.ph {
                continue;
            }
            let x0 = ox.max(0);
            let x1 = (ox + d.w).min(src.pw);
            if x1 <= x0 {
                continue;
            }
            let s = (syy * src.pw + x0) as usize;
            let t = ((d.y + y) * self.pw + d.x + (x0 - ox)) as usize;
            let n = (x1 - x0) as usize;
            self.px[t..t + n].copy_from_slice(&src.px[s..s + n]);
        }
    }

    /// Where pixel `x` (of `dst`, which starts at pixel `x0`) reads `src`
    /// from, `sx` units into it: the nearest pixel when the scales differ.
    #[inline]
    fn source(&self, src: &Canvas, sx: i32, x0: i32, x: i32) -> i32 {
        sx * src.scale + (x - x0) * src.scale / self.scale
    }

    /// [`blit`](Self::blit) (`opacity` 255) or [`blit_faded`](Self::blit_faded)
    /// for any two scales.
    fn copy_from(&mut self, src: &Canvas, sx: i32, sy: i32, dst: Rect, opacity: u32) {
        let dp = self.up(dst);
        let d = dp.intersect(&self.clip);
        for y in d.y..d.bottom() {
            let syy = self.source(src, sy, dp.y, y);
            if syy < 0 || syy >= src.ph {
                continue;
            }
            for x in d.x..d.right() {
                let sxx = self.source(src, sx, dp.x, x);
                if sxx >= 0 && sxx < src.pw {
                    let i = (y * self.pw + x) as usize;
                    let p = src.px[(syy * src.pw + sxx) as usize];
                    self.px[i] = if opacity >= 255 { p } else { blend(self.px[i], p, opacity) };
                }
            }
        }
    }

    /// Like [`blit`](Self::blit), but only inside a rounded rectangle and
    /// with a tint drawn over it: frosted glass, when `src` is the blurred
    /// wallpaper (read at the same screen position).
    pub fn blit_round(&mut self, src: &Canvas, r: Rect, rad: i32, tint: u32) {
        self.blit_round_from(src, r.x, r.y, r, rad, tint);
    }

    /// [`blit_round`](Self::blit_round) with its own radius at each corner
    /// (top left, top right, bottom right, bottom left): the glass of the
    /// two panels of a split window.
    pub fn blit_round_corners(&mut self, src: &Canvas, r: Rect, rads: [i32; 4], tint: u32) {
        let (sx, sy) = (r.x, r.y);
        let r = self.up(r);
        let rads = rads.map(|v| (v * self.scale).min(r.w / 2).min(r.h / 2).max(0));
        let big = rads.iter().copied().max().unwrap_or(0);
        let area = r.intersect(&self.clip);
        let ta = tint >> 24;
        // At the same scale a source column is a fixed step from its pixel:
        // no division for each pixel.
        let same = src.scale == self.scale;
        for y in area.y..area.bottom() {
            let syy = self.source(src, sy, r.y, y);
            if syy < 0 || syy >= src.ph {
                continue;
            }
            let corner_row = y < r.y + big || y >= r.bottom() - big;
            let shift = sx * src.scale - r.x;
            // The columns covered whole, when the two canvases go together
            // pixel by pixel.
            let mut whole = (area.right(), area.right());
            if same {
                let side = if corner_row { big } else { 0 };
                whole = between(&area, (r.x + side).max(-shift), (r.right() - side).min(src.pw - shift));
                self.glass_span(src, y, whole, (whole.0 + shift, syy), tint, 255);
            }
            for x in (area.x..whole.0).chain(whole.1..area.right()) {
                let sxx = if same { x + shift } else { self.source(src, sx, r.x, x) };
                if sxx < 0 || sxx >= src.pw {
                    continue;
                }
                let cov = if corner_row { corners_cover(&r, rads, x, y) } else { 16 };
                if cov == 0 {
                    continue;
                }
                let px = src.pixel(sxx, syy);
                let s = blend(px, tint, ta);
                self.put(x, y, s, (px >> 24) * cov / 16);
            }
        }
    }

    /// [`blit`](Self::blit) of a part of a finished picture into a layer:
    /// all of it opaque there, whatever `src` has for alpha.
    pub fn blit_opaque(&mut self, src: &Canvas, sx: i32, sy: i32, dst: Rect) {
        self.blit(src, sx, sy, dst);
        let d = self.up(dst).intersect(&self.clip);
        for y in d.y..d.bottom() {
            let row = (y * self.pw) as usize;
            self.px[row + d.x as usize..row + d.right() as usize].iter_mut().for_each(|p| *p |= 0xFF00_0000);
        }
    }

    /// Whether a shape at `r` with a radius of its own at each corner (as
    /// [`blit_round_corners`](Self::blit_round_corners) and
    /// [`fill_round_corners`](Self::fill_round_corners) draw it, with an
    /// opaque colour) covers every pixel of `area` whole: what was under it
    /// there does not show.
    pub fn covers_round_corners(&self, r: Rect, rads: [i32; 4], area: Rect) -> bool {
        let (r, a) = (self.up(r), self.up(area));
        if a.is_empty() || a.intersect(&r) != a {
            return false;
        }
        let rads = rads.map(|v| (v * self.scale).min(r.w / 2).min(r.h / 2).max(0));
        // The shape has no hollows: with the four corners of `area` in it,
        // all of `area` is.
        let (x1, y1) = (a.right() - 1, a.bottom() - 1);
        [(a.x, a.y), (x1, a.y), (x1, y1), (a.x, y1)].iter().all(|&(x, y)| corners_cover(&r, rads, x, y) == 16)
    }

    /// [`sheen_round`](Self::sheen_round) with its own radius at each corner.
    pub fn sheen_round_corners(&mut self, r: Rect, rads: [i32; 4], width: i32, c: u32) {
        let s = self.scale;
        let r = self.up(r);
        let width = (width * s).max(1);
        let rads = rads.map(|v| (v * s).min(r.w / 2).min(r.h / 2).max(0));
        let below = r.offset(0, width);
        let top = rads[0].max(rads[1]);
        let area = Rect::new(r.x, r.y, r.w, (top + width).min(r.h)).intersect(&self.clip);
        let a = c >> 24;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let outer = corners_cover(&r, rads, x, y);
                let inner = if below.contains(x, y) { corners_cover(&below, rads, x, y) } else { 0 };
                let cov = outer.saturating_sub(inner);
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// Copies `src` from (`sx`, `sy`) into the rounded rectangle `r`.
    pub fn blit_round_from(&mut self, src: &Canvas, sx: i32, sy: i32, r: Rect, rad: i32, tint: u32) {
        self.blit_round_faded_from(src, sx, sy, r, rad, tint, 255);
    }

    /// [`blit_round`](Self::blit_round), the glass all faded by `opacity`
    /// (0..=255): glass coming in, not the blur at once and its tint after.
    pub fn blit_round_faded(&mut self, src: &Canvas, r: Rect, rad: i32, tint: u32, opacity: u32) {
        self.blit_round_faded_from(src, r.x, r.y, r, rad, tint, opacity);
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_round_faded_from(&mut self, src: &Canvas, sx: i32, sy: i32, r: Rect, rad: i32, tint: u32, opacity: u32) {
        let opacity = opacity.min(255);
        if opacity == 0 {
            return;
        }
        let r = self.up(r);
        let rad = (rad * self.scale).min(r.w / 2).min(r.h / 2);
        let area = r.intersect(&self.clip);
        let ta = tint >> 24;
        let same = src.scale == self.scale;
        let shift = sx * src.scale - r.x;
        for y in area.y..area.bottom() {
            let syy = self.source(src, sy, r.y, y);
            if syy < 0 || syy >= src.ph {
                continue;
            }
            let corner_row = y < r.y + rad || y >= r.bottom() - rad;
            // The columns covered whole, when the two canvases go together
            // pixel by pixel.
            let mut whole = (area.right(), area.right());
            if same {
                let (x0, x1) = if corner_row { (r.x + rad, r.right() - rad) } else { (r.x, r.right()) };
                whole = between(&area, x0.max(-shift), x1.min(src.pw - shift));
                self.glass_span(src, y, whole, (whole.0 + shift, syy), tint, opacity);
            }
            for x in (area.x..whole.0).chain(whole.1..area.right()) {
                let sxx = if same { x + shift } else { self.source(src, sx, r.x, x) };
                if sxx < 0 || sxx >= src.pw {
                    continue;
                }
                let cov = if corner_row { round_cover(&r, rad, x, y) } else { 16 };
                if cov == 0 {
                    continue;
                }
                let px = src.pixel(sxx, syy);
                let s = blend(px, tint, ta);
                self.put(x, y, s, (px >> 24) * cov * opacity / (16 * 255));
            }
        }
    }

    /// Draws an image with its own alpha at (`x`, `y`), faded by `opacity`.
    /// An image of another scale is stretched to its size in units.
    pub fn draw_image(&mut self, img: &Canvas, x: i32, y: i32, opacity: u32) {
        if img.scale != self.scale {
            return self.draw_scaled(img, Rect::new(x, y, img.w, img.h), opacity);
        }
        let (x, y) = (x * self.scale, y * self.scale);
        let d = Rect::new(x, y, img.pw, img.ph).intersect(&self.clip);
        for yy in d.y..d.bottom() {
            for xx in d.x..d.right() {
                let s = img.pixel(xx - x, yy - y);
                let a = (s >> 24) * opacity / 255;
                if a != 0 {
                    self.put(xx, yy, s, a);
                }
            }
        }
    }

    /// Draws the shape of an image (its alpha) in colour `c`: a white glyph
    /// icon in another colour.
    pub fn draw_tinted(&mut self, img: &Canvas, x: i32, y: i32, c: u32) {
        let a = c >> 24;
        let dp = self.up(Rect::new(x, y, img.w, img.h));
        let d = dp.intersect(&self.clip);
        for yy in d.y..d.bottom() {
            let sy = self.source(img, 0, dp.y, yy).min(img.ph - 1);
            for xx in d.x..d.right() {
                let sx = self.source(img, 0, dp.x, xx).min(img.pw - 1);
                let m = img.pixel(sx, sy) >> 24;
                if m != 0 {
                    self.put(xx, yy, c, a * m / 255);
                }
            }
        }
    }

    /// Draws an alpha mask (one byte per unit) in colour `c`; on a canvas
    /// with more pixels per unit it is stretched smoothly.
    pub fn draw_mask(&mut self, mask: &[u8], mw: i32, mh: i32, x: i32, y: i32, c: u32) {
        let s = self.scale;
        if s == 1 {
            return self.draw_mask_px(mask, mw, mh, x, y, c);
        }
        let a = c >> 24;
        let dp = self.up(Rect::new(x, y, mw, mh));
        let d = dp.intersect(&self.clip);
        let at = |mx: i32, my: i32| -> u32 {
            if mx < 0 || my < 0 || mx >= mw || my >= mh {
                0
            } else {
                mask[(my * mw + mx) as usize] as u32
            }
        };
        for yy in d.y..d.bottom() {
            // The middle of the pixel, in 1/256 of a mask cell.
            let fy = ((yy - dp.y) * 2 + 1) * 128 / s - 128;
            let (my, ty) = (fy >> 8, (fy & 0xFF) as u32);
            for xx in d.x..d.right() {
                let fx = ((xx - dp.x) * 2 + 1) * 128 / s - 128;
                let (mx, tx) = (fx >> 8, (fx & 0xFF) as u32);
                let top = at(mx, my) * (256 - tx) + at(mx + 1, my) * tx;
                let bot = at(mx, my + 1) * (256 - tx) + at(mx + 1, my + 1) * tx;
                let m = (top * (256 - ty) + bot * ty) >> 16;
                if m != 0 {
                    self.put(xx, yy, c, a * m / 255);
                }
            }
        }
    }

    /// Draws an alpha mask (one byte per pixel) in colour `c`, its top-left
    /// corner at pixel (`x`, `y`): glyphs rendered for this scale.
    pub fn draw_mask_px(&mut self, mask: &[u8], mw: i32, mh: i32, x: i32, y: i32, c: u32) {
        let a = c >> 24;
        let d = Rect::new(x, y, mw, mh).intersect(&self.clip);
        for yy in d.y..d.bottom() {
            let row = ((yy - y) * mw) as usize;
            for xx in d.x..d.right() {
                let m = mask[row + (xx - x) as usize] as u32;
                if m != 0 {
                    self.put(xx, yy, c, a * m / 255);
                }
            }
        }
    }

    /// A soft shadow around `r` (outside it only), `size` units wide.
    pub fn shadow(&mut self, r: Rect, rad: i32, size: i32, strength: u32) {
        if size <= 0 {
            return;
        }
        let s = self.scale;
        let r = self.up(r);
        let size = size * s;
        let rad = (rad * s).min(r.w / 2).min(r.h / 2).max(0);
        let outer = r.grow(size).offset(0, size / 3);
        let area = outer.intersect(&self.clip);
        let rr = r.offset(0, size / 3);
        let (cx0, cx1) = (rr.x + rad, (rr.right() - rad - 1).max(rr.x + rad));
        let (cy0, cy1) = (rr.y + rad, (rr.bottom() - rad - 1).max(rr.y + rad));
        // Past this distance from the corner's centre, no shadow.
        let reach = ((size + rad) * (size + rad)) as u32;
        for y in area.y..area.bottom() {
            // The pixels of this row that `r` covers whole get no shadow:
            // skipped without a look (a window is mostly that).
            let (skip0, skip1) = if y < r.y || y >= r.bottom() {
                (i32::MAX, i32::MAX)
            } else if y >= r.y + rad && y < r.bottom() - rad {
                (r.x, r.right())
            } else {
                (r.x + rad, r.right() - rad)
            };
            let (skip0, skip1) = skipped(skip0, skip1);
            let cy = y.clamp(cy0, cy1);
            let dy = y - cy;
            for x in (area.x..area.right().min(skip0)).chain(area.x.max(skip1)..area.right()) {
                if r.contains(x, y) && round_cover(&r, rad, x, y) == 16 {
                    continue;
                }
                // Distance outside the (offset) rounded rectangle, in pixels:
                // along the straight sides it is one of the two offsets.
                let dx = x - x.clamp(cx0, cx1);
                let d = if dx == 0 {
                    dy.abs()
                } else if dy == 0 {
                    dx.abs()
                } else {
                    let q = (dx * dx + dy * dy) as u32;
                    if q >= reach {
                        continue;
                    }
                    isqrt(q) as i32
                } - rad;
                if d >= size {
                    continue;
                }
                let t = (size - d.max(0)) as u32;
                let a = strength * t * t / (size as u32 * size as u32);
                if a > 0 {
                    self.put(x, y, 0, a);
                }
            }
        }
    }

    /// Blurs the whole canvas (three box passes ≈ a Gaussian of `radius`
    /// units).
    pub fn blur(&mut self, radius: i32) {
        if self.pw <= 0 || self.ph <= 0 || radius <= 0 {
            return;
        }
        let radius = radius * self.scale;
        for _ in 0..3 {
            box_blur_h(self, radius);
            box_blur_v(self, radius);
        }
    }

    /// A copy scaled to `w` x `h` units (at the same scale): area averaging
    /// when shrinking, bilinear when growing. Alpha is kept and colours are
    /// weighted by it.
    pub fn scaled(&self, w: i32, h: i32) -> Canvas {
        self.scaled_at(w, h, self.scale)
    }

    /// [`scaled`](Self::scaled) to `w` x `h` units at `scale` pixels per
    /// unit (an icon from the atlas, sharp on a high-density screen).
    pub fn scaled_at(&self, w: i32, h: i32, scale: i32) -> Canvas {
        let mut out = Canvas::new_at(w, h, 0, scale);
        let (w, h) = (out.pw, out.ph);
        let (sw, sh) = (self.pw, self.ph);
        if w <= 0 || h <= 0 || sw <= 0 || sh <= 0 {
            return out;
        }
        if w <= sw && h <= sh {
            // Area average, in 1/256 of a source pixel.
            for y in 0..h {
                let y0 = (y as i64 * sh as i64 * 256 / h as i64) as i32;
                let y1 = ((y + 1) as i64 * sh as i64 * 256 / h as i64) as i32;
                for x in 0..w {
                    let x0 = (x as i64 * sw as i64 * 256 / w as i64) as i32;
                    let x1 = ((x + 1) as i64 * sw as i64 * 256 / w as i64) as i32;
                    let (mut sa, mut sr, mut sg, mut sb, mut wt) = (0u64, 0u64, 0u64, 0u64, 0u64);
                    let mut sy = y0 >> 8;
                    while (sy << 8) < y1 && sy < sh {
                        let wy = ((sy + 1) * 256).min(y1) - (sy * 256).max(y0);
                        let mut sx = x0 >> 8;
                        while (sx << 8) < x1 && sx < sw {
                            let wx = ((sx + 1) * 256).min(x1) - (sx * 256).max(x0);
                            let k = (wx * wy) as u64;
                            let p = self.pixel(sx, sy);
                            let a = (p >> 24) as u64;
                            sa += a * k;
                            sr += ((p >> 16) & 0xFF) as u64 * a * k;
                            sg += ((p >> 8) & 0xFF) as u64 * a * k;
                            sb += (p & 0xFF) as u64 * a * k;
                            wt += k;
                            sx += 1;
                        }
                        sy += 1;
                    }
                    if wt == 0 || sa == 0 {
                        continue;
                    }
                    let a = sa / wt;
                    let (r, g, b) = (sr / sa, sg / sa, sb / sa);
                    out.px[(y * w + x) as usize] = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                }
            }
        } else {
            for y in 0..h {
                let fy = (y as i64 * 2 + 1) * sh as i64 * 128 / h as i64 - 128;
                let (y0, ty) = ((fy >> 8).clamp(0, sh as i64 - 1) as i32, (fy & 0xFF) as u32);
                let y1 = (y0 + 1).min(sh - 1);
                for x in 0..w {
                    let fx = (x as i64 * 2 + 1) * sw as i64 * 128 / w as i64 - 128;
                    let (x0, tx) = ((fx >> 8).clamp(0, sw as i64 - 1) as i32, (fx & 0xFF) as u32);
                    let x1 = (x0 + 1).min(sw - 1);
                    let top = mix_alpha_weighted(self.pixel(x0, y0), self.pixel(x1, y0), tx);
                    let bot = mix_alpha_weighted(self.pixel(x0, y1), self.pixel(x1, y1), tx);
                    out.px[(y * w + x) as usize] = mix_alpha_weighted(top, bot, ty);
                }
            }
        }
        out
    }

    /// Draws `img` stretched into `dst` (nearest pixel, fast enough to
    /// animate), with its alpha and faded by `opacity`.
    pub fn draw_scaled(&mut self, img: &Canvas, dst: Rect, opacity: u32) {
        let dst = self.up(dst);
        if dst.is_empty() || img.pw <= 0 || img.ph <= 0 || opacity == 0 {
            return;
        }
        let d = dst.intersect(&self.clip);
        if d.is_empty() {
            return;
        }
        let sx_step = ((img.pw as i64) << 16) / dst.w as i64;
        let sy_step = ((img.ph as i64) << 16) / dst.h as i64;
        for y in d.y..d.bottom() {
            let sy = (((y - dst.y) as i64 * sy_step) >> 16).min(img.ph as i64 - 1) as i32;
            let srow = (sy * img.pw) as usize;
            let row = (y * self.pw) as usize;
            let mut fx = (d.x - dst.x) as i64 * sx_step;
            for x in d.x..d.right() {
                let sx = ((fx >> 16) as i32).min(img.pw - 1);
                fx += sx_step;
                let s = img.px[srow + sx as usize];
                let a = (s >> 24) * opacity / 255;
                if a != 0 {
                    let i = row + x as usize;
                    self.px[i] = if self.layer { over(self.px[i], s, a) } else { blend(self.px[i], s, a) };
                }
            }
        }
    }

    /// Draws `img` bent: its rows spread evenly from `top` to `bottom`, and
    /// the row drawn at height y goes from `span(y).0` to `span(y).1` (all in
    /// units, fractions allowed). The genie of a window going into the
    /// dock, narrower where it is nearer. Nearest pixel, fast enough to
    /// animate; with its alpha and faded by `opacity`.
    pub fn draw_warped(&mut self, img: &Canvas, top: f32, bottom: f32, span: impl Fn(f32) -> (f32, f32), opacity: u32) {
        if img.pw <= 0 || img.ph <= 0 || opacity == 0 || bottom - top < 0.5 {
            return;
        }
        let s = self.scale as f32;
        let (py0, py1) = ((top * s) as i32, (bottom * s + 0.999) as i32);
        let (y0, y1) = (py0.max(self.clip.y), py1.min(self.clip.bottom()));
        let rows = (bottom - top) * s;
        for y in y0..y1 {
            let v = (y as f32 + 0.5 - top * s) / rows;
            if !(0.0..1.0).contains(&v) {
                continue;
            }
            let sy = ((v * img.ph as f32) as i32).min(img.ph - 1);
            let (l, r) = span((y as f32 + 0.5) / s);
            let (l, r) = (l * s, r * s);
            if r - l < 0.5 {
                continue;
            }
            let x0 = (l as i32).max(self.clip.x);
            let x1 = ((r + 0.999) as i32).min(self.clip.right());
            if x0 >= x1 {
                continue;
            }
            let step = ((img.pw as f32 / (r - l)) * 65536.0) as i64;
            let srow = (sy * img.pw) as usize;
            let row = (y * self.pw) as usize;
            let mut fx = ((x0 as f32 + 0.5 - l) * img.pw as f32 / (r - l) * 65536.0) as i64;
            for x in x0..x1 {
                let sx = ((fx >> 16) as i32).clamp(0, img.pw - 1);
                fx += step;
                let c = img.px[srow + sx as usize];
                let a = (c >> 24) * opacity / 255;
                if a != 0 {
                    let i = row + x as usize;
                    self.px[i] = if self.layer { over(self.px[i], c, a) } else { blend(self.px[i], c, a) };
                }
            }
        }
    }

    /// Draws `img` resized to `w` x `h` with its top left corner at
    /// (`x`, `y`), all four in 1/256 of a unit, with bilinear filtering: a
    /// picture that grows a little each frame (the dock's icons) moves
    /// smoothly instead of a pixel at a time. Fixed point throughout.
    pub fn draw_resampled(&mut self, img: &Canvas, x: i32, y: i32, w: i32, h: i32, opacity: u32) {
        if w <= 0 || h <= 0 || img.pw <= 0 || img.ph <= 0 || opacity == 0 {
            return;
        }
        let s = self.scale as i64;
        // In 1/256 of a pixel of this canvas.
        let (x, y, w, h) = (x as i64 * s, y as i64 * s, w as i64 * s, h as i64 * s);
        let d = Rect::new((x >> 8) as i32, (y >> 8) as i32, (((x + w + 255) >> 8) - (x >> 8)) as i32, (((y + h + 255) >> 8) - (y >> 8)) as i32)
            .intersect(&self.clip);
        if d.is_empty() {
            return;
        }
        let (pw, ph) = (img.pw as i64, img.ph as i64);
        // The texel under a pixel's centre, in 1/256 of a texel.
        let src = |p: i32, o: i64, len: i64, n: i64| ((p as i64 * 256 + 128 - o) * n * 256).div_euclid(len) - 128;
        let tex = |tx: i64, ty: i64| -> u32 {
            if tx < 0 || ty < 0 || tx >= pw || ty >= ph {
                0
            } else {
                img.px[(ty * pw + tx) as usize]
            }
        };
        for yy in d.y..d.bottom() {
            let sy = src(yy, y, h, ph);
            let (ty, fy) = (sy >> 8, (sy & 255) as u32);
            for xx in d.x..d.right() {
                let sx = src(xx, x, w, pw);
                let (tx, fx) = (sx >> 8, (sx & 255) as u32);
                // Premultiplied, so that the transparent edge does not
                // darken the colours.
                let mut acc = [0u32; 4];
                for (t, wgt) in [
                    (tex(tx, ty), (256 - fx) * (256 - fy)),
                    (tex(tx + 1, ty), fx * (256 - fy)),
                    (tex(tx, ty + 1), (256 - fx) * fy),
                    (tex(tx + 1, ty + 1), fx * fy),
                ] {
                    let a = (t >> 24) * wgt >> 8;
                    if a == 0 {
                        continue;
                    }
                    acc[0] += a;
                    acc[1] += (t >> 16 & 255) * a >> 8;
                    acc[2] += (t >> 8 & 255) * a >> 8;
                    acc[3] += (t & 255) * a >> 8;
                }
                if acc[0] == 0 {
                    continue;
                }
                // acc[0] is alpha in 1/256 (255 * 256 at most).
                let a = acc[0] >> 8;
                let un = |v: u32| (v * 256 / acc[0]).min(255);
                let c = 0xFF00_0000 | un(acc[1]) << 16 | un(acc[2]) << 8 | un(acc[3]);
                let a = a.min(255) * opacity / 255;
                if a != 0 {
                    self.put(xx, yy, c, a);
                }
            }
        }
    }

    /// Copies part of an opaque canvas like [`blit`](Self::blit), at
    /// `opacity` over what is there.
    pub fn blit_faded(&mut self, src: &Canvas, sx: i32, sy: i32, dst: Rect, opacity: u32) {
        if opacity >= 255 {
            return self.blit(src, sx, sy, dst);
        }
        self.copy_from(src, sx, sy, dst, opacity);
    }

    /// A line `width` units wide with round ends, anti-aliased.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, c: u32) {
        let s = self.scale as i64;
        let half = width.max(1) as i64 * 8 * s; // in 1/16 px
        // The ends, in the middle of their units, in 1/16 pixel.
        let at = |v: i32| v as i64 * 16 * s + 8 * s;
        let (ax, ay, bx, by) = (at(x0), at(y0), at(x1), at(y1));
        let pad = half / 16 + 1;
        let (left, top) = (ax.min(bx) / 16 - pad, ay.min(by) / 16 - pad);
        let (right, bottom) = (ax.max(bx) / 16 + pad + 1, ay.max(by) / 16 + pad + 1);
        let area = Rect::new(left as i32, top as i32, (right - left) as i32, (bottom - top) as i32).intersect(&self.clip);
        let (vx, vy) = (bx - ax, by - ay);
        let len2 = vx * vx + vy * vy;
        let a = c >> 24;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let (px, py) = (x as i64 * 16 + 8, y as i64 * 16 + 8);
                let t = if len2 == 0 { 0 } else { (((px - ax) * vx + (py - ay) * vy) * 1024 / len2).clamp(0, 1024) };
                let (qx, qy) = (ax + vx * t / 1024, ay + vy * t / 1024);
                let (dx, dy) = (px - qx, py - qy);
                let d = isqrt((dx * dx + dy * dy).min(u32::MAX as i64) as u32) as i64;
                let cov = (half - d + 8).clamp(0, 16) as u32;
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// Part of a ring (centre, outer radius, thickness): from straight up,
    /// clockwise, `permille` of a full turn.
    pub fn arc(&mut self, cx: i32, cy: i32, rad: i32, thick: i32, permille: u32, c: u32) {
        let s = self.scale;
        let (cx, cy, rad, thick) = (cx * s, cy * s, rad * s, thick * s);
        let area = Rect::new(cx - rad - 1, cy - rad - 1, 2 * rad + 2, 2 * rad + 2).intersect(&self.clip);
        let a = c >> 24;
        let (ro, ri) = (rad * 16, (rad - thick) * 16);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let (dx, dy) = ((x - cx) * 16 + 8, (y - cy) * 16 + 8);
                let d = isqrt((dx * dx + dy * dy) as u32) as i32;
                let cov = ((ro - d + 8).clamp(0, 16)).min((d - ri + 8).clamp(0, 16)) as u32;
                if cov == 0 || (permille < 1000 && angle_permille(dx, dy) >= permille) {
                    continue;
                }
                self.put(x, y, c, a * cov / 16);
            }
        }
    }

    /// Part of a ring (centre, outer radius, thickness) from `start` to
    /// `start + len`, in thousandths of a turn clockwise from straight up:
    /// the turning arc of a spinner.
    #[allow(clippy::too_many_arguments)]
    pub fn arc_span(&mut self, cx: i32, cy: i32, rad: i32, thick: i32, start: u32, len: u32, c: u32) {
        let s = self.scale;
        let (cx, cy, rad, thick) = (cx * s, cy * s, rad * s, thick * s);
        let area = Rect::new(cx - rad - 1, cy - rad - 1, 2 * rad + 2, 2 * rad + 2).intersect(&self.clip);
        let a = c >> 24;
        let (ro, ri) = (rad * 16, (rad - thick) * 16);
        let start = start % 1000;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let (dx, dy) = ((x - cx) * 16 + 8, (y - cy) * 16 + 8);
                let d = isqrt((dx * dx + dy * dy) as u32) as i32;
                let cov = ((ro - d + 8).clamp(0, 16)).min((d - ri + 8).clamp(0, 16)) as u32;
                if cov == 0 || (angle_permille(dx, dy) + 1000 - start) % 1000 >= len {
                    continue;
                }
                self.put(x, y, c, a * cov / 16);
            }
        }
    }

    /// A filled triangle (four samples a pixel; for small symbols).
    pub fn triangle(&mut self, p: [(i32, i32); 3], c: u32) {
        let s = self.scale;
        let (x0, x1) = (p.iter().map(|q| q.0).min().unwrap_or(0), p.iter().map(|q| q.0).max().unwrap_or(0));
        let (y0, y1) = (p.iter().map(|q| q.1).min().unwrap_or(0), p.iter().map(|q| q.1).max().unwrap_or(0));
        let area = self.up(Rect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1)).intersect(&self.clip);
        // The corners, in the middle of their units, in 1/4 pixel.
        let q = p.map(|(x, y)| (x * s * 4 + 2 * s, y * s * 4 + 2 * s));
        let edge = |a: (i32, i32), b: (i32, i32), x: i32, y: i32| (b.0 - a.0) as i64 * (y - a.1) as i64 - (b.1 - a.1) as i64 * (x - a.0) as i64;
        let a = c >> 24;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let mut n = 0;
                for (sx, sy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                    let (qx, qy) = (x * 4 + sx, y * 4 + sy);
                    let (e0, e1, e2) = (edge(q[0], q[1], qx, qy), edge(q[1], q[2], qx, qy), edge(q[2], q[0], qx, qy));
                    if (e0 >= 0 && e1 >= 0 && e2 >= 0) || (e0 <= 0 && e1 <= 0 && e2 <= 0) {
                        n += 1;
                    }
                }
                if n > 0 {
                    self.put(x, y, c, a * n / 4);
                }
            }
        }
    }

    /// A copy of a region (at the same scale).
    pub fn crop(&self, r: Rect) -> Canvas {
        let mut out = Canvas::new_at(r.w, r.h, 0, self.scale);
        out.blit(self, r.x, r.y, out.bounds());
        out
    }
}

/// One box pass over `px` (`n` pixels, `step` apart), `rad` pixels each
/// side. An opaque canvas averages the colours; a layer averages them
/// weighted by alpha, and alpha too, so that what is transparent stays so
/// (a view of the bar blurred as it fades kept a black box round it).
fn box_line(px: &mut [u32], start: usize, n: usize, step: usize, rad: i32, line: &mut Vec<u32>, layer: bool) {
    if n == 0 || rad <= 0 {
        return;
    }
    line.clear();
    line.extend((0..n).map(|i| px[start + i * step]));
    let at = |i: i32| line[i.clamp(0, n as i32 - 1) as usize];
    let k = (2 * rad + 1) as u32;
    // Premultiplied channels of a layer (colour * alpha / 255) and alpha.
    let parts = |p: u32| -> [u32; 4] {
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        if layer {
            let a = p >> 24;
            [r * a / 255, g * a / 255, b * a / 255, a]
        } else {
            [r, g, b, 255]
        }
    };
    let mut sum = [0u32; 4];
    for i in -rad..=rad {
        let q = parts(at(i));
        for j in 0..4 {
            sum[j] += q[j];
        }
    }
    for i in 0..n {
        let a = sum[3] / k;
        px[start + i * step] = if !layer {
            0xFF00_0000 | ((sum[0] / k) << 16) | ((sum[1] / k) << 8) | (sum[2] / k)
        } else if sum[3] == 0 {
            0
        } else {
            let un = |c: u32| (c * 255 / sum[3]).min(255);
            (a << 24) | (un(sum[0]) << 16) | (un(sum[1]) << 8) | un(sum[2])
        };
        let (add, sub) = (parts(at(i as i32 + rad + 1)), parts(at(i as i32 - rad)));
        for j in 0..4 {
            sum[j] = sum[j] + add[j] - sub[j];
        }
    }
}

fn box_blur_h(c: &mut Canvas, rad: i32) {
    let (w, h, layer) = (c.pw as usize, c.ph as usize, c.layer);
    let mut line = Vec::with_capacity(w);
    for y in 0..h {
        box_line(&mut c.px, y * w, w, 1, rad, &mut line, layer);
    }
}

fn box_blur_v(c: &mut Canvas, rad: i32) {
    let (w, h, layer) = (c.pw as usize, c.ph as usize, c.layer);
    let mut line = Vec::with_capacity(h);
    for x in 0..w {
        box_line(&mut c.px, x, h, w, rad, &mut line, layer);
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_blurred_layer_stays_transparent() {
        let mut c = Canvas::new_layer(40, 20);
        c.fill(Rect::new(18, 8, 4, 4), 0x80FF_FFFF);
        c.blur(2);
        assert_eq!(c.get(1, 1) >> 24, 0, "far away: transparent, not black");
        let mid = c.get(20, 10);
        assert!(mid >> 24 > 0 && mid >> 24 < 0x80, "the middle: spread out, {mid:08x}");
        assert_eq!(mid & 0xFF_FFFF, 0xFF_FFFF, "white stays white, not darkened by the clear pixels");
        let mut o = Canvas::new(10, 10, 0xFF20_4060);
        o.blur(2);
        assert_eq!(o.get(5, 5), 0xFF20_4060, "an opaque canvas as before");
    }

    #[test]
    fn corners_have_their_own_radius() {
        let mut c = Canvas::new(40, 40, 0xFF00_0000);
        c.fill_round_corners(Rect::new(0, 0, 40, 40), [16, 0, 8, 0], 0xFFFF_FFFF);
        assert_eq!(c.get(0, 0), 0xFF00_0000, "top left rounded");
        assert_eq!(c.get(39, 0), 0xFFFF_FFFF, "top right square");
        assert_eq!(c.get(0, 39), 0xFFFF_FFFF, "bottom left square");
        assert_eq!(c.get(39, 39), 0xFF00_0000, "bottom right rounded");
        assert_eq!(c.get(20, 20), 0xFFFF_FFFF);
        // A translucent fill is even: no double blending where corners meet.
        let mut d = Canvas::new(40, 40, 0xFF00_0000);
        d.fill_round_corners(Rect::new(0, 0, 40, 40), [16, 16, 16, 16], 0x80FF_FFFF);
        assert_eq!(d.get(20, 2), d.get(20, 20));
    }

    use super::*;

    #[test]
    fn angles_go_round_clockwise() {
        assert_eq!(angle_permille(0, -10), 0);
        assert!((240..=260).contains(&angle_permille(10, 0)));
        assert!((490..=510).contains(&angle_permille(0, 10)));
        assert!((740..=760).contains(&angle_permille(-10, 0)));
        assert!((120..=130).contains(&angle_permille(10, -10)));
    }

    #[test]
    fn over_a_transparent_layer_keeps_the_colour() {
        assert_eq!(over(0, 0xFF12_3456, 255), 0xFF12_3456);
        let half = over(0, 0xFF12_3456, 128);
        assert_eq!(half >> 24, 128);
        assert_eq!(half & 0xFF_FFFF, 0x12_3456);
    }

    #[test]
    fn layers_keep_alpha_and_screens_do_not() {
        let mut layer = Canvas::new_layer(4, 4);
        layer.fill(Rect::new(0, 0, 4, 4), 0x80FF_FFFF);
        assert_eq!(layer.get(1, 1) >> 24, 0x80);
        let mut screen = Canvas::new(4, 4, 0xFF00_0000);
        screen.fill(Rect::new(0, 0, 4, 4), 0x80FF_FFFF);
        assert_eq!(screen.get(1, 1) >> 24, 0xFF);
    }

    #[test]
    fn a_unit_is_scale_pixels_wide() {
        let mut c = Canvas::new_at(10, 5, 0xFF00_0000, 2);
        assert_eq!((c.w, c.h, c.pixel_width(), c.pixel_height(), c.px.len()), (10, 5, 20, 10, 200));
        c.fill(Rect::new(1, 1, 2, 1), 0xFFFF_FFFF);
        assert_eq!(c.pixel(1, 2), 0xFF00_0000);
        assert_eq!(c.pixel(2, 2), 0xFFFF_FFFF);
        assert_eq!(c.pixel(5, 3), 0xFFFF_FFFF);
        assert_eq!(c.pixel(6, 3), 0xFF00_0000);
        assert_eq!(c.pixel(2, 4), 0xFF00_0000);
    }

    #[test]
    fn the_clip_is_kept_in_units() {
        let mut c = Canvas::new_at(10, 10, 0, 2);
        c.set_clip(Rect::new(2, 3, 4, 5));
        assert_eq!(c.clip(), Rect::new(2, 3, 4, 5));
        c.fill(c.bounds(), 0xFFFF_FFFF);
        assert_eq!(c.get(1, 3), 0);
        assert_eq!(c.get(2, 3), 0xFFFF_FFFF);
        assert_eq!(c.get(5, 7), 0xFFFF_FFFF);
        assert_eq!(c.get(6, 7), 0);
    }

    #[test]
    fn pictures_of_another_scale_keep_their_size_in_units() {
        let mut icon = Canvas::new_layer(2, 2);
        icon.fill(Rect::new(0, 0, 1, 2), 0xFFFF_0000);
        let mut screen = Canvas::new_at(4, 4, 0xFF00_0000, 2);
        screen.draw_image(&icon, 1, 1, 255);
        // The red half covers units (1, 1)..(2, 3): pixels 2..4, 2..6.
        assert_eq!(screen.pixel(2, 2), 0xFFFF_0000);
        assert_eq!(screen.pixel(3, 5), 0xFFFF_0000);
        assert_eq!(screen.pixel(4, 2), 0xFF00_0000);
        let sharp = icon.scaled_at(2, 2, 2);
        assert_eq!((sharp.pixel_width(), sharp.scale()), (4, 2));
        let mut back = Canvas::new_at(4, 4, 0xFF00_0000, 2);
        back.blit(&screen, 0, 0, back.bounds());
        assert_eq!(back.px, screen.px);
        let small = screen.crop(Rect::new(1, 1, 2, 2));
        assert_eq!((small.w, small.pixel_width(), small.pixel(0, 0)), (2, 4, 0xFFFF_0000));
    }

    #[test]
    fn upscaling_ignores_colour_hidden_under_transparency() {
        let icon = Canvas::from_pixels(2, 1, vec![0x00FF_00FF, 0xFF00_00FF]);
        let enlarged = icon.scaled_at(4, 1, 1);
        for pixel in enlarged.px {
            assert_eq!(pixel & 0x00FF_FFFF, 0x0000_00FF);
        }
    }

    #[test]
    fn soft_pixels_round_outer_corners_and_fill_inner_ones() {
        // An L: the empty cell at the bottom right gets a fillet at its
        // top-left corner; the cell at the top left is rounded off.
        let keys = [1, 1, 1, 0];
        let mut c = Canvas::new(16, 16, 0xFF00_0000);
        c.soft_grid(&keys, 2, 0, 0, 8000, &|_| 0xFFFF_FFFF);
        let v = |x, y| c.pixel(x, y) & 0xFF;
        assert_eq!(v(0, 0), 0); // outside the rounded corner
        assert_eq!(v(4, 0), 255); // the straight top edge
        assert_eq!(v(8, 8), 255); // inside the fillet
        assert_eq!(v(10, 10), 0); // past the fillet's curve
        assert_eq!(v(15, 15), 0);
        // At two pixels per unit the same grid is twice as many pixels.
        let mut sharp = Canvas::new_at(16, 16, 0xFF00_0000, 2);
        sharp.soft_grid(&keys, 2, 0, 0, 8000, &|_| 0xFFFF_FFFF);
        assert_eq!(sharp.pixel(8, 0) & 0xFF, 255);
        assert_eq!(sharp.pixel(16, 16) & 0xFF, 255);
        assert_eq!(sharp.pixel(30, 30) & 0xFF, 0);
    }

    #[test]
    fn a_sheen_lines_only_the_top() {
        let mut c = Canvas::new(10, 6, 0xFF00_0000);
        c.sheen_round(Rect::new(0, 0, 10, 6), 0, 1, 0xFFFF_FFFF);
        assert_eq!(c.pixel(5, 0), 0xFFFF_FFFF);
        assert_eq!(c.pixel(5, 1), 0xFF00_0000);
        assert_eq!(c.pixel(5, 5), 0xFF00_0000);
    }

    #[test]
    fn masks_grow_smoothly() {
        let mut c = Canvas::new_at(3, 3, 0xFF00_0000, 2);
        c.draw_mask(&[0, 0, 0, 0, 255, 0, 0, 0, 0], 3, 3, 0, 0, 0xFFFF_FFFF);
        let v = |x, y| c.pixel(x, y) & 0xFF;
        // The middle unit is the brightest and it fades out evenly.
        assert_eq!(v(2, 2), v(3, 3));
        assert_eq!(v(2, 3), v(3, 2));
        assert!(v(2, 2) > v(1, 2) && v(1, 2) > v(0, 2));
        assert_eq!(v(0, 0), 0);
    }

    #[test]
    fn empty_canvas_blur_and_zero_shadow_do_not_panic() {
        let mut empty = Canvas::new(0, 0, 0);
        empty.blur(4);
        empty.shadow(Rect::new(0, 0, 10, 10), 4, 0, 128);
        let mut c = Canvas::new(10, 10, 0xFF11_2233);
        c.blur(0);
        c.blur(-2);
        c.shadow(Rect::new(2, 2, 4, 4), 2, 0, 128);
        c.shadow(Rect::new(2, 2, 4, 4), 2, -5, 128);
        assert_eq!(c.get(5, 5), 0xFF11_2233);
    }
}
