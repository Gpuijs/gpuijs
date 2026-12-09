//! Overlay scrollbars for scroll containers, painted by the host.
//!
//! gpui never paints a thumb or track in the div path: `Style::scrollbar_width` only reserves
//! layout gutter space through Taffy. So the renderer adds this module's canvas as a scroll
//! container's last child (painted after its content) and draws the thumb as a plain quad.
//!
//! The canvas is prepainted under the container's scroll offset, like every child, so its
//! bounds arrive shifted by that offset. `bars` takes the container-frame bounds (the caller
//! subtracts the container's own offset, keeping ancestors') and the thumb never moves with
//! the content. Painting is purely visual: the canvas has no hitbox, so presses and wheel
//! scrolling behave exactly as before, and `scrollbar-width: none` only skips the canvas.
//!
//! Chrome fades overlay scrollbars out after about a second idle. That needs a clock, and the
//! host's only frame clock is the `animating` request-animation-frame loop, which rebuilds the
//! whole tree every frame it runs. Keeping that loop alive after every scroll pause (and
//! hiding the affordance in screenshot captures) costs more than it saves here, so thumbs are
//! always visible while the content overflows: thin, translucent, and on top of the content's
//! edge, which is how overlay scrollbars are meant to sit.

use gpui::{Bounds, Corners, Hsla, Pixels, Window, fill, point, px, size};

use crate::css::props::ScrollbarWidth;

/// The thumb color when `scrollbar-color` sets none: a neutral gray translucent enough to
/// read on light and dark content alike.
pub const DEFAULT_THUMB: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.5,
    a: 0.55,
};

/// How far the thumb sits in from the container's edge, so it doesn't hug the border.
const EDGE_INSET: f32 = 2.0;
/// The shortest thumb, in px, however much content there is to scroll.
const MIN_THUMB: f32 = 24.0;

/// The thumb's thickness for a `scrollbar-width` value: `thin` is a slim overlay thumb,
/// `auto` (the initial value) a classic-width one, still painted as an overlay.
pub fn thickness(width: ScrollbarWidth) -> f32 {
    match width {
        ScrollbarWidth::Thin => 6.0,
        _ => 10.0,
    }
}

/// Where a thumb sits along its track: `(position, length)` in px from the track's start, or
/// `None` when there is nothing to scroll. `visible` is the scrollport's size along the axis,
/// `max_offset` how far it can scroll, `offset` how far it has scrolled (all px, `offset`
/// clamped into range).
pub fn thumb(track: f32, visible: f32, max_offset: f32, offset: f32) -> Option<(f32, f32)> {
    if !(track > 0.0 && visible > 0.0 && max_offset > 0.0) {
        return None;
    }
    let len = (track * visible / (visible + max_offset))
        .max(MIN_THUMB.min(track))
        .min(track);
    let offset = if offset.is_finite() {
        offset.clamp(0.0, max_offset)
    } else {
        0.0
    };
    Some((offset / max_offset * (track - len), len))
}

/// One painted piece: its bounds, color, and corner radius in px.
pub type Bar = (Bounds<Pixels>, Hsla, f32);

/// The bars to paint for a container whose padding box, in its own (unscrolled) frame, starts
/// at `origin` with `frame` size. `view` is the border-box size the scroll range is measured
/// against, `scroll` which axes overflow-scroll, and `offset` the scroll position per axis
/// (positive down/right). A track bar comes first on each axis it has a color for, then the
/// thumb; with both axes scrolling each track stops short of the other axis's thumb.
#[allow(clippy::too_many_arguments)]
pub fn bars(
    origin: (f32, f32),
    frame: (f32, f32),
    view: (f32, f32),
    max_offset: (f32, f32),
    offset: (f32, f32),
    scroll: (bool, bool),
    thickness: f32,
    thumb_color: Hsla,
    track_color: Option<Hsla>,
) -> Vec<Bar> {
    let (w, h) = frame;
    let t = thickness.min(w).min(h).max(0.0);
    let vertical = scroll.1 && thumb(h, view.1, max_offset.1, offset.1).is_some();
    let horizontal = scroll.0 && thumb(w, view.0, max_offset.0, offset.0).is_some();
    let corner = if vertical && horizontal { t + EDGE_INSET } else { 0.0 };
    let mut painted = Vec::new();
    let bar = |x: f32, y: f32, bw: f32, bh: f32, color: Hsla, radius: f32, painted: &mut Vec<Bar>| {
        if bw > 0.0 && bh > 0.0 {
            painted.push((
                Bounds::new(point(px(origin.0 + x), px(origin.1 + y)), size(px(bw), px(bh))),
                color,
                radius,
            ));
        }
    };
    if vertical {
        let (pos, len) = thumb(h - corner, view.1, max_offset.1, offset.1).unwrap();
        let x = w - EDGE_INSET - t;
        if let Some(track) = track_color {
            bar(x, 0.0, t, h - corner, track, 0.0, &mut painted);
        }
        bar(x, pos, t, len, thumb_color, t / 2.0, &mut painted);
    }
    if horizontal {
        let (pos, len) = thumb(w - corner, view.0, max_offset.0, offset.0).unwrap();
        let y = h - EDGE_INSET - t;
        if let Some(track) = track_color {
            bar(0.0, y, w - corner, t, track, 0.0, &mut painted);
        }
        bar(pos, y, len, t, thumb_color, t / 2.0, &mut painted);
    }
    painted
}

/// Paints `bars` (see `bars`) as filled, rounded quads.
pub fn paint(bars: &[Bar], window: &mut Window) {
    for &(bounds, color, radius) in bars {
        let quad = fill(bounds, color);
        window.paint_quad(if radius > 0.0 {
            quad.corner_radii(Corners::all(px(radius)))
        } else {
            quad
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_overflow_no_thumb() {
        assert_eq!(thumb(200.0, 200.0, 0.0, 0.0), None);
        assert_eq!(thumb(0.0, 200.0, 100.0, 0.0), None);
        assert_eq!(thumb(200.0, 0.0, 100.0, 0.0), None);
        assert_eq!(thumb(200.0, 200.0, -5.0, 0.0), None);
    }

    #[test]
    fn thumb_size_and_position_are_proportional() {
        // Half the content visible: thumb half the track, at the ends at both extremes.
        assert_eq!(thumb(200.0, 200.0, 200.0, 0.0), Some((0.0, 100.0)));
        assert_eq!(thumb(200.0, 200.0, 200.0, 100.0), Some((50.0, 100.0)));
        assert_eq!(thumb(200.0, 200.0, 200.0, 200.0), Some((100.0, 100.0)));
        // A quarter visible of a longer scroll.
        assert_eq!(thumb(400.0, 100.0, 300.0, 300.0), Some((300.0, 100.0)));
    }

    #[test]
    fn thumb_is_clamped() {
        // Tons of content: the raw thumb would be under 2px; the minimum keeps it grabbable.
        // (200 * 10 / 10010 = 0.19…, clamped to MIN_THUMB.)
        assert_eq!(thumb(200.0, 10.0, 10_000.0, 0.0), Some((0.0, MIN_THUMB)));
        // A track shorter than the minimum gets a full-track thumb.
        assert_eq!(thumb(16.0, 8.0, 800.0, 800.0), Some((0.0, 16.0)));
        // Offsets past either end clamp to the ends.
        assert_eq!(thumb(200.0, 200.0, 200.0, 999.0), Some((100.0, 100.0)));
        assert_eq!(thumb(200.0, 200.0, 200.0, -50.0), Some((0.0, 100.0)));
        assert_eq!(thumb(200.0, 200.0, 200.0, f32::NAN), Some((0.0, 100.0)));
    }

    fn rects(list: &[Bar]) -> Vec<(f32, f32, f32, f32, f32)> {
        list.iter()
            .map(|(b, _, r)| {
                (
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                    *r,
                )
            })
            .collect()
    }

    #[test]
    fn bars_sit_on_the_end_edges() {
        // Vertical only: right edge, inset 2px, 6px thick, half the 200px track at scroll 0.
        let list = bars((10.0, 20.0), (100.0, 200.0), (100.0, 200.0), (0.0, 200.0), (0.0, 0.0), (true, true), 6.0, DEFAULT_THUMB, None);
        assert_eq!(rects(&list), vec![(102.0, 20.0, 6.0, 100.0, 3.0)]);
        // Scrolled to the bottom, the thumb ends flush with the track end.
        let list = bars((10.0, 20.0), (100.0, 200.0), (100.0, 200.0), (0.0, 200.0), (0.0, 200.0), (true, true), 6.0, DEFAULT_THUMB, None);
        assert_eq!(rects(&list), vec![(102.0, 120.0, 6.0, 100.0, 3.0)]);
        // Horizontal only: bottom edge.
        let list = bars((0.0, 0.0), (200.0, 100.0), (200.0, 100.0), (200.0, 0.0), (100.0, 0.0), (true, true), 6.0, DEFAULT_THUMB, None);
        assert_eq!(rects(&list), vec![(50.0, 92.0, 100.0, 6.0, 3.0)]);
        // An axis that doesn't scroll paints nothing, overflowing or not.
        let list = bars((0.0, 0.0), (200.0, 100.0), (200.0, 100.0), (200.0, 200.0), (0.0, 0.0), (false, true), 6.0, DEFAULT_THUMB, None);
        assert!(rects(&list).iter().all(|&(_, _, w, _, _)| w == 6.0));
    }

    #[test]
    fn bars_shorten_at_the_corner_and_paint_tracks_only_when_colored() {
        let track = Hsla { h: 0.0, s: 0.0, l: 0.9, a: 1.0 };
        // Both axes: each track stops 8px (6 thumb + 2 inset) short of the corner.
        let list = bars((0.0, 0.0), (200.0, 200.0), (200.0, 200.0), (200.0, 200.0), (0.0, 0.0), (true, true), 6.0, DEFAULT_THUMB, Some(track));
        assert_eq!(
            rects(&list),
            vec![
                (192.0, 0.0, 6.0, 192.0, 0.0),   // vertical track
                (192.0, 0.0, 6.0, 96.0, 3.0),    // vertical thumb: half of 192
                (0.0, 192.0, 192.0, 6.0, 0.0),   // horizontal track
                (0.0, 192.0, 96.0, 6.0, 3.0),    // horizontal thumb
            ]
        );
        assert_eq!(list[0].1, track);
        assert_eq!(list[1].1, DEFAULT_THUMB);
        // No track color: thumbs only.
        let list = bars((0.0, 0.0), (200.0, 200.0), (200.0, 200.0), (200.0, 200.0), (0.0, 0.0), (true, true), 6.0, DEFAULT_THUMB, None);
        assert_eq!(rects(&list).len(), 2);
    }

    #[test]
    fn thickness_follows_scrollbar_width() {
        assert_eq!(thickness(ScrollbarWidth::Thin), 6.0);
        assert_eq!(thickness(ScrollbarWidth::Auto), 10.0);
    }
}
