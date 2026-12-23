//! Windows stacked in one picture: which part of it is out of date once they
//! moved, opened, closed or changed places.

use crate::wm::R;
use alloc::vec;

/// A window in the picture: all it may paint (its shadow included), and
/// whether it is drawn as the focused one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layer {
    pub id: u32,
    pub area: R,
    pub focused: bool,
}

/// What to paint again in a picture of `before` (bottom to top) for it to
/// be one of `after`: the areas of the windows that are not the same, or not
/// in the same order, in both. None when nothing changed.
pub fn changed(before: &[Layer], after: &[Layer]) -> Option<R> {
    if before == after {
        return None;
    }
    // The longest run of windows the two have in common, in order: those
    // stay as they are, all the others are painted again.
    let (n, m) = (before.len(), after.len());
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut len = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            len[at(i, j)] = if before[i] == after[j] { len[at(i + 1, j + 1)] + 1 } else { len[at(i + 1, j)].max(len[at(i, j + 1)]) };
        }
    }
    let mut out: Option<R> = None;
    let mut add = |r: R| {
        if r.w > 0 && r.h > 0 {
            out = Some(out.map_or(r, |o| union(o, r)));
        }
    };
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && before[i] == after[j] {
            i += 1;
            j += 1;
        } else if j == m || i < n && len[at(i + 1, j)] >= len[at(i, j + 1)] {
            add(before[i].area);
            i += 1;
        } else {
            add(after[j].area);
            j += 1;
        }
    }
    out
}

fn union(a: R, b: R) -> R {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    R::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn l(id: u32, x: i32) -> Layer {
        Layer { id, area: R::new(x, 0, 10, 10), focused: false }
    }

    #[test]
    fn nothing_changed() {
        assert_eq!(changed(&[], &[]), None);
        assert_eq!(changed(&[l(1, 0), l(2, 50)], &[l(1, 0), l(2, 50)]), None);
    }

    #[test]
    fn opened_closed_moved() {
        let (a, b, c) = (l(1, 0), l(2, 50), l(3, 100));
        // Only the window that came or went, not those around it.
        assert_eq!(changed(&[a, c], &[a, b, c]), Some(b.area));
        assert_eq!(changed(&[a, b, c], &[a, c]), Some(b.area));
        // Moved: where it was and where it is.
        assert_eq!(changed(&[a, b], &[a, l(2, 70)]), Some(R::new(50, 0, 30, 10)));
        // Focus alone changes how a window looks.
        assert_eq!(changed(&[a, b], &[a, Layer { focused: true, ..b }]), Some(b.area));
    }

    #[test]
    fn brought_to_the_front() {
        let (a, b, c) = (l(1, 0), l(2, 50), l(3, 100));
        assert_eq!(changed(&[a, b, c], &[b, c, a]), Some(a.area));
    }

    /// Every pair of small stacks, painted for real: painting only what
    /// `changed` says gives the picture painted from nothing.
    #[test]
    fn painting_that_part_is_enough() {
        const W: i32 = 6;
        let paint = |px: &mut [u32], stack: &[Layer], clip: R| {
            for y in clip.y.max(0)..clip.bottom().min(W) {
                for x in clip.x.max(0)..clip.right().min(W) {
                    let mut v = 7u32;
                    for l in stack.iter().filter(|l| l.area.contains(x, y)) {
                        // Order matters, as with a shadow over a window.
                        v = v.wrapping_mul(31).wrapping_add(l.id * 2 + l.focused as u32);
                    }
                    px[(y * W + x) as usize] = v;
                }
            }
        };
        let all = R::new(0, 0, W, W);
        let mut seed = 1u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        for _ in 0..4000 {
            let mut stack = || -> Vec<Layer> {
                let mut ids: Vec<u32> = (1..5).collect();
                (0..rnd(5))
                    .map(|_| {
                        let id = ids.remove(rnd(ids.len() as u32) as usize);
                        let (x, y) = (rnd(3) as i32 - 1 + id as i32, rnd(2) as i32);
                        Layer { id, area: R::new(x, y, 2 + rnd(2) as i32, 3), focused: rnd(4) == 0 }
                    })
                    .collect()
            };
            let (before, after) = (stack(), stack());
            let (mut kept, mut fresh) = ([0u32; 36], [0u32; 36]);
            paint(&mut kept, &before, all);
            paint(&mut fresh, &after, all);
            if let Some(r) = changed(&before, &after) {
                paint(&mut kept, &after, r);
            }
            assert_eq!(kept, fresh, "{before:?} -> {after:?}");
        }
    }
}
