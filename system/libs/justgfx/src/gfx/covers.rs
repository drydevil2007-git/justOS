//! [`Canvas::covers_round_corners`] against the drawing itself: a shape
//! painted over two different backgrounds hides an area when no pixel of it
//! tells them apart.

use super::*;

#[test]
fn covered_is_what_does_not_show_through() {
    let radii = [[0; 4], [9; 4], [9, 2, 2, 9], [2, 9, 9, 2], [40; 4]];
    let (mut yes, mut no) = (0, 0);
    for scale in [1, 2] {
        for rads in radii {
            let r = Rect::new(3, 2, 26, 22);
            let glass = Canvas::new_at(40, 30, 0xFF20_4060, scale);
            let mut on = [0xFF00_0000, 0xFFFF_FFFF].map(|bg| Canvas::new_at(40, 30, bg, scale));
            for c in &mut on {
                c.blit_round_corners(&glass, r, rads, 0x8010_2030);
                // The outline and the shine stay on the shape.
                c.stroke_round_corners(r, rads, 1, 0x40FF_FFFF);
                c.sheen_round_corners(r, rads, 1, 0x40FF_FFFF);
            }
            let mut filled = [0xFF00_0000, 0xFFFF_FFFF].map(|bg| Canvas::new_at(40, 30, bg, scale));
            for c in &mut filled {
                c.fill_round_corners(r, rads, 0xFF55_6677);
            }
            for (x, y) in (0..34).flat_map(|x| (0..27).map(move |y| (x, y))) {
                for (w, h) in [(1, 1), (3, 5), (12, 4), (26, 3), (3, 22), (20, 20), (26, 22), (0, 4)] {
                    let area = Rect::new(x, y, w, h);
                    let hidden = |two: &[Canvas; 2]| {
                        let p = two[0].up(area);
                        !p.is_empty()
                            && (p.y..p.bottom())
                                .all(|y| (p.x..p.right()).all(|x| inside(&two[0], x, y) && two[0].pixel(x, y) == two[1].pixel(x, y)))
                    };
                    let says = on[0].covers_round_corners(r, rads, area);
                    assert_eq!(says, hidden(&on), "glass {rads:?} at {scale}x: {area:?}");
                    assert_eq!(says, hidden(&filled), "filled {rads:?} at {scale}x: {area:?}");
                    if says {
                        yes += 1
                    } else {
                        no += 1
                    }
                }
            }
        }
    }
    assert!(yes > 1000 && no > 1000, "{yes} covered, {no} not");
}

fn inside(c: &Canvas, x: i32, y: i32) -> bool {
    c.pixel_bounds().contains(x, y)
}

#[test]
fn a_picture_too_big_is_none() {
    assert!(Canvas::try_new_at(i32::MAX, i32::MAX, 0, 1).is_none());
    let c = Canvas::try_new_at(5, 3, 0xFF12_3456, 2).unwrap();
    assert_eq!((c.w, c.h, c.scale(), c.px.len()), (5, 3, 2, 60));
    assert!(c.px.iter().all(|&p| p == 0xFF12_3456));
}

#[test]
fn a_part_of_a_picture_is_opaque_in_a_layer() {
    for scale in [1, 2] {
        let mut picture = Canvas::new_at(20, 10, 0, scale);
        (0..picture.px.len()).for_each(|i| picture.px[i] = i as u32 % 251 * 0x10203);
        let mut layer = Canvas::new_layer_at(8, 8, scale);
        layer.blit_opaque(&picture, 5, 3, Rect::new(2, 1, 4, 5));
        let inner = layer.up(Rect::new(2, 1, 4, 5));
        for (x, y) in (0..8 * scale).flat_map(|x| (0..8 * scale).map(move |y| (x, y))) {
            let from = picture.pixel(x + 3 * scale, y + 2 * scale) | 0xFF00_0000;
            assert_eq!(layer.pixel(x, y), if inner.contains(x, y) { from } else { 0 }, "{x},{y} at {scale}x");
        }
    }
}
