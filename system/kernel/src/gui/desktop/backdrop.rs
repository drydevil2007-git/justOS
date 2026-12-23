//! The backdrop: the wallpaper, the widgets and the windows at rest, kept as
//! one picture.
//!
//! The dock, the launchpad, a menu, a window that opens or shrinks away: what
//! moves is drawn over all of that, and drawing every window again for each
//! frame of it was most of the frame. Here a frame copies the picture and
//! draws only what moves. The picture is painted again where [`Looper::damage`]
//! says something changed, and where a window came, went, moved or changed
//! places since; [`Looper::damage_over`] is for what is drawn over it.
//!
//! The picture is made by the same drawing calls in the same order as the
//! screen was, so the pixels are the same.

use super::*;
use justshell::layers::{self, Layer};

/// The backdrop is made only with this many times its size free: a computer
/// short of memory draws everything each time instead.
const SPARE: u64 = 8;

#[derive(Default)]
pub(super) struct Backdrop {
    /// None: not made yet, or no memory for it.
    picture: Option<Canvas>,
    /// What changed since it was painted.
    stale: Rect,
    /// What it was painted with.
    layers: Vec<Layer>,
    clock: bool,
    chips: Vec<(Rect, bool)>,
    preview: Option<Rect>,
    /// The window that moved in the user's hand.
    pub(super) held: Option<u32>,
}

impl Backdrop {
    pub(super) fn changed(&mut self, r: Rect) {
        self.stale = self.stale.union(&r);
    }

    /// Whether the picture has window `id`, at `at`, on it as it is now, with
    /// no other over it. `pending`: what changed and was not told yet.
    pub(super) fn shows(&self, id: u32, at: Rect, focused: bool, pending: Rect) -> bool {
        let window = Layer { id, area: wm::to_r(at), focused };
        let Some(i) = self.layers.iter().position(|w| *w == window) else { return false };
        self.picture.is_some()
            && !self.stale.overlaps(&at)
            && !pending.overlaps(&at)
            && !self.layers[i + 1..].iter().any(|w| wm::from_r(w.area).overlaps(&at))
    }

    /// The picture, lent out until [`give`](Self::give).
    pub(super) fn take(&mut self) -> Option<Canvas> {
        self.picture.take()
    }

    pub(super) fn give(&mut self, picture: Option<Canvas>) {
        self.picture = picture;
    }

    /// The picture, `w` x `h` units at `scale`, all of it out of date when it
    /// is new. False when there is no room for one.
    fn fit(&mut self, w: i32, h: i32, scale: i32) -> bool {
        if self.picture.as_ref().is_some_and(|p| (p.w, p.h, p.scale()) == (w, h, scale)) {
            return true;
        }
        self.picture = None;
        let bytes = (w as u64 * scale as u64) * (h as u64 * scale as u64) * 4;
        if crate::mem::frame::stats().0 >= bytes * SPARE {
            self.picture = Canvas::try_new_at(w, h, 0xFF00_0000, scale);
        }
        self.stale = Rect::new(0, 0, w, h);
        self.picture.is_some()
    }
}

impl Desktop {
    /// The window being dragged or resized, when it is over all the others:
    /// it is drawn over the backdrop, which then stays as it is.
    fn lifted(&self) -> Option<u32> {
        let Some(Drag::Move(id, ..) | Drag::Resize(id, ..)) = self.drag else { return None };
        let top = self.windows.iter().rev().find(|w| w.shown(self.space))?;
        (self.backdrop.held == Some(id) && top.id == id && !self.moving(id)).then_some(id)
    }

    /// Draws the desktop inside `r`, from the backdrop.
    pub(super) fn paint_kept(&mut self, c: &mut Canvas, r: Rect) {
        // Between two desktops, or all of them at once: every window moves.
        if self.overview.is_some() || self.sliding().is_some() {
            return self.paint_desktop(c, r);
        }
        let lifted = self.lifted();
        let mut b = core::mem::take(&mut self.backdrop);
        let mut picture = if b.fit(self.w, self.h, c.scale()) { b.picture.take() } else { None };
        if let Some(p) = &mut picture {
            let clock = self.clock_covered();
            let layers = self.layers(lifted);
            let preview = self.snap_preview.filter(|_| lifted.is_none());
            if let Some(area) = layers::changed(&b.layers, &layers) {
                b.changed(wm::from_r(area));
            }
            if clock != b.clock {
                b.changed(self.clock_zone());
            }
            // A window that touches a chip changes all of it.
            let chips = self.chips_look();
            for (r, _) in chips.iter().filter(|x| !b.chips.contains(x)).chain(b.chips.iter().filter(|x| !chips.contains(x))) {
                b.stale = b.stale.union(&r.grow(widgets::CHIP_ROOM));
            }
            if preview != b.preview {
                for z in [preview, b.preview].into_iter().flatten() {
                    b.changed(z.grow(4));
                }
            }
            b.stale = self.whole_programs(b.stale, r, lifted);
            let stale = b.stale.intersect(&p.bounds());
            if !stale.is_empty() {
                p.set_clip(stale);
                self.paint_under(p, stale, lifted);
                p.reset_clip();
            }
            (b.stale, b.layers, b.clock, b.preview, b.chips) = (Rect::EMPTY, layers, clock, preview, chips);
            c.blit(p, r.x, r.y, r);
        } else {
            self.paint_under(c, r, lifted);
        }
        b.picture = picture;
        self.backdrop = b;
        self.paint_over(c, r, lifted);
    }

    /// `stale`, with all of each program's window it touches. A program's
    /// frame counts as seen once any of its window is drawn, so a part alone
    /// would leave the rest of the picture on the frame before. A window with
    /// a new frame, in the part `r` being drawn, is out of date as well.
    fn whole_programs(&self, mut stale: Rect, r: Rect, lifted: Option<u32>) -> Rect {
        let at_rest = || self.windows.iter().filter(|w| self.at_rest(w, lifted));
        for w in at_rest().filter(|w| w.app.animating() && w.bounds().overlaps(&r)) {
            stale = stale.union(&w.bounds());
        }
        // A larger part may touch one more window.
        loop {
            let was = stale;
            for w in at_rest().filter(|w| w.app.ident() != 0 && w.bounds().overlaps(&was)) {
                stale = stale.union(&w.bounds());
            }
            if stale == was {
                return stale;
            }
        }
    }

    /// The windows at rest, bottom to top, as [`paint_under`](Self::paint_under)
    /// draws them.
    fn layers(&self, lifted: Option<u32>) -> Vec<Layer> {
        let focused = self.focused();
        let at_rest = self.windows.iter().filter(|w| self.at_rest(w, lifted));
        at_rest.map(|w| Layer { id: w.id, area: wm::to_r(w.bounds()), focused: Some(w.id) == focused }).collect()
    }

    fn at_rest(&self, w: &Window, lifted: Option<u32>) -> bool {
        w.shown(self.space) && Some(w.id) != lifted && !self.moving(w.id)
    }

    /// Draws what is at rest inside `r`: the wallpaper, the widgets and the
    /// windows, leaving out what is all under a window.
    pub(super) fn paint_under(&mut self, c: &mut Canvas, r: Rect, lifted: Option<u32>) {
        let drawn: Vec<usize> =
            (0..self.windows.len()).filter(|&i| self.at_rest(&self.windows[i], lifted) && r.overlaps(&self.windows[i].bounds())).collect();
        if !self.hidden(c, r, &drawn) {
            c.blit(&self.sharp, r.x, r.y, r);
            self.draw_desk(c, r);
            if self.clock_covered() && r.overlaps(&self.clock_zone()) {
                self.draw_clock(c);
            }
        }
        let focused = self.focused();
        for (k, &i) in drawn.iter().enumerate() {
            let part = r.intersect(&self.windows[i].bounds());
            let hidden = self.hidden(c, part, &drawn[k + 1..]);
            let id = self.windows[i].id;
            self.draw_preview(c, r, id);
            let w = &mut self.windows[i];
            if hidden {
                w.draw_hidden(c, &self.blur, Some(id) == focused, r);
            } else {
                w.draw(c, &self.blur, Some(id) == focused, r);
            }
        }
    }

    /// Whether one of the windows `above` covers all of `area`.
    fn hidden(&self, c: &Canvas, area: Rect, above: &[usize]) -> bool {
        above.iter().any(|&i| self.windows[i].hides(c, area))
    }

    /// Under window `id` while it is dragged: where it will go.
    fn draw_preview(&self, c: &mut Canvas, r: Rect, id: u32) {
        let Some(zone) = self.snap_preview.filter(|z| r.overlaps(&z.grow(4))) else { return };
        if !matches!(self.drag, Some(Drag::Move(d, ..)) if d == id) {
            return;
        }
        c.blit_round(&self.blur, zone, 22, ui::GLASS_LIGHT);
        // A dark edge over a light picture, a white one over a dark one.
        let edge = if ui::wants_ink(&self.blur, zone) { WALL_SNAP_INK } else { WALL_SNAP };
        c.stroke_round(zone, 22, 2, edge);
    }

    /// The window in the user's hand, over the others.
    pub(super) fn draw_lifted(&mut self, c: &mut Canvas, r: Rect, id: u32) {
        self.draw_preview(c, r, id);
        let focused = self.focused() == Some(id);
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id && r.overlaps(&w.bounds())) {
            w.draw(c, &self.blur, focused, r);
        }
    }
}
