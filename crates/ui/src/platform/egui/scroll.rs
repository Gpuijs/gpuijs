//! Scrolling: what a scroller showed last frame is moved on the GPU, and only what the move doesn't
//! give is drawn. A scroller's offset is a hint: every primitive is matched to the last frame's, so
//! a wrong one draws more, never something wrong.

use super::damage::{Drawn, bytes_of, hash_words};
use crate::{
    Bounds, ContentMask, Corners, DevicePixels, Point, Quad, ScaledPixels, Scene, Size,
    TransformationMatrix, point, size,
};
use std::mem::offset_of;

/// A rectangle by its edges, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl From<&Bounds<ScaledPixels>> for Rect {
    fn from(b: &Bounds<ScaledPixels>) -> Self {
        let (x0, y0) = (b.origin.x.0, b.origin.y.0);
        Rect {
            x0,
            y0,
            x1: x0 + b.size.width.0,
            y1: y0 + b.size.height.0,
        }
    }
}

impl Rect {
    fn empty(&self) -> bool {
        !(self.x1 > self.x0 && self.y1 > self.y0)
    }

    fn area(&self) -> f32 {
        if self.empty() {
            0.
        } else {
            (self.x1 - self.x0) * (self.y1 - self.y0)
        }
    }

    fn cut(&self, o: &Rect) -> Rect {
        Rect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }

    fn around(&self, o: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    fn moved(&self, dx: f32, dy: f32) -> Rect {
        Rect {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }

    fn grown(&self, by: f32) -> Rect {
        Rect {
            x0: self.x0 - by,
            y0: self.y0 - by,
            x1: self.x1 + by,
            y1: self.y1 + by,
        }
    }

    /// What of this is outside `o`, as one rectangle (all of it where that isn't one).
    fn outside(&self, o: &Rect) -> Rect {
        let c = self.cut(o);
        if self.empty() || c.empty() {
            return *self;
        }
        let mut r = *self;
        if c.x0 <= r.x0 && c.x1 >= r.x1 {
            match (c.y0 <= r.y0, c.y1 >= r.y1) {
                (true, true) => r.x1 = r.x0,
                (true, false) => r.y0 = c.y1,
                (false, true) => r.y1 = c.y0,
                _ => {}
            }
        } else if c.y0 <= r.y0 && c.y1 >= r.y1 {
            match (c.x0 <= r.x0, c.x1 >= r.x1) {
                (true, false) => r.x0 = c.x1,
                (false, true) => r.x1 = c.x0,
                _ => {}
            }
        }
        r
    }

    /// The largest part of this beside `o`.
    fn beside(&self, o: &Rect) -> Rect {
        if self.cut(o).empty() {
            return *self;
        }
        [
            Rect {
                x1: self.x1.min(o.x0),
                ..*self
            },
            Rect {
                x0: self.x0.max(o.x1),
                ..*self
            },
            Rect {
                y1: self.y1.min(o.y0),
                ..*self
            },
            Rect {
                y0: self.y0.max(o.y1),
                ..*self
            },
        ]
        .into_iter()
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .unwrap_or(*self)
    }
}

/// A primitive as a scroll compares it: what it draws apart from where, where, and when.
pub(super) struct Mark {
    look: u64,
    bounds: Bounds<ScaledPixels>,
    mask: ContentMask<ScaledPixels>,
    /// What it paints.
    area: Rect,
    /// Where it paints one color.
    solid: Option<Rect>,
    drawn: Drawn,
    /// Drawn elsewhere, it looks the same (`look` tells it from all others if not).
    movable: bool,
}

impl Mark {
    /// Where it is, exactly.
    fn here(&self) -> u64 {
        hash_words(
            hash_words(self.look, bytes_of(&self.bounds)),
            bytes_of(&self.mask),
        )
    }

    /// What it was before moving by `d` inside the scroller `clip`: the edges of its clip that are
    /// the scroller's stay. Positions are rounded: moved ones differ by floats' precision.
    fn before(&self, d: (f32, f32), clip: &Rect) -> u64 {
        let m = Rect::from(&self.mask.bounds);
        let edge = |v: f32, clip: f32, d: f32| if v == clip { v } else { v - d };
        let mask = [
            edge(m.x0, clip.x0, d.0),
            edge(m.y0, clip.y0, d.1),
            edge(m.x1, clip.x1, d.0),
            edge(m.y1, clip.y1, d.1),
        ];
        let look = hash_words(self.look, bytes_of(&self.mask.corner_radii));
        hash_words(self.moved(look, d), bytes_of(&mask.map(close)))
    }

    /// The same however much its clip shows of it along `way`, the way content moves.
    fn before_cut(&self, d: (f32, f32), way: (f32, f32)) -> u64 {
        let m = Rect::from(&self.mask.bounds);
        let x = if way.0 == 0. { [m.x0, m.x1] } else { [0.; 2] };
        let y = if way.1 == 0. { [m.y0, m.y1] } else { [0.; 2] };
        let look = hash_words(self.look, bytes_of(&x.map(close)));
        self.moved(hash_words(look, bytes_of(&y.map(close))), d)
    }

    fn moved(&self, look: u64, d: (f32, f32)) -> u64 {
        let b = Rect::from(&self.bounds).moved(-d.0, -d.1);
        hash_words(look, bytes_of(&[b.x0, b.y0, b.x1, b.y1].map(close)))
    }

    /// Where its clip's rounded corners may cut it.
    fn corners(&self) -> [Rect; 4] {
        let (m, r) = (Rect::from(&self.mask.bounds), &self.mask.corner_radii);
        let at = |right: bool, bottom: bool, r: f32| {
            let (x0, y0) = (
                if right { m.x1 - r } else { m.x0 },
                if bottom { m.y1 - r } else { m.y0 },
            );
            let corner = Rect {
                x0,
                y0,
                x1: x0 + r,
                y1: y0 + r,
            };
            corner.cut(&self.area)
        };
        [
            at(false, false, r.top_left.0),
            at(true, false, r.top_right.0),
            at(false, true, r.bottom_left.0),
            at(true, true, r.bottom_right.0),
        ]
    }
}

/// A coordinate, without floats' last bits.
fn close(v: f32) -> i32 {
    (v * 32.).round() as i32
}

/// A scroller, how far its content is offset, in device pixels.
pub(crate) type Scroller = (u64, Bounds<ScaledPixels>, Point<ScaledPixels>);

/// The primitives of `scene`; `None` where a scroll can't be followed: with groups and blurs.
pub(super) fn marks(scene: &Scene) -> Option<Vec<Mark>> {
    if scene.group_count() > 0 || !scene.backdrops.is_empty() || scene.scrollers.is_empty() {
        return None;
    }
    let mut list: Vec<Mark> = Vec::with_capacity(scene.len());
    let mut add = |look: u64,
                   bounds: &Bounds<ScaledPixels>,
                   mask: &ContentMask<ScaledPixels>,
                   reach: Rect,
                   solid: Option<Rect>,
                   drawn: Drawn,
                   movable: bool| {
        let area = reach.cut(&Rect::from(&mask.bounds));
        if !area.empty() {
            list.push(Mark {
                look,
                bounds: *bounds,
                mask: mask.clone(),
                area,
                solid,
                drawn,
                movable,
            });
        }
    };
    for s in &scene.shadows {
        let b = bytes_of(s);
        let mut look = hash_words(0, &b[4..offset_of!(crate::Shadow, bounds)]);
        look = hash_words(look, bytes_of(&s.corner_radii));
        look = hash_words(look, bytes_of(&s.color));
        look = hash_words(look, bytes_of(&s.inset));
        look = hash_words(look, bytes_of(&s.clip_radii));
        let (o, c) = (Rect::from(&s.bounds), Rect::from(&s.clip_bounds));
        let clip =
            [c.x0 - o.x0, c.y0 - o.y0, c.x1 - o.x0, c.y1 - o.y0].map(|v| (v * 32.).round() as i32);
        look = hash_words(look, bytes_of(&clip));
        let reach = o.grown(s.blur_radius.0 * 3. + 1.).around(&c);
        add(
            look,
            &s.bounds,
            &s.content_mask,
            reach,
            None,
            (s.order, 0),
            true,
        );
    }
    for q in &scene.quads {
        let b = bytes_of(q);
        let look = hash_words(1, &b[4..offset_of!(Quad, bounds)]);
        let look = hash_words(look, &b[offset_of!(Quad, background)..]);
        let solid = (q.background.tag == crate::color::BackgroundTag::Solid).then(|| {
            let (r, w, m) = (
                &q.corner_radii,
                &q.border_widths,
                &q.content_mask.corner_radii,
            );
            let most = |c: &Corners<ScaledPixels>| {
                c.top_left
                    .0
                    .max(c.top_right.0)
                    .max(c.bottom_left.0)
                    .max(c.bottom_right.0)
            };
            let edge = most(r)
                .max(w.top.0)
                .max(w.bottom.0)
                .max(w.left.0)
                .max(w.right.0);
            // (An edge between device pixels is antialiased.)
            let whole = |b: Rect| Rect {
                x0: b.x0.ceil(),
                y0: b.y0.ceil(),
                x1: b.x1.floor(),
                y1: b.y1.floor(),
            };
            whole(Rect::from(&q.bounds).grown(-edge))
                .cut(&whole(Rect::from(&q.content_mask.bounds).grown(-most(m))))
        });
        add(
            look,
            &q.bounds,
            &q.content_mask,
            Rect::from(&q.bounds),
            solid,
            (q.order, 1),
            true,
        );
    }
    for u in &scene.underlines {
        let look = hash_words(3, bytes_of(&u.color));
        let look = hash_words(hash_words(look, bytes_of(&u.thickness)), bytes_of(&u.wavy));
        let reach = Rect::from(&u.bounds).grown(u.thickness.0 + 1.);
        add(
            look,
            &u.bounds,
            &u.content_mask,
            reach,
            None,
            (u.order, 3),
            true,
        );
    }
    for g in &scene.monochrome_sprites {
        let look = hash_words(hash_words(4, bytes_of(&g.color)), bytes_of(&g.tile));
        let look = hash_words(look, bytes_of(&g.transformation));
        let still = g.transformation == TransformationMatrix::unit();
        let reach = Rect::from(if still {
            &g.bounds
        } else {
            &g.content_mask.bounds
        });
        add(
            look,
            &g.bounds,
            &g.content_mask,
            reach,
            None,
            (g.order, 4),
            still,
        );
    }
    for i in &scene.polychrome_sprites {
        let look = hash_words(5, &[i.grayscale as u8, 0, 0, 0]);
        let look = hash_words(
            hash_words(look, bytes_of(&i.opacity)),
            bytes_of(&i.corner_radii),
        );
        let look = hash_words(look, bytes_of(&i.tile));
        add(
            look,
            &i.bounds,
            &i.content_mask,
            Rect::from(&i.bounds),
            None,
            (i.order, 5),
            true,
        );
    }
    // shortcut: a path scrolled is drawn again (its vertices are where it is).
    for p in &scene.paths {
        let mut look = hash_words(2, bytes_of(&p.color));
        for v in &p.vertices {
            look = hash_words(look, bytes_of(v));
        }
        add(
            look,
            &p.bounds,
            &p.content_mask,
            Rect::from(&p.bounds),
            None,
            (p.order, 2),
            false,
        );
    }
    // A video's picture is new every frame.
    for s in &scene.surfaces {
        add(
            super::damage::never_same(),
            &s.bounds,
            &s.content_mask,
            Rect::from(&s.bounds),
            None,
            (s.order, 6),
            false,
        );
    }
    Some(list)
}

/// Pairs the entries of `a` and `b` (a key, when drawn, an index) of the same key, in draw order.
fn pair(
    mut a: Vec<(u64, Drawn, usize)>,
    mut b: Vec<(u64, Drawn, usize)>,
    mut found: impl FnMut(usize, usize),
) {
    a.sort_unstable();
    b.sort_unstable();
    let (mut i, mut j) = (0, 0);
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        match x.0.cmp(&y.0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                found(x.2, y.2);
                (i, j) = (i + 1, j + 1);
            }
        }
    }
}

/// Pixels to move: those of `area`, by `by`, that stay in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shift {
    pub area: Bounds<DevicePixels>,
    pub by: Point<DevicePixels>,
}

/// How a frame showing `now` is drawn over one that showed `last`, when one scroller scrolled
/// between them: the pixels to move, and then the areas to draw. `None` if that isn't worth it.
pub(super) fn scrolled(
    last: (&[Scroller], &[Mark]),
    now: (&[Scroller], &[Mark]),
    viewport: Size<DevicePixels>,
) -> Option<(Shift, Vec<Bounds<DevicePixels>>)> {
    let window = Rect {
        x0: 0.,
        y0: 0.,
        x1: viewport.width.0 as f32,
        y1: viewport.height.0 as f32,
    };
    // The largest scroller that scrolled, by whole device pixels.
    let (clip, d) = now
        .0
        .iter()
        .filter_map(|(id, bounds, offset)| {
            let (_, _, before) = last.0.iter().find(|s| s.0 == *id)?;
            let d = (
                (offset.x.0 - before.x.0).round(),
                (offset.y.0 - before.y.0).round(),
            );
            (d != (0., 0.)).then(|| (Rect::from(bounds).cut(&window), d))
        })
        .max_by(|a, b| a.0.area().total_cmp(&b.0.area()))?;
    let (last, now) = (last.1, now.1);
    let mut from: Vec<Option<(usize, bool)>> = vec![None; now.len()];
    let mut used = vec![false; last.len()];
    let inside = |m: &Mark| m.movable && !m.area.cut(&clip).empty();
    // First those its clip shows as before, then the others.
    for cut in [false, true] {
        let key = |m: &Mark, by| {
            if cut {
                m.before_cut(by, d)
            } else {
                m.before(by, &clip)
            }
        };
        let (mut a, mut b) = (Vec::new(), Vec::new());
        a.extend(
            last.iter()
                .enumerate()
                .filter(|(i, m)| !used[*i] && inside(m))
                .map(|(i, m)| (key(m, (0., 0.)), m.drawn, i)),
        );
        b.extend(
            now.iter()
                .enumerate()
                .filter(|(j, m)| from[*j].is_none() && inside(m))
                .map(|(j, m)| (key(m, d), m.drawn, j)),
        );
        pair(a, b, |i, j| {
            used[i] = true;
            from[j] = Some((i, true));
        });
    }
    let (mut still_last, mut still_now) = (Vec::new(), Vec::new());
    still_last.extend(
        last.iter()
            .enumerate()
            .filter(|(i, _)| !used[*i])
            .map(|(i, m)| (m.here(), m.drawn, i)),
    );
    still_now.extend(
        now.iter()
            .enumerate()
            .filter(|(j, _)| from[*j].is_none())
            .map(|(j, m)| (m.here(), m.drawn, j)),
    );
    pair(still_last, still_now, |i, j| {
        used[i] = true;
        from[j] = Some((i, false));
    });

    // What stays in place mustn't move: the area leaves it out, or is where it is one color.
    let mut area = Rect {
        x0: clip.x0.ceil(),
        y0: clip.y0.ceil(),
        x1: clip.x1.floor(),
        y1: clip.y1.floor(),
    };
    for (m, from) in now.iter().zip(&from) {
        if matches!(from, Some((_, false))) && !m.area.cut(&area).empty() {
            let a = Rect {
                x0: m.area.x0.floor(),
                y0: m.area.y0.floor(),
                x1: m.area.x1.ceil(),
                y1: m.area.y1.ceil(),
            };
            let beside = area.beside(&a);
            area = match m.solid.map(|s| s.cut(&area)) {
                Some(on) if on.area() > beside.area() => on,
                _ => beside,
            };
        }
    }
    let shown = area.moved(d.0, d.1).cut(&area);
    if shown.area() < window.area() * 0.2 {
        return None;
    }

    let mut damage = Areas::default();
    let mut add = |r: Rect| damage.add(r);
    // Uncovered by the move.
    add(area.outside(&shown));
    for (m, from) in now.iter().zip(&from) {
        match from {
            Some((i, true)) => {
                let last = &last[*i];
                // (The page's background, its color where it is and was, needs no drawing.)
                let same = m.solid.zip(last.solid).map(|(a, b)| a.cut(&b));
                for r in [m.area.outside(&area), last.area.outside(&area)] {
                    if !same.is_some_and(|s| s.around(&r) == s) {
                        add(r);
                    }
                }
                let (corners, were) = (m.corners(), last.corners());
                for (r, was) in corners.iter().zip(were.map(|r| r.moved(d.0, d.1))) {
                    if [r.x0, r.y0, r.x1, r.y1].map(close)
                        != [was.x0, was.y0, was.x1, was.y1].map(close)
                    {
                        for r in [*r, was] {
                            if !r.empty() {
                                add(r.cut(&shown));
                            }
                        }
                    }
                }
                // Its clip shows more or less of it. (Not by floats' precision.)
                let was = last.area.moved(d.0, d.1);
                for r in [m.area.outside(&was), was.outside(&m.area)] {
                    let r = r.cut(&shown);
                    if r.x1 - r.x0 > 1. / 16. && r.y1 - r.y0 > 1. / 16. {
                        add(r);
                    }
                }
            }
            Some((_, false)) => {}
            None => add(m.area),
        }
    }
    for (m, _) in last.iter().zip(&used).filter(|(_, used)| !**used) {
        add(m.area.outside(&area));
        add(m.area.cut(&area).moved(d.0, d.1).cut(&area));
    }
    // Drawn in another order than last frame, two that overlap look different (see `damage_since`).
    super::damage::reordered(
        now.iter()
            .zip(&from)
            .filter_map(|(m, from)| from.map(|(i, _)| (m.drawn, last[i].drawn, m.area.bounds()))),
        viewport,
        |b| add(Rect::from(&b)),
    );
    let px = |v: f32| DevicePixels(v as i32);
    let whole = |r: Rect| {
        let (x0, y0) = (r.x0.floor(), r.y0.floor());
        Bounds::new(
            point(px(x0), px(y0)),
            size(px(r.x1.ceil() - x0), px(r.y1.ceil() - y0)),
        )
    };
    // (A pixel more, for antialiasing.)
    let damage: Vec<Rect> = damage
        .0
        .iter()
        .map(|r| r.grown(1.).cut(&window))
        .filter(|r| !r.empty())
        .collect();
    // (Moving pixels is cheap, not free.)
    (damage.iter().map(Rect::area).sum::<f32>() < window.area() * 0.6).then(|| {
        let shift = Shift {
            area: whole(area),
            by: point(px(d.0), px(d.1)),
        };
        (shift, damage.into_iter().map(whole).collect())
    })
}

/// Areas to draw, a few rectangles: a header and the strip a scroll uncovers are apart.
#[derive(Default)]
struct Areas(Vec<Rect>);

impl Areas {
    fn add(&mut self, mut r: Rect) {
        if r.empty() || self.0.iter().any(|a| a.around(&r) == *a) {
            return;
        }
        loop {
            // What drawing `r` and another as one draws besides them.
            let extra = |a: &Rect| a.around(&r).area() - a.area() - r.area();
            let nearest =
                (0..self.0.len()).min_by(|&i, &j| extra(&self.0[i]).total_cmp(&extra(&self.0[j])));
            match nearest {
                Some(i) if self.0.len() >= 3 || extra(&self.0[i]) <= 0. => {
                    r = self.0.swap_remove(i).around(&r)
                }
                _ => break,
            }
        }
        self.0.push(r);
    }
}

impl Rect {
    fn bounds(&self) -> Bounds<ScaledPixels> {
        Bounds::new(
            point(ScaledPixels(self.x0), ScaledPixels(self.y0)),
            size(
                ScaledPixels(self.x1 - self.x0),
                ScaledPixels(self.y1 - self.y0),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Hsla;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Rect {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        }
        .bounds()
    }

    /// A 1000×1000 window of `quads`, its page scrolled `down`.
    fn frame(down: f32, quads: &[(Bounds<ScaledPixels>, Hsla)]) -> (Vec<Scroller>, Vec<Mark>) {
        let mut scene = Scene::default();
        let window = rect(0., 0., 1000., 1000.);
        scene
            .scrollers
            .push((0, window, point(ScaledPixels(0.), ScaledPixels(-down))));
        for (bounds, color) in [(window, crate::white())].iter().chain(quads) {
            scene.insert_primitive(Quad {
                bounds: *bounds,
                content_mask: ContentMask {
                    bounds: window,
                    ..Default::default()
                },
                background: (*color).into(),
                ..Default::default()
            });
        }
        scene.finish();
        let marks = marks(&scene).unwrap();
        (scene.scrollers, marks)
    }

    fn draw(
        a: &(Vec<Scroller>, Vec<Mark>),
        b: &(Vec<Scroller>, Vec<Mark>),
    ) -> Option<([i32; 4], i32, Vec<[i32; 4]>)> {
        let edges =
            |b: Bounds<DevicePixels>| [b.origin.x.0, b.origin.y.0, b.right().0, b.bottom().0];
        scrolled(
            (&a.0, &a.1),
            (&b.0, &b.1),
            size(DevicePixels(1000), DevicePixels(1000)),
        )
        .map(|(shift, damage)| {
            (
                edges(shift.area),
                shift.by.y.0,
                damage.into_iter().map(edges).collect(),
            )
        })
    }

    #[test]
    fn a_scroll_draws_what_it_uncovers() {
        let (red, blue) = (crate::red(), crate::blue());
        let a = frame(
            0.,
            &[
                (rect(300., 400., 50., 50.), red),
                (rect(300., 980., 50., 50.), red),
            ],
        );
        // The page's color is the same wherever it is; the strip at the bottom is new.
        let b = frame(
            100.,
            &[
                (rect(300., 300., 50., 50.), red),
                (rect(300., 880., 50., 50.), red),
            ],
        );
        assert_eq!(
            draw(&a, &b),
            Some(([0, 0, 1000, 1000], -100, vec![[0, 899, 1000, 1000]]))
        );
        // Back up: the strip at the top.
        assert_eq!(
            draw(&b, &a),
            Some(([0, 0, 1000, 1000], 100, vec![[0, 0, 1000, 101]]))
        );
        // Not scrolled: nothing to move.
        assert_eq!(draw(&a, &a), None);
        // A background as tall as the page moves with it, and shows the same.
        let side = (rect(0., 0., 200., 1000.), blue);
        let tall = |y: f32| (rect(0., y, 1000., 3000.), crate::green());
        let (c, d) = (
            frame(0., &[tall(0.), side]),
            frame(100., &[tall(-100.), side]),
        );
        assert_eq!(
            draw(&c, &d),
            Some(([200, 0, 1000, 1000], -100, vec![[199, 899, 1000, 1000]]))
        );
        // One its clip shows more of is drawn there, and at the clip's rounded corners.
        let cut = |y: f32, bottom: f32, round: f32| {
            let mut scene = Scene::default();
            scene.scrollers.push((
                0,
                rect(0., 0., 1000., 1000.),
                point(ScaledPixels(0.), ScaledPixels(y)),
            ));
            let r = ScaledPixels(round);
            scene.insert_primitive(Quad {
                bounds: rect(0., y, 1000., 3000.),
                content_mask: ContentMask {
                    bounds: rect(0., 0., 1000., bottom),
                    corner_radii: Corners {
                        bottom_left: r,
                        bottom_right: r,
                        ..Default::default()
                    },
                },
                background: crate::green().into(),
                ..Default::default()
            });
            scene.finish();
            let marks = marks(&scene).unwrap();
            (scene.scrollers, marks)
        };
        let bottom = |a: &_, b: &_| draw(a, b).map(|(.., damage)| damage);
        assert_eq!(
            bottom(&cut(100., 500., 0.), &cut(0., 500., 0.)),
            Some(vec![[0, 899, 1000, 1000], [0, 399, 1000, 501]])
        );
        assert_eq!(
            bottom(&cut(100., 500., 0.), &cut(0., 400., 20.)),
            Some(vec![
                [0, 899, 1000, 1000],
                [0, 379, 21, 401],
                [979, 379, 1000, 401]
            ])
        );
        // One that changed as it moved is drawn.
        let c = frame(
            100.,
            &[
                (rect(300., 300., 50., 50.), red),
                (rect(300., 880., 50., 50.), blue),
            ],
        );
        assert_eq!(
            draw(&a, &c),
            Some((
                [0, 0, 1000, 1000],
                -100,
                vec![[0, 899, 1000, 1000], [299, 879, 351, 931]]
            ))
        );
    }

    #[test]
    fn what_stays_in_place_is_not_moved() {
        let (red, blue) = (crate::red(), crate::blue());
        let side = (rect(0., 0., 200., 1000.), blue);
        let button = (rect(20., 20., 50., 50.), red);
        let a = frame(0., &[side, button, (rect(300., 400., 50., 50.), red)]);
        let b = frame(100., &[side, button, (rect(300., 300., 50., 50.), red)]);
        assert_eq!(
            draw(&a, &b),
            Some(([200, 0, 1000, 1000], -100, vec![[199, 899, 1000, 1000]]))
        );
    }
}
