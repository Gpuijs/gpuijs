use lightningcss::properties::animation::AnimationFillMode as CssFillMode;
use lightningcss::values::easing::EasingFunction;
use lightningcss::values::time::Time;

use crate::transition::{Animation, Direction, Easing, Transition};

use super::Builder;

/// The `animation-*` longhands; the keyframes are resolved by the cascade.
#[derive(Default)]
pub(super) struct AnimationParts {
    pub(super) name: Option<String>,
    pub(super) duration: Option<f32>,
    pub(super) delay: Option<f32>,
    pub(super) easing: Option<Easing>,
    pub(super) iterations: Option<f32>,
    pub(super) direction: Option<Direction>,
    pub(super) fill_mode: Option<CssFillMode>,
    pub(super) paused: bool,
}

#[derive(Default)]
pub(super) struct TransitionParts {
    pub(super) properties: Option<Vec<String>>,
    pub(super) duration: Option<f32>,
    pub(super) delay: Option<f32>,
    pub(super) easing: Option<Easing>,
}

pub(super) fn seconds(t: &Time) -> f32 {
    match t {
        Time::Seconds(s) => *s,
        Time::Milliseconds(ms) => ms / 1000.0,
    }
}

pub(super) fn easing(f: &EasingFunction) -> Easing {
    match *f {
        EasingFunction::Linear => Easing::CubicBezier(0.0, 0.0, 1.0, 1.0),
        EasingFunction::Ease => Easing::CubicBezier(0.25, 0.1, 0.25, 1.0),
        EasingFunction::EaseIn => Easing::CubicBezier(0.42, 0.0, 1.0, 1.0),
        EasingFunction::EaseOut => Easing::CubicBezier(0.0, 0.0, 0.58, 1.0),
        EasingFunction::EaseInOut => Easing::CubicBezier(0.42, 0.0, 0.58, 1.0),
        EasingFunction::CubicBezier { x1, y1, x2, y2 } => Easing::CubicBezier(x1, y1, x2, y2),
        EasingFunction::Steps { count, .. } => Easing::Steps(count.max(1) as u32),
    }
}

impl Builder<'_> {
    /// The element's `@keyframes` animation, frames still to be filled in, if it names one.
    pub fn animation(&self) -> Option<Animation> {
        let a = &self.animation;
        let name = a.name.clone().filter(|_| !a.paused)?;
        let fill = a.fill_mode.unwrap_or(CssFillMode::None);
        Some(Animation {
            name,
            frames: Vec::new(),
            duration: a.duration.unwrap_or(0.0),
            delay: a.delay.unwrap_or(0.0),
            easing: a
                .easing
                .unwrap_or(Easing::CubicBezier(0.25, 0.1, 0.25, 1.0)),
            iterations: a.iterations.unwrap_or(1.0),
            direction: a.direction.unwrap_or(Direction::Normal),
            fill_backwards: matches!(fill, CssFillMode::Backwards | CssFillMode::Both),
            fill_forwards: matches!(fill, CssFillMode::Forwards | CssFillMode::Both),
        })
    }

    /// The element's transition, if it animates anything.
    pub fn transition(&self) -> Option<Transition> {
        let t = &self.transition;
        let duration = t.duration.unwrap_or(0.0);
        (duration > 0.0).then(|| Transition {
            properties: t.properties.clone().unwrap_or_else(|| vec!["all".into()]),
            duration,
            delay: t.delay.unwrap_or(0.0),
            easing: t
                .easing
                .unwrap_or(Easing::CubicBezier(0.25, 0.1, 0.25, 1.0)),
        })
    }
}
