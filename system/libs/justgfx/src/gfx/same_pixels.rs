//! The faster drawing paths draw the same pixels as the plain ones they
//! replaced: each test draws with the old code (kept here) and the new one
//! over many sizes, radii, scales and clips, and compares every pixel.

use super::*;

/// The square root as it was computed before (Newton's steps from n / 2).
fn isqrt_before(n: u32) -> u32 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// [`Canvas::shadow`] as it was, every pixel of the area looked at.
fn shadow_before(c: &mut Canvas, r: Rect, rad: i32, size: i32, strength: u32) {
    if size <= 0 {
        return;
    }
    let s = c.scale;
    let r = c.up(r);
    let size = size * s;
    let rad = (rad * s).min(r.w / 2).min(r.h / 2).max(0);
    let outer = r.grow(size).offset(0, size / 3);
    let area = outer.intersect(&c.clip);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            if r.contains(x, y) && round_cover(&r, rad, x, y) == 16 {
                continue;
            }
            let rr = r.offset(0, size / 3);
            let cx = x.clamp(rr.x + rad, (rr.right() - rad - 1).max(rr.x + rad));
            let cy = y.clamp(rr.y + rad, (rr.bottom() - rad - 1).max(rr.y + rad));
            let (dx, dy) = (x - cx, y - cy);
            let d = isqrt_before((dx * dx + dy * dy) as u32) as i32 - rad;
            if d >= size {
                continue;
            }
            let t = (size - d.max(0)) as u32;
            let a = strength * t * t / (size as u32 * size as u32);
            if a > 0 {
                c.put(x, y, 0, a);
            }
        }
    }
}

/// [`Canvas::stroke_round_corners`] as it was.
fn stroke_before(c: &mut Canvas, r: Rect, rads: [i32; 4], width: i32, col: u32) {
    let s = c.scale;
    let r = c.up(r);
    let width = width * s;
    let inner = r.grow(-width);
    let lim = |v: i32, r: &Rect| (v * s).min(r.w / 2).min(r.h / 2).max(0);
    let outer_rads = rads.map(|v| lim(v, &r));
    let inner_rads = outer_rads.map(|v| (v - width).max(0));
    let area = r.intersect(&c.clip);
    let a = col >> 24;
    if area.is_empty() || a == 0 {
        return;
    }
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let outer = corners_cover(&r, outer_rads, x, y);
            let inn = if inner.contains(x, y) { corners_cover(&inner, inner_rads, x, y) } else { 0 };
            let cov = outer.saturating_sub(inn);
            if cov > 0 {
                c.put(x, y, col, a * cov / 16);
            }
        }
    }
}

/// A small fixed pseudo-random sequence (no dependencies, same every run).
struct Seq(u64);

impl Seq {
    fn next(&mut self, below: i32) -> i32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below.max(1) as u64) as i32
    }
}

/// Canvases to draw the same thing on: plain and layer, 1x and 2x, with and
/// without a clip.
fn pairs(seq: &mut Seq) -> Vec<(Canvas, Canvas)> {
    let mut out = Vec::new();
    for scale in [1, 2] {
        for layer in [false, true] {
            let make = || if layer { Canvas::new_layer_at(90, 70, scale) } else { Canvas::new_at(90, 70, 0xFF30_5070, scale) };
            let (mut a, mut b) = (make(), make());
            if seq.next(2) == 0 {
                let clip = Rect::new(seq.next(40), seq.next(30), 20 + seq.next(80), 20 + seq.next(60));
                a.set_clip(clip);
                b.set_clip(clip);
            }
            out.push((a, b));
        }
    }
    out
}

fn random_rect(seq: &mut Seq) -> Rect {
    // Some empty or inside-out ones too: callers do pass those.
    Rect::new(seq.next(60) - 10, seq.next(50) - 10, seq.next(75) - 5, seq.next(60) - 5)
}

#[test]
fn isqrt_matches_the_old_root_everywhere_it_is_used() {
    for n in 0..(1u32 << 20) {
        assert_eq!(isqrt(n), isqrt_before(n), "n = {n}");
    }
    let mut seq = Seq(7);
    for _ in 0..200_000 {
        let n = ((seq.next(i32::MAX) as u32) << 1) | seq.next(2) as u32;
        assert_eq!(isqrt(n), isqrt_before(n), "n = {n}");
    }
    for n in [u32::MAX, u32::MAX - 1, 1 << 31, (1 << 31) - 1, 65535 * 65535, 65536 * 65535] {
        assert_eq!(isqrt(n), isqrt_before(n), "n = {n}");
    }
}

#[test]
fn shadow_draws_the_same_pixels() {
    let mut seq = Seq(1);
    for round in 0..1500 {
        let (r, rad, size, strength) = (random_rect(&mut seq), seq.next(30), seq.next(44) - 2, seq.next(256) as u32);
        for (mut a, mut b) in pairs(&mut seq) {
            shadow_before(&mut a, r, rad, size, strength);
            b.shadow(r, rad, size, strength);
            assert!(a.px == b.px, "round {round}: {r:?} rad {rad} size {size}");
        }
    }
}

#[test]
fn outline_draws_the_same_pixels() {
    let mut seq = Seq(2);
    for round in 0..1500 {
        let r = random_rect(&mut seq);
        let rads = [seq.next(30), seq.next(30), seq.next(30), seq.next(30)];
        let (width, col) = (seq.next(5), 0x4000_0000 | seq.next(0xFF_FFFF) as u32 | ((seq.next(4) as u32) << 30));
        for (mut a, mut b) in pairs(&mut seq) {
            stroke_before(&mut a, r, rads, width, col);
            b.stroke_round_corners(r, rads, width, col);
            assert!(a.px == b.px, "round {round}: {r:?} rads {rads:?} width {width}");
        }
    }
}

/// [`Canvas::blit_round_corners`] as it was (a division for each pixel).
fn blit_corners_before(c: &mut Canvas, src: &Canvas, r: Rect, rads: [i32; 4], tint: u32) {
    let (sx, sy) = (r.x, r.y);
    let r = c.up(r);
    let rads = rads.map(|v| (v * c.scale).min(r.w / 2).min(r.h / 2).max(0));
    let big = rads.iter().copied().max().unwrap_or(0);
    let area = r.intersect(&c.clip);
    let ta = tint >> 24;
    for y in area.y..area.bottom() {
        let syy = c.source(src, sy, r.y, y);
        if syy < 0 || syy >= src.ph {
            continue;
        }
        let corner_row = y < r.y + big || y >= r.bottom() - big;
        for x in area.x..area.right() {
            let sxx = c.source(src, sx, r.x, x);
            if sxx < 0 || sxx >= src.pw {
                continue;
            }
            let cov = if corner_row { corners_cover(&r, rads, x, y) } else { 16 };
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
fn glass_blit_draws_the_same_pixels() {
    let mut seq = Seq(3);
    // A source with some of everything: colours, alpha, at both scales.
    let sources: Vec<Canvas> = [1, 2]
        .into_iter()
        .map(|scale| {
            let mut s = Canvas::new_layer_at(80, 60, scale);
            for (i, p) in s.px.iter_mut().enumerate() {
                *p = (i as u32).wrapping_mul(2654435761) | 0x2000_0000;
            }
            s
        })
        .collect();
    for round in 0..1500 {
        let r = random_rect(&mut seq);
        let rads = [seq.next(30), seq.next(30), seq.next(30), seq.next(30)];
        let tint = ((seq.next(256) as u32) << 24) | seq.next(0xFF_FFFF) as u32;
        let src = &sources[seq.next(2) as usize];
        for (mut a, mut b) in pairs(&mut seq) {
            blit_corners_before(&mut a, src, r, rads, tint);
            b.blit_round_corners(src, r, rads, tint);
            assert!(a.px == b.px, "round {round}: {r:?} rads {rads:?}");
        }
    }
}

#[test]
fn dimming_gives_the_same_colour() {
    // What the screen's software brightness did for each pixel.
    let before = |p: u32, k: u32| {
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        ((r * k) >> 8) << 16 | ((g * k) >> 8) << 8 | (b * k) >> 8
    };
    // Brightness is 20..=100 %, k = level * 256 / 100.
    for level in 0..=100u32 {
        let k = level * 256 / 100;
        for c in 0..=255u32 {
            for p in [c, c << 8, c << 16, c * 0x01_0101, 0xFF00_0000 | (c * 0x01_0101), (c << 16) | (255 - c)] {
                assert_eq!(dim(p, k), before(p, k), "p {p:08x} k {k}");
            }
        }
    }
}

/// [`blend`] as it was, one channel at a time.
fn blend_before(dst: u32, src: u32, a: u32) -> u32 {
    if a >= 255 {
        return src | 0xFF00_0000;
    }
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    let mix = |s: u32, d: u32| {
        let x = s * a + d * inv + 128;
        (x + (x >> 8)) >> 8
    };
    let r = mix((src >> 16) & 0xFF, (dst >> 16) & 0xFF);
    let g = mix((src >> 8) & 0xFF, (dst >> 8) & 0xFF);
    let b = mix(src & 0xFF, dst & 0xFF);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[test]
fn blend_gives_the_same_colour() {
    // Every opacity against every pair of channel values (one channel at a
    // time is enough: they do not touch), then whole colours at random.
    for a in 0..=256u32 {
        for s in 0..=255u32 {
            for d in 0..=255u32 {
                for shift in [0, 8, 16] {
                    let (src, dst) = ((s << shift) | 0x5A00_0000, (d << shift) | 0x3300_0000);
                    assert_eq!(blend(dst, src, a), blend_before(dst, src, a), "a {a} s {s} d {d} shift {shift}");
                }
            }
        }
    }
    let mut seq = Seq(4);
    for _ in 0..1_000_000 {
        let src = ((seq.next(1 << 16) as u32) << 16) | seq.next(1 << 16) as u32;
        let dst = ((seq.next(1 << 16) as u32) << 16) | seq.next(1 << 16) as u32;
        let a = seq.next(300) as u32;
        assert_eq!(blend(dst, src, a), blend_before(dst, src, a));
    }
}

/// [`Canvas::fill_round_grad`] as it was, every pixel on its own.
fn fill_grad_before(c: &mut Canvas, r: Rect, rad: i32, top: u32, bottom: u32) {
    let r = c.up(r);
    let rad = (rad * c.scale).min(r.w / 2).min(r.h / 2);
    let area = r.intersect(&c.clip);
    if area.is_empty() {
        return;
    }
    for y in area.y..area.bottom() {
        let t = if r.h > 1 { ((y - r.y) * 255 / (r.h - 1)) as u32 } else { 0 };
        let col = if top == bottom { top } else { mix(top, bottom, t) };
        let a = col >> 24;
        let corner_row = y < r.y + rad || y >= r.bottom() - rad;
        for x in area.x..area.right() {
            let cov = if corner_row { round_cover(&r, rad, x, y) } else { 16 };
            if cov == 0 {
                continue;
            }
            c.put(x, y, col, a * cov / 16);
        }
    }
}

/// [`Canvas::fill_round_corners`] as it was.
fn fill_corners_before(c: &mut Canvas, r: Rect, rads: [i32; 4], col: u32) {
    let r = c.up(r);
    let lim = |v: i32| (v * c.scale).min(r.w / 2).min(r.h / 2).max(0);
    let [tl, tr, br, bl] = rads.map(lim);
    let area = r.intersect(&c.clip);
    let a = col >> 24;
    if area.is_empty() || a == 0 {
        return;
    }
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let top = y < r.y + tl.max(tr);
            let bottom = y >= r.bottom() - bl.max(br);
            let cov = if !top && !bottom {
                16
            } else {
                let left = x < r.x + r.w / 2;
                let rad = match (y < r.y + r.h / 2, left) {
                    (true, true) => tl,
                    (true, false) => tr,
                    (false, false) => br,
                    (false, true) => bl,
                };
                round_cover(&r, rad, x, y)
            };
            if cov > 0 {
                c.put(x, y, col, a * cov / 16);
            }
        }
    }
}

/// [`Canvas::stroke_round`] as it was.
fn stroke_round_before(c: &mut Canvas, r: Rect, rad: i32, width: i32, col: u32) {
    let s = c.scale;
    let r = c.up(r);
    let width = width * s;
    let inner = r.grow(-width);
    let rad = (rad * s).min(r.w / 2).min(r.h / 2);
    let irad = (rad - width).max(0);
    let area = r.intersect(&c.clip);
    let a = col >> 24;
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let outer = round_cover(&r, rad, x, y);
            let inn = if inner.contains(x, y) { round_cover(&inner, irad, x, y) } else { 0 };
            let cov = outer.saturating_sub(inn);
            if cov > 0 {
                c.put(x, y, col, a * cov / 16);
            }
        }
    }
}

/// [`Canvas::blit_round_faded`] (and `blit_round_from`) as it was.
#[allow(clippy::too_many_arguments)]
fn blit_faded_before(c: &mut Canvas, src: &Canvas, sx: i32, sy: i32, r: Rect, rad: i32, tint: u32, opacity: u32) {
    let opacity = opacity.min(255);
    if opacity == 0 {
        return;
    }
    let r = c.up(r);
    let rad = (rad * c.scale).min(r.w / 2).min(r.h / 2);
    let area = r.intersect(&c.clip);
    let ta = tint >> 24;
    for y in area.y..area.bottom() {
        let syy = c.source(src, sy, r.y, y);
        if syy < 0 || syy >= src.ph {
            continue;
        }
        let corner_row = y < r.y + rad || y >= r.bottom() - rad;
        for x in area.x..area.right() {
            let sxx = c.source(src, sx, r.x, x);
            if sxx < 0 || sxx >= src.pw {
                continue;
            }
            let cov = if corner_row { round_cover(&r, rad, x, y) } else { 16 };
            if cov == 0 {
                continue;
            }
            let px = src.pixel(sxx, syy);
            let s = blend(px, tint, ta);
            c.put(x, y, s, (px >> 24) * cov * opacity / (16 * 255));
        }
    }
}

#[test]
fn fills_draw_the_same_pixels() {
    let mut seq = Seq(5);
    for round in 0..1500 {
        let r = random_rect(&mut seq);
        let rads = [seq.next(30), seq.next(30), seq.next(30), seq.next(30)];
        let mut colour = || ((seq.next(6) as u32 * 51) << 24) | seq.next(0xFF_FFFF) as u32;
        let (top, other) = (colour(), colour());
        let bottom = if round % 2 == 0 { top } else { other };
        for (mut a, mut b) in pairs(&mut seq) {
            fill_grad_before(&mut a, r, rads[0], top, bottom);
            b.fill_round_grad(r, rads[0], top, bottom);
            assert!(a.px == b.px, "round {round}: {r:?} rad {} {top:08x} {bottom:08x}", rads[0]);
            fill_corners_before(&mut a, r, rads, other);
            b.fill_round_corners(r, rads, other);
            assert!(a.px == b.px, "round {round}: {r:?} rads {rads:?} {other:08x}");
            stroke_round_before(&mut a, r, rads[1], 1 + round % 4, top);
            b.stroke_round(r, rads[1], 1 + round % 4, top);
            assert!(a.px == b.px, "round {round}: outline {r:?} rad {}", rads[1]);
        }
    }
}

#[test]
fn faded_glass_draws_the_same_pixels() {
    let mut seq = Seq(6);
    let sources: Vec<Canvas> = [1, 2]
        .into_iter()
        .map(|scale| {
            let mut s = Canvas::new_layer_at(80, 60, scale);
            for (i, p) in s.px.iter_mut().enumerate() {
                *p = (i as u32).wrapping_mul(2654435761) | if i % 3 == 0 { 0xFF00_0000 } else { 0 };
            }
            s
        })
        .collect();
    for round in 0..1500 {
        let (r, rad) = (random_rect(&mut seq), seq.next(30));
        let (sx, sy) = (seq.next(60) - 20, seq.next(60) - 20);
        let tint = ((seq.next(256) as u32) << 24) | seq.next(0xFF_FFFF) as u32;
        let opacity = [255, 255, seq.next(256) as u32][seq.next(3) as usize];
        let src = &sources[seq.next(2) as usize];
        for (mut a, mut b) in pairs(&mut seq) {
            blit_faded_before(&mut a, src, sx, sy, r, rad, tint, opacity);
            b.blit_round_faded_from(src, sx, sy, r, rad, tint, opacity);
            assert!(a.px == b.px, "round {round}: {r:?} from {sx},{sy} rad {rad} opacity {opacity}");
        }
    }
}
