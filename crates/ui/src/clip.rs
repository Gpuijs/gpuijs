//! gpuijs patch: clips as what scrolls inside them can be drawn again from. A thing's clip is cut
//! to the scroller around it, which loses what the scroller hides of it; `Kept` has the clip from
//! before that cut, so a thing drawn out of view, or half in it, can be moved into view as it is.

use crate::{
    Bounds, ContentMask, Pixels, Point, ScaledPixels,
    scene::{moved_clip_exact, moved_mask},
};
use std::rc::Rc;

/// The clips a thing is drawn in inside its innermost scroller.
#[derive(Debug, PartialEq)]
pub(crate) struct Kept {
    /// The scroller's layout place, and where it is itself.
    scroller: u64,
    around: Clip,
    /// Those clips, cut to each other but not to the scroller (and the same in the scene's
    /// pixels). None: there are none.
    own: Option<(ContentMask<Pixels>, Bounds<ScaledPixels>)>,
}

impl Kept {
    /// Whether any of `bounds` can show, wherever the scroller is.
    pub(crate) fn can_show(&self, bounds: &Bounds<Pixels>) -> bool {
        self.own
            .as_ref()
            .is_none_or(|(own, _)| own.bounds.intersects(bounds))
    }

    /// The part of `bounds` its own clips leave, wherever the scroller is.
    pub(crate) fn uncut(&self, bounds: &Bounds<ScaledPixels>) -> Bounds<ScaledPixels> {
        match &self.own {
            Some((_, own)) => bounds.intersect(own),
            None => *bounds,
        }
    }

    fn mask(&self) -> ContentMask<Pixels> {
        match &self.own {
            Some((own, _)) => own.intersect(&self.around.mask),
            None => self.around.mask.clone(),
        }
    }
}

/// Where in the window an element is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    /// All that shows of it.
    pub mask: ContentMask<Pixels>,
    pub(crate) kept: Option<Rc<Kept>>,
}

impl Clip {
    pub(crate) fn new(mask: ContentMask<Pixels>) -> Self {
        Clip { mask, kept: None }
    }

    /// This clip cut to `mask`, which `scroller` (its layout place) scrolls its content in.
    pub(crate) fn cut(&self, mask: ContentMask<Pixels>, scroller: Option<u64>, scale: f32) -> Self {
        let full = mask.intersect(&self.mask);
        let kept = self.kept.as_ref().map(|k| {
            let own = match &k.own {
                Some((own, _)) => mask.intersect(own),
                None => mask,
            };
            let scaled = own.bounds.scale(scale);
            Rc::new(Kept {
                scroller: k.scroller,
                around: k.around.clone(),
                own: Some((own, scaled)),
            })
        });
        let clip = Clip { mask: full, kept };
        let Some(scroller) = scroller else {
            return clip;
        };
        Clip {
            mask: clip.mask.clone(),
            kept: Some(Rc::new(Kept {
                scroller,
                around: clip,
                own: None,
            })),
        }
    }

    /// Whether `scroller` (its layout place) is around it.
    pub fn in_scroller(&self, scroller: u64) -> bool {
        is_kept(&self.kept, Some(scroller))
    }

    /// The scroller (its layout place) that scrolled by `offset` to make this clip `to`, if just
    /// that happened: all clips inside the scroller moved along, and it stayed.
    pub fn scrolled(&self, to: &Clip, offset: Point<Pixels>) -> Option<u64> {
        // Places added up in another order differ in their last bits.
        let near = |a: Pixels, b: Pixels| f32::from(a - b).abs() < 0.01;
        let (a, b) = (self.kept.as_ref()?, to.kept.as_ref()?);
        let moved = match (&a.own, &b.own) {
            (None, None) => true,
            (Some((a, _)), Some((b, _))) => {
                near(a.bounds.origin.x + offset.x, b.bounds.origin.x)
                    && near(a.bounds.origin.y + offset.y, b.bounds.origin.y)
                    && near(a.bounds.size.width, b.bounds.size.width)
                    && near(a.bounds.size.height, b.bounds.size.height)
                    && a.corner_radii == b.corner_radii
            }
            _ => false,
        };
        if a.scroller != b.scroller || !moved {
            None
        } else if a.around == b.around {
            Some(a.scroller)
        } else {
            a.around.scrolled(&b.around, offset)
        }
    }

    /// Where `scroller`, around this, is itself.
    fn around(&self, scroller: u64) -> Option<&Clip> {
        let k = self.kept.as_ref()?;
        match k.scroller == scroller {
            true => Some(&k.around),
            false => k.around.around(scroller),
        }
    }
}

/// What was drawn inside `from`, drawn again `offset` further, inside `to`.
pub struct ClipMove {
    pub offset: Point<Pixels>,
    from: Clip,
    to: Clip,
    /// See `Clip::scrolled`.
    scroller: Option<u64>,
}

impl ClipMove {
    pub fn new(offset: Point<Pixels>, from: Clip, to: Clip) -> Self {
        let scroller = from.scrolled(&to, offset);
        ClipMove {
            offset,
            from,
            to,
            scroller,
        }
    }

    /// A thing's clip after the move.
    pub fn clip(&self, clip: &Clip, scale: f32) -> Clip {
        self.kept(&clip.kept, scale).unwrap_or_else(|| {
            Clip::new(moved_mask(
                &clip.mask,
                self.offset,
                &self.from.mask,
                &self.to.mask,
            ))
        })
    }

    /// `clip`, for what has its clips `kept`. None if they aren't any more: it moved inside one
    /// that stayed.
    fn kept(&self, kept: &Option<Rc<Kept>>, scale: f32) -> Option<Clip> {
        let k = kept.as_ref()?;
        let around = if self.scroller == Some(k.scroller) {
            self.to.around(k.scroller)?.clone()
        } else if self.scroller.is_none()
            && self.from.kept.as_ref().map(|f| f.scroller) == Some(k.scroller)
        {
            return None;
        } else {
            self.clip(&k.around, scale)
        };
        let own = k.own.as_ref().map(|(own, scaled)| {
            let (mut own, mut scaled) = (own.clone(), *scaled);
            own.bounds.origin = own.bounds.origin + self.offset;
            scaled.origin = scaled.origin + self.offset.scale(scale);
            (own, scaled)
        });
        let kept = Kept {
            scroller: k.scroller,
            around,
            own,
        };
        Some(Clip {
            mask: kept.mask(),
            kept: Some(Rc::new(kept)),
        })
    }

    pub(crate) fn scale(&self, factor: f32) -> ScaledMove<'_> {
        ScaledMove {
            by: self,
            factor,
            offset: self.offset.scale(factor),
            from: self.from.mask.scale(factor),
            to: self.to.mask.scale(factor),
            last: None,
        }
    }
}

type ScaledClip = (ContentMask<ScaledPixels>, Rc<Kept>);

/// A `ClipMove` in the scene's pixels.
pub(crate) struct ScaledMove<'a> {
    by: &'a ClipMove,
    factor: f32,
    pub offset: Point<ScaledPixels>,
    from: ContentMask<ScaledPixels>,
    to: ContentMask<ScaledPixels>,
    /// The clip moved last, before and after: neighbours share theirs.
    last: Option<(Rc<Kept>, Option<ScaledClip>)>,
}

impl ScaledMove<'_> {
    /// The clip `mask`, with what of it was `kept`, after the move.
    pub fn clip(
        &mut self,
        mask: &ContentMask<ScaledPixels>,
        kept: &Option<Rc<Kept>>,
    ) -> (ContentMask<ScaledPixels>, Option<Rc<Kept>>) {
        if let Some(k) = kept {
            if !matches!(&self.last, Some((from, _)) if Rc::ptr_eq(from, k)) {
                let moved = self.by.kept(kept, self.factor);
                let moved = moved.and_then(|c| Some((c.mask.scale(self.factor), c.kept?)));
                self.last = Some((k.clone(), moved));
            }
            if let Some((_, Some((mask, kept)))) = &self.last {
                return (mask.clone(), Some(kept.clone()));
            }
        }
        (moved_mask(mask, self.offset, &self.from, &self.to), None)
    }
}

/// Whether a thing drawn inside `mask` can be drawn again `offset` further, when what is around it
/// was drawn inside `from`: `scroller` scrolled it, and it has its clips `kept`, or it was not cut
/// where moving uncovers it.
pub(crate) fn moves(
    mask: &ContentMask<ScaledPixels>,
    kept: &Option<Rc<Kept>>,
    from: &ContentMask<ScaledPixels>,
    offset: &Point<ScaledPixels>,
    scroller: Option<u64>,
) -> bool {
    is_kept(kept, scroller) || moved_clip_exact(mask, from, offset)
}

/// Whether `scroller` is around what has its clips `kept`.
pub(crate) fn is_kept(kept: &Option<Rc<Kept>>, scroller: Option<u64>) -> bool {
    let (Some(k), Some(scroller)) = (kept, scroller) else {
        return false;
    };
    k.scroller == scroller || k.around.in_scroller(scroller)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{point, px, size};

    fn mask(x: f32, y: f32, w: f32, h: f32) -> ContentMask<Pixels> {
        ContentMask {
            bounds: Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            ..Default::default()
        }
    }

    #[test]
    fn a_clip_scrolled_out_of_view_comes_back_whole() {
        let window = Clip::new(mask(0., 0., 400., 400.));
        let scroller = window.cut(mask(0., 100., 400., 200.), Some(1), 2.);
        // A cell with its own clip, hidden below, scrolled halfway in, then all the way.
        let cell = |y| scroller.cut(mask(10., y, 50., 20.), None, 2.);
        let (hidden, half, whole) = (cell(310.), cell(290.), cell(270.));
        assert!(hidden.mask.bounds.is_empty());
        let up = point(px(0.), px(-20.));
        // Found from what is around it, and from itself.
        let around = ClipMove::new(up, scroller.clone(), scroller.clone());
        assert_eq!(around.clip(&hidden, 2.), half);
        assert_eq!(around.clip(&half, 2.), whole);
        assert_eq!(
            ClipMove::new(up, half.clone(), whole.clone()).clip(&half, 2.),
            whole
        );
        let scaled = around.scale(2.).clip(&half.mask.scale(2.), &half.kept);
        assert_eq!(scaled, (whole.mask.scale(2.), whole.kept));
    }

    #[test]
    fn moving_inside_a_clip_that_stays_is_not_scrolling() {
        let scroller =
            Clip::new(mask(0., 0., 400., 400.)).cut(mask(0., 0., 400., 200.), Some(1), 1.);
        let card = scroller.cut(mask(0., 50., 100., 100.), None, 1.);
        let label = card.cut(mask(0., 140., 100., 20.), None, 1.);
        let m = ClipMove::new(point(px(0.), px(-20.)), card.clone(), card);
        // What the card cut of the label isn't known to come back.
        assert_eq!(m.clip(&label, 1.).kept, None);
    }

    #[test]
    fn an_inner_scrollers_clip_moves_with_the_outer_one() {
        let page = Clip::new(mask(0., 0., 400., 400.)).cut(mask(0., 0., 400., 400.), Some(1), 1.);
        let table = |y| page.cut(mask(0., y, 200., 100.), Some(2), 1.);
        let cell = |y| table(y).cut(mask(150., y + 10., 100., 20.), None, 1.);
        let m = ClipMove::new(point(px(0.), px(-50.)), page.clone(), page.clone());
        assert_eq!(m.clip(&cell(100.), 1.), cell(50.));
        // From hidden below the page, by the page, though the table is what scrolls it.
        let up = point(px(0.), px(-50.));
        let m = ClipMove::new(up, cell(420.), cell(370.));
        assert_eq!(m.scroller, Some(1));
        assert_eq!(m.clip(&cell(420.), 1.), cell(370.));
        // Scrolled by the table, the page's scroller stays out of it.
        let left = point(px(-20.), px(0.));
        let scrolled = table(100.).cut(mask(130., 110., 100., 20.), None, 1.);
        let m = ClipMove::new(left, cell(100.), scrolled.clone());
        assert_eq!(m.scroller, Some(2));
        assert_eq!(m.clip(&cell(100.), 1.), scrolled);
    }
}
