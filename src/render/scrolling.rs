use std::time::{Duration, Instant};

use gpui::{Pixels, Point, ScrollHandle, Size, point, px};

use crate::tree::IdMap;

use super::Root;
use super::layout::unreported;

pub(super) struct SmoothScroll {
    from: Point<Pixels>,
    target: Point<Pixels>,
    last: Point<Pixels>,
    started: Option<Instant>,
}

const DURATION: Duration = Duration::from_millis(280);

fn clamp_offset(offset: Point<Pixels>, max: Size<Pixels>) -> Point<Pixels> {
    point(
        offset.x.clamp(-max.width, px(0.0)),
        offset.y.clamp(-max.height, px(0.0)),
    )
}

impl SmoothScroll {
    fn new(from: Point<Pixels>, target: Point<Pixels>) -> Self {
        Self {
            from,
            target,
            last: from,
            started: None,
        }
    }

    fn step(
        &mut self,
        now: Instant,
        current: Point<Pixels>,
        max: Size<Pixels>,
    ) -> Option<(Point<Pixels>, bool)> {
        // Wheel input or another native action has already moved the handle. A layout
        // change can also clamp it, which still lets the motion finish at the new limit.
        if current != clamp_offset(self.last, max) {
            return None;
        }
        let start = *self.started.get_or_insert(now);
        let progress =
            (now.saturating_duration_since(start).as_secs_f32() / DURATION.as_secs_f32()).min(1.0);
        let t = progress * progress * (3.0 - 2.0 * progress);
        let from = clamp_offset(self.from, max);
        let target = clamp_offset(self.target, max);
        self.last = from + (target - from) * t;
        Some((self.last, progress < 1.0 && from != target))
    }
}

pub(super) fn set_scroll(
    motions: &mut IdMap<SmoothScroll>,
    scrolls: &mut IdMap<(ScrollHandle, Point<Pixels>)>,
    id: u64,
    x: u32,
    y: u32,
    smooth: bool,
) {
    let (handle, _) = scrolls.entry(id).or_insert_with(unreported);
    // GPUI stores the content translation, which is negative for positive DOM offsets.
    let target = point(px(-(x as f32)), px(-(y as f32)));
    motions.remove(&id);
    if smooth {
        let from = handle.offset();
        if from != target {
            motions.insert(id, SmoothScroll::new(from, target));
        }
    } else {
        handle.set_offset(target);
    }
}

impl Root {
    pub(super) fn advance_scrolls(&mut self) {
        if self.smooth_scrolls.is_empty() {
            return;
        }
        let now = Instant::now();
        let scrolls = self.scrolls.borrow();
        let visible = &self.styles;
        self.smooth_scrolls.retain(|id, motion| {
            let Some((handle, _)) = scrolls.get(id) else {
                return false;
            };
            if !visible
                .get(id)
                .is_some_and(|style| style.disp != crate::css::props::Disp::None)
            {
                return false;
            }
            let Some((offset, running)) = motion.step(now, handle.offset(), handle.max_offset())
            else {
                return false;
            };
            handle.set_offset(offset);
            running
        });
        if !self.smooth_scrolls.is_empty() {
            self.animating.set(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn offset(y: f32) -> Point<Pixels> {
        point(px(0.0), px(-y))
    }

    #[test]
    fn motion_advances_and_stops_when_native_input_moves_the_handle() {
        let now = Instant::now();
        let max = size(px(0.0), px(500.0));
        let mut motion = SmoothScroll::new(offset(0.0), offset(400.0));
        assert_eq!(
            motion.step(now, offset(0.0), max),
            Some((offset(0.0), true))
        );
        assert_eq!(
            motion.step(now + DURATION / 2, offset(0.0), max),
            Some((offset(200.0), true))
        );
        assert_eq!(motion.step(now + DURATION, offset(175.0), max), None);
    }

    #[test]
    fn motion_finishes_at_the_updated_scroll_limit() {
        let now = Instant::now();
        let max = size(px(0.0), px(500.0));
        let mut motion = SmoothScroll::new(offset(0.0), offset(400.0));
        motion.step(now, offset(0.0), max);
        motion.step(now + DURATION / 2, offset(0.0), max);
        assert_eq!(
            motion.step(now + DURATION, offset(100.0), size(px(0.0), px(100.0))),
            Some((offset(100.0), false)),
        );
    }
}
