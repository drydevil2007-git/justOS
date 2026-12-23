//! Squircles: rectangles whose corners are the continuous curve of justOS's
//! icons (a corner smoothed at 60%: a short arc in the middle, eased into
//! the sides by two curves, so the edge has no kink where it turns) instead
//! of a quarter of a circle. The dynamic bar, its buttons and its boxes use
//! them, so that they follow the icons inside them.
//!
//! A corner of radius `R` reaches `1.6 R` along each side. Where the shape
//! has no room for that (a pill: `R` is half the height) the smoothing
//! shrinks, down to a plain quarter circle.
//!
//! Each corner is turned into a table, once per drawing: for every quarter
//! of a pixel row from the side's edge, how far in the edge is. A pixel's
//! coverage is then four exact horizontal coverages, one per quarter row.

use super::{angle_permille, between, blend, Canvas, Rect};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use justmath::{atan2, ceil, cos, sin, sqrt, tan};

/// How much the corners are smoothed (Figma's "corner smoothing").
pub const SMOOTHING: f64 = 0.6;
/// Quarter rows per pixel.
const SUB: i32 = 4;
/// The table's unit: 1/256 of a pixel.
const ONE: i32 = 256;

/// The four radii of a squircle (top left, top right, bottom right, bottom
/// left), all `r`.
pub const fn even(r: i32) -> [i32; 4] {
    [r, r, r, r]
}

fn bezier(out: &mut Vec<(f64, f64)>, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) {
    for i in 1..=12 {
        let t = i as f64 / 12.0;
        let m = 1.0 - t;
        let (a, b, c, d) = (m * m * m, 3.0 * m * m * t, 3.0 * m * t * t, t * t * t);
        out.push((a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1));
    }
}

/// The top right corner of radius `r` smoothed by `xi`, with the corner's
/// own sides as axes: from (`p`, 0) on the top side to (0, `p`) on the right
/// one, where `p = (1 + xi) r`; x is the distance from the right side, y
/// from the top one.
fn curve(r: f64, xi: f64) -> Vec<(f64, f64)> {
    let rad = |deg: f64| deg * core::f64::consts::PI / 180.0;
    let p = (1.0 + xi) * r;
    let arc = 90.0 * (1.0 - xi);
    let l = sin(rad(arc / 2.0)) * r * core::f64::consts::SQRT_2;
    let alpha = (90.0 - arc) / 2.0;
    let p34 = r * tan(rad(alpha / 2.0));
    let beta = 45.0 * xi;
    let c = p34 * cos(rad(beta));
    let d = c * tan(rad(beta));
    let b = (p - l - c - d) / 3.0;
    let a = 2.0 * b;
    // As drawn on a shape `p` wide (x to the right), then flipped.
    let s = (0.0, 0.0);
    let mut pts = alloc::vec![s];
    let e1 = (a + b + c, d);
    bezier(&mut pts, s, (a, 0.0), (a + b, 0.0), e1);
    let e2 = (e1.0 + l, e1.1 + l);
    let (mx, my) = ((e1.0 + e2.0) / 2.0, (e1.1 + e2.1) / 2.0);
    let hl = sqrt((e2.0 - e1.0) * (e2.0 - e1.0) + (e2.1 - e1.1) * (e2.1 - e1.1)) / 2.0;
    if hl > 1e-9 {
        let h = sqrt((r * r - hl * hl).max(0.0));
        let (ux, uy) = ((e2.0 - e1.0) / (2.0 * hl), (e2.1 - e1.1) / (2.0 * hl));
        let (cx, cy) = (mx - uy * h, my + ux * h);
        let a0 = atan2(e1.1 - cy, e1.0 - cx);
        let a1 = atan2(e2.1 - cy, e2.0 - cx);
        for i in 1..=16 {
            let t = a0 + (a1 - a0) * i as f64 / 16.0;
            pts.push((cx + r * cos(t), cy + r * sin(t)));
        }
    }
    let e3 = (e2.0 + d, e2.1 + a + b + c);
    bezier(&mut pts, e2, (e2.0 + d, e2.1 + c), (e2.0 + d, e2.1 + b + c), e3);
    pts.into_iter().map(|(x, y)| ((p - x).max(0.0), y.max(0.0))).collect()
}

/// One corner, in pixels.
#[derive(Clone, Default)]
pub(super) struct Corner {
    /// How far it reaches along each side.
    pub ext: i32,
    /// For each quarter row from the side's edge, how far in the edge is
    /// (1/256 px).
    inset: Vec<i32>,
    /// The curve's length (1/256 px).
    pub len: i32,
}

impl Corner {
    /// A corner of radius `rad` in a shape whose shorter side is `2 * room`.
    pub fn new(rad: i32, room: i32) -> Corner {
        if rad <= 0 || room <= 0 {
            return Corner::default();
        }
        let room_f = room as f64;
        let r = (rad as f64).min(room_f);
        let xi = if r >= room_f { 0.0 } else { SMOOTHING.min(room_f / r - 1.0) };
        let pts = curve(r, xi);
        let p = (1.0 + xi) * r;
        let ext = (ceil(p - 1e-6) as i32).clamp(1, room.max(1));
        let mut inset = Vec::with_capacity((ext * SUB) as usize);
        let mut k = 0;
        for j in 0..ext * SUB {
            let v = (j as f64 + 0.5) / SUB as f64;
            while k + 1 < pts.len() && pts[k + 1].1 < v {
                k += 1;
            }
            let u = if k + 1 >= pts.len() || v >= p {
                0.0
            } else {
                let (a, b) = (pts[k], pts[k + 1]);
                let t = if b.1 > a.1 { ((v - a.1) / (b.1 - a.1)).clamp(0.0, 1.0) } else { 1.0 };
                a.0 + (b.0 - a.0) * t
            };
            inset.push((u * ONE as f64) as i32);
        }
        let len: f64 = pts.windows(2).map(|w| sqrt((w[1].0 - w[0].0) * (w[1].0 - w[0].0) + (w[1].1 - w[0].1) * (w[1].1 - w[0].1))).sum();
        Corner { ext, inset, len: (len * ONE as f64) as i32 }
    }

    #[inline]
    fn at(&self, sub: i32) -> i32 {
        self.inset.get(sub as usize).copied().unwrap_or(0)
    }
}

/// The corners made lately, by radius and room: making one takes sines
/// and square roots, which the kernel does without the FPU, and the bar
/// draws dozens of them in every frame.
struct Cache {
    busy: AtomicBool,
    items: UnsafeCell<Vec<(i32, i32, Arc<Corner>)>>,
}

// The lock below guards the list.
unsafe impl Sync for Cache {}

static CACHE: Cache = Cache { busy: AtomicBool::new(false), items: UnsafeCell::new(Vec::new()) };
const CACHE_MAX: usize = 96;

/// The corner of radius `rad` in a shape whose shorter side is `2 *
/// room`, made once.
fn corner(rad: i32, room: i32) -> Arc<Corner> {
    // Past 1.6 times the radius the room changes nothing.
    let room = room.min(rad.max(0) * 2);
    let key = (rad.max(0), room.max(0));
    while CACHE.busy.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    // SAFETY: `busy` is held.
    let items = unsafe { &mut *CACHE.items.get() };
    let found = items.iter().position(|(r, m, _)| (*r, *m) == key);
    let got = match found {
        Some(i) => {
            // The most used stay at the front.
            let c = items[i].2.clone();
            if i > 0 {
                items.swap(i, i - 1);
            }
            c
        }
        None => {
            let c = Arc::new(Corner::new(key.0, key.1));
            if items.len() >= CACHE_MAX {
                items.pop();
            }
            items.push((key.0, key.1, c.clone()));
            c
        }
    };
    CACHE.busy.store(false, Ordering::Release);
    got
}

/// A squircle in pixels.
pub(super) struct Shape {
    pub r: Rect,
    pub c: [Arc<Corner>; 4],
}

impl Shape {
    pub fn new(r: Rect, rads: [i32; 4]) -> Shape {
        let room = r.w.min(r.h) / 2;
        Shape { r, c: rads.map(|v| corner(v, room)) }
    }

    /// The rows at the top and at the bottom where corners are.
    pub fn top_rows(&self) -> i32 {
        self.c[0].ext.max(self.c[1].ext)
    }

    pub fn bottom_rows(&self) -> i32 {
        self.c[2].ext.max(self.c[3].ext)
    }

    /// How much of pixel (`x`, `y`) the shape covers, 0..=16.
    pub fn cover(&self, x: i32, y: i32) -> u32 {
        let r = &self.r;
        if !r.contains(x, y) {
            return 0;
        }
        let (left, top) = (x < r.x + r.w / 2, y < r.y + r.h / 2);
        let i = match (top, left) {
            (true, true) => 0,
            (true, false) => 1,
            (false, false) => 2,
            (false, true) => 3,
        };
        let c = &self.c[i];
        let inx = if left { x < r.x + c.ext } else { x >= r.right() - c.ext };
        let iny = if top { y < r.y + c.ext } else { y >= r.bottom() - c.ext };
        if !inx || !iny {
            return 16;
        }
        let base = if top { (y - r.y) * SUB } else { (r.bottom() - 1 - y) * SUB };
        let mut sum = 0;
        for j in 0..SUB {
            let ins = c.at(base + j);
            sum += if left {
                ((x + 1) * ONE - (r.x * ONE + ins)).clamp(0, ONE)
            } else {
                ((r.right() * ONE - ins) - x * ONE).clamp(0, ONE)
            };
        }
        ((sum * 16 + SUB * ONE / 2) / (SUB * ONE)) as u32
    }

    /// The whole way round, from the middle of the top side clockwise
    /// (1/256 px).
    pub fn perimeter(&self) -> i32 {
        let (w, h) = (self.r.w * ONE, self.r.h * ONE);
        let e = self.c.each_ref().map(|c| c.ext * ONE);
        2 * w + 2 * h - 2 * (e[0] + e[1] + e[2] + e[3]) + self.c.iter().map(|c| c.len).sum::<i32>()
    }

    /// How far round the outline pixel (`x`, `y`) is, from the middle of
    /// the top side clockwise (1/256 px).
    pub fn along(&self, x: i32, y: i32) -> i32 {
        let r = &self.r;
        let (w, h) = (r.w * ONE, r.h * ONE);
        let e: [i32; 4] = self.c.each_ref().map(|c| c.ext);
        let el: [i32; 4] = e.map(|v| v * ONE);
        let l: [i32; 4] = self.c.each_ref().map(|c| c.len);
        // Where each piece starts.
        let s_tr = w / 2 - el[1];
        let s_right = s_tr + l[1];
        let s_br = s_right + (h - el[1] - el[2]);
        let s_bottom = s_br + l[2];
        let s_bl = s_bottom + (w - el[2] - el[3]);
        let s_left = s_bl + l[3];
        let s_tl = s_left + (h - el[3] - el[0]);
        let s_top = s_tl + l[0];
        let (fx, fy) = (x * ONE + ONE / 2, y * ONE + ONE / 2);
        let (x0, y0, x1, y1) = (r.x * ONE, r.y * ONE, r.right() * ONE, r.bottom() * ONE);
        let corner = |cx: i32, cy: i32, start: i32, len: i32, from: u32| {
            let a = angle_permille((fx - cx) / 16, (fy - cy) / 16);
            let a = (a + 1000 - from) % 1000;
            start + (len as i64 * a.min(250) as i64 / 250) as i32
        };
        if fx >= x1 - el[1] && fy < y0 + el[1] {
            return corner(x1 - el[1], y0 + el[1], s_tr, l[1], 0);
        }
        if fx >= x1 - el[2] && fy >= y1 - el[2] {
            return corner(x1 - el[2], y1 - el[2], s_br, l[2], 250);
        }
        if fx < x0 + el[3] && fy >= y1 - el[3] {
            return corner(x0 + el[3], y1 - el[3], s_bl, l[3], 500);
        }
        if fx < x0 + el[0] && fy < y0 + el[0] {
            return corner(x0 + el[0], y0 + el[0], s_tl, l[0], 750);
        }
        let (dt, db, dl, dr) = (fy - y0, y1 - fy, fx - x0, x1 - fx);
        let m = dt.min(db).min(dl).min(dr);
        if m == dt {
            if fx >= x0 + w / 2 {
                fx - (x0 + w / 2)
            } else {
                s_top + (fx - (x0 + el[0]))
            }
        } else if m == dr {
            s_right + (fy - (y0 + el[1]))
        } else if m == db {
            s_bottom + ((x1 - el[2]) - fx)
        } else {
            s_left + ((y1 - el[3]) - fy)
        }
    }
}

impl Canvas {
    fn squircle_px(&self, r: Rect, rads: [i32; 4]) -> Shape {
        let s = self.scale;
        Shape::new(self.up(r), rads.map(|v| v * s))
    }

    /// Fills a squircle with its own radius at each corner (top left, top
    /// right, bottom right, bottom left).
    pub fn fill_squircle(&mut self, r: Rect, rads: [i32; 4], c: u32) {
        self.fill_squircle_grad(r, rads, c, c);
    }

    /// A squircle with a vertical gradient from `top` to `bottom`.
    pub fn fill_squircle_grad(&mut self, r: Rect, rads: [i32; 4], top: u32, bottom: u32) {
        let sh = self.squircle_px(r, rads);
        let r = sh.r;
        let area = r.intersect(&self.clip);
        let (tr, br) = (sh.top_rows(), sh.bottom_rows());
        for y in area.y..area.bottom() {
            let t = if r.h > 1 { ((y - r.y) * 255 / (r.h - 1)) as u32 } else { 0 };
            let c = if top == bottom { top } else { super::mix(top, bottom, t) };
            let a = c >> 24;
            if a == 0 {
                continue;
            }
            let corner_row = y < r.y + tr || y >= r.bottom() - br;
            for x in area.x..area.right() {
                let cov = if corner_row { sh.cover(x, y) } else { 16 };
                if cov > 0 {
                    self.put(x, y, c, a * cov / 16);
                }
            }
        }
    }

    /// The outline of a squircle, `width` units wide, inside it (the inner
    /// edge follows the outer one: its radii are `width` smaller).
    pub fn stroke_squircle(&mut self, r: Rect, rads: [i32; 4], width: i32, c: u32) {
        self.ring_squircle(r, rads, width, 0, 1000, c);
    }

    /// Part of a squircle's outline, `width` units wide, inside it: from
    /// `from` to `from + len` thousandths of the way round, starting at the
    /// middle of the top side and going clockwise (the battery round the
    /// status, how far a download is).
    pub fn ring_squircle(&mut self, r: Rect, rads: [i32; 4], width: i32, from: u32, len: u32, c: u32) {
        if len == 0 || c >> 24 == 0 {
            return;
        }
        let s = self.scale;
        let wpx = (width * s).max(1);
        let outer = self.squircle_px(r, rads);
        let inner_r = outer.r.grow(-wpx);
        let inner = Shape::new(inner_r, rads.map(|v| (v * s - wpx).max(0)));
        let full = len >= 1000;
        let total = outer.perimeter().max(1) as i64;
        let start = (total * from.min(1000) as i64 / 1000) as i32;
        let end = (total * (from + len).min(2000) as i64 / 1000) as i32;
        let total = total as i32;
        let a = c >> 24;
        let area = outer.r.intersect(&self.clip);
        // Away from the corners the inside has nothing of the ring: left
        // out, row by row.
        let side = outer.c.iter().chain(&inner.c).map(|k| k.ext).max().unwrap_or(0);
        for y in area.y..area.bottom() {
            let (left, right) = if y < inner_r.y || y >= inner_r.bottom() {
                (area.right(), area.right())
            } else {
                let plain = y >= inner_r.y + side && y < inner_r.bottom() - side;
                let side = if plain { 0 } else { side };
                between(&area, inner_r.x + side, inner_r.right() - side)
            };
            for x in (area.x..left).chain(right..area.right()) {
                let o = outer.cover(x, y);
                if o == 0 {
                    continue;
                }
                let i = if inner_r.contains(x, y) { inner.cover(x, y) } else { 0 };
                let mut cov = o.saturating_sub(i);
                if cov == 0 {
                    continue;
                }
                if !full {
                    let mut p = outer.along(x, y);
                    if p < start {
                        p += total;
                    }
                    // Soft over a pixel at both ends.
                    let k = (ONE * s).max(ONE);
                    let f_in = ((p - start) * 16 / k).clamp(0, 16);
                    let f_out = ((end - p) * 16 / k).clamp(0, 16);
                    cov = cov * f_in.min(f_out) as u32 / 16;
                    if cov == 0 {
                        continue;
                    }
                }
                self.put(x, y, c, a * cov / 16);
            }
        }
    }

    /// Frosted glass in a squircle: `src` (the blurred wallpaper, read at
    /// the same screen position) with `tint` over it.
    pub fn blit_squircle(&mut self, src: &Canvas, r: Rect, rads: [i32; 4], tint: u32) {
        let (sx, sy) = (r.x, r.y);
        let sh = self.squircle_px(r, rads);
        let r = sh.r;
        let area = r.intersect(&self.clip);
        let ta = tint >> 24;
        let (tr, br) = (sh.top_rows(), sh.bottom_rows());
        let side = tr.max(br);
        let same = src.scale == self.scale;
        let shift = sx * src.scale - r.x;
        for y in area.y..area.bottom() {
            let syy = self.source(src, sy, r.y, y);
            if syy < 0 || syy >= src.ph {
                continue;
            }
            let corner_row = y < r.y + tr || y >= r.bottom() - br;
            // The columns covered whole, when the two canvases go together
            // pixel by pixel.
            let mut whole = (area.right(), area.right());
            if same {
                let side = if corner_row { side } else { 0 };
                whole = between(&area, (r.x + side).max(-shift), (r.right() - side).min(src.pw - shift));
                self.glass_span(src, y, whole, (whole.0 + shift, syy), tint, 255);
            }
            for x in (area.x..whole.0).chain(whole.1..area.right()) {
                let sxx = if same { x + shift } else { self.source(src, sx, r.x, x) };
                if sxx < 0 || sxx >= src.pw {
                    continue;
                }
                let cov = if corner_row { sh.cover(x, y) } else { 16 };
                if cov == 0 {
                    continue;
                }
                let px = src.pixel(sxx, syy);
                let s = blend(px, tint, ta);
                self.put(x, y, s, (px >> 24) * cov / 16);
            }
        }
    }

    /// Keeps only what is inside a squircle: everything else in the clip
    /// becomes clear (a layer) — to cut a picture to an icon's shape.
    pub fn mask_squircle(&mut self, r: Rect, rads: [i32; 4]) {
        let sh = self.squircle_px(r, rads);
        let area = self.clip;
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let cov = sh.cover(x, y);
                if cov < 16 {
                    let i = (y * self.pw + x) as usize;
                    let p = self.px[i];
                    let a = (p >> 24) * cov / 16;
                    self.px[i] = (a << 24) | (p & 0xFF_FFFF);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The two below as they were, every pixel on its own.
    #[allow(clippy::too_many_arguments)]
    fn ring_before(c: &mut Canvas, r: Rect, rads: [i32; 4], width: i32, from: u32, len: u32, col: u32) {
        if len == 0 || col >> 24 == 0 {
            return;
        }
        let s = c.scale;
        let wpx = (width * s).max(1);
        let outer = c.squircle_px(r, rads);
        let inner_r = outer.r.grow(-wpx);
        let inner = Shape::new(inner_r, rads.map(|v| (v * s - wpx).max(0)));
        let full = len >= 1000;
        let total = outer.perimeter().max(1) as i64;
        let start = (total * from.min(1000) as i64 / 1000) as i32;
        let end = (total * (from + len).min(2000) as i64 / 1000) as i32;
        let total = total as i32;
        let a = col >> 24;
        let area = outer.r.intersect(&c.clip);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let o = outer.cover(x, y);
                if o == 0 {
                    continue;
                }
                let i = if inner_r.contains(x, y) { inner.cover(x, y) } else { 0 };
                let mut cov = o.saturating_sub(i);
                if cov == 0 {
                    continue;
                }
                if !full {
                    let mut p = outer.along(x, y);
                    if p < start {
                        p += total;
                    }
                    // Soft over a pixel at both ends.
                    let k = (ONE * s).max(ONE);
                    let f_in = ((p - start) * 16 / k).clamp(0, 16);
                    let f_out = ((end - p) * 16 / k).clamp(0, 16);
                    cov = cov * f_in.min(f_out) as u32 / 16;
                    if cov == 0 {
                        continue;
                    }
                }
                c.put(x, y, col, a * cov / 16);
            }
        }
    }

    fn blit_squircle_before(c: &mut Canvas, src: &Canvas, r: Rect, rads: [i32; 4], tint: u32) {
        let (sx, sy) = (r.x, r.y);
        let sh = c.squircle_px(r, rads);
        let r = sh.r;
        let area = r.intersect(&c.clip);
        let ta = tint >> 24;
        let (tr, br) = (sh.top_rows(), sh.bottom_rows());
        for y in area.y..area.bottom() {
            let syy = c.source(src, sy, r.y, y);
            if syy < 0 || syy >= src.ph {
                continue;
            }
            let corner_row = y < r.y + tr || y >= r.bottom() - br;
            for x in area.x..area.right() {
                let sxx = c.source(src, sx, r.x, x);
                if sxx < 0 || sxx >= src.pw {
                    continue;
                }
                let cov = if corner_row { sh.cover(x, y) } else { 16 };
                if cov == 0 {
                    continue;
                }
                let px = src.pixel(sxx, syy);
                let s = blend(px, tint, ta);
                c.put(x, y, s, (px >> 24) * cov / 16);
            }
        }
    }

    #[test]
    fn rings_and_glass_draw_the_same_pixels() {
        let mut n = 1u64;
        let mut next = |below: i32| {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((n >> 33) % below as u64) as i32
        };
        for round in 0..1200 {
            let scale = 1 + round % 2;
            let make = || if round % 3 == 0 { Canvas::new_layer_at(90, 70, scale) } else { Canvas::new_at(90, 70, 0xFF30_5070, scale) };
            let (mut a, mut b) = (make(), make());
            let clip = if round % 5 == 0 { Rect::new(next(40), next(30), 20 + next(70), 20 + next(50)) } else { Rect::new(0, 0, 90, 70) };
            a.set_clip(clip);
            b.set_clip(clip);
            let mut src = Canvas::new_layer_at(80, 60, 1 + (round / 2) % 2);
            for (i, p) in src.px.iter_mut().enumerate() {
                *p = (i as u32).wrapping_mul(2654435761) | if i % 3 == 0 { 0xFF00_0000 } else { 0 };
            }
            let r = Rect::new(next(60) - 10, next(50) - 10, next(75) - 5, next(60) - 5);
            let rads = [next(30), next(30), next(30), next(30)];
            blit_squircle_before(&mut a, &src, r, rads, 0x9010_2030);
            b.blit_squircle(&src, r, rads, 0x9010_2030);
            assert!(a.px == b.px, "round {round}: glass {r:?} {rads:?}");
            let (width, from, len) = (next(5), next(1000) as u32, [1000, next(1000) as u32][next(2) as usize]);
            ring_before(&mut a, r, rads, width, from, len, 0xC0FF_8040);
            b.ring_squircle(r, rads, width, from, len, 0xC0FF_8040);
            assert!(a.px == b.px, "round {round}: ring {r:?} {rads:?} {width} {from} {len}");
        }
    }


    #[test]
    fn corner_reaches_one_point_six_r() {
        let c = Corner::new(20, 100);
        assert_eq!(c.ext, 32);
        // At the side's edge the curve is in by all of it, at the end by none.
        assert!(c.at(0) > 15 * ONE);
        assert_eq!(c.at(c.ext * SUB - 1) / ONE, 0);
        for j in 1..c.ext * SUB {
            assert!(c.at(j) <= c.at(j - 1));
        }
    }

    #[test]
    fn a_pill_stays_round() {
        let c = Corner::new(30, 30);
        assert_eq!(c.ext, 30);
        let sh = Shape::new(Rect::new(0, 0, 200, 60), even(30));
        // The middle of the left end is covered, its top corner not.
        assert_eq!(sh.cover(0, 30), 16);
        assert_eq!(sh.cover(1, 0), 0);
        assert_eq!(sh.cover(100, 0), 16);
    }

    #[test]
    fn covers_inside_not_outside() {
        let sh = Shape::new(Rect::new(10, 10, 100, 60), even(16));
        assert_eq!(sh.cover(60, 40), 16);
        assert_eq!(sh.cover(10, 10), 0);
        assert_eq!(sh.cover(109, 69), 0);
        assert_eq!(sh.cover(5, 40), 0);
        // Symmetric.
        for (x, y) in [(12, 14), (15, 11), (20, 12)] {
            let a = sh.cover(x, y);
            assert_eq!(a, sh.cover(10 + 109 - x, y));
            assert_eq!(a, sh.cover(x, 10 + 69 - y));
        }
    }

    #[test]
    fn along_goes_round_clockwise() {
        let sh = Shape::new(Rect::new(0, 0, 100, 50), even(12));
        let total = sh.perimeter();
        let top = sh.along(50, 0);
        let right = sh.along(99, 25);
        let bottom = sh.along(50, 49);
        let left = sh.along(0, 25);
        assert!(top < ONE);
        assert!(top < right && right < bottom && bottom < left && left < total);
        assert!((bottom - total / 2).abs() < 2 * ONE);
    }
}
