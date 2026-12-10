//! gpuijs patch: an opt-in breakdown of where each frame's time goes. With `GPUIJS_PROFILE` set,
//! each draw (build, layout, paint) and each present (handing the scene to the GPU) prints one
//! line to stderr. Metal also reports GPU execution time.

use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

/// Whether `GPUIJS_PROFILE` is set.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GPUIJS_PROFILE").is_some())
}

#[derive(Default)]
struct Spans {
    /// Exclusive time per span name since the last frame, in first-seen order.
    totals: Vec<(&'static str, Duration)>,
    /// Open spans: name, start, and time spent in spans nested inside.
    open: Vec<(&'static str, Instant, Duration)>,
}

thread_local! {
    static SPANS: RefCell<Spans> = RefCell::default();
}

/// Runs `f`, counting its time towards `name`, less what nested spans count. Re-entering an open
/// span counts towards the outer one.
pub fn time<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    let opened = enabled()
        && SPANS.with_borrow_mut(|s| {
            let fresh = s.open.iter().all(|(n, _, _)| *n != name);
            if fresh {
                s.open.push((name, Instant::now(), Duration::ZERO));
            }
            fresh
        });
    let result = f();
    if opened {
        SPANS.with_borrow_mut(|s| {
            let Some((name, start, nested)) = s.open.pop() else {
                return;
            };
            let elapsed = start.elapsed();
            if let Some(parent) = s.open.last_mut() {
                parent.2 += elapsed;
            }
            let own = elapsed.saturating_sub(nested);
            match s.totals.iter_mut().find(|(n, _)| *n == name) {
                Some(total) => total.1 += own,
                None => s.totals.push((name, own)),
            }
        });
    }
    result
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

/// Prints the spans since the last line for a `what` (draw or present) that took `total`: each
/// span's own time, then what no span covered. Spans named with a trailing `*` ran between
/// frames, outside `total`.
pub(crate) fn end_frame(what: &str, total: Duration) {
    if !enabled() {
        return;
    }
    let totals = SPANS.with_borrow_mut(|s| std::mem::take(&mut s.totals));
    let covered: Duration = totals
        .iter()
        .filter(|(name, _)| !name.ends_with('*'))
        .map(|(_, d)| *d)
        .sum();
    let parts: Vec<String> = totals
        .iter()
        .map(|(name, d)| format!("{name} {:.2}", ms(*d)))
        .collect();
    eprintln!(
        "[gpuijs profile] {what} {:.2} ms: {}, other {:.2}",
        ms(total),
        parts.join(", "),
        ms(total.saturating_sub(covered)),
    );
}

/// A GPU completion paired with a single submission. The renderer may signal it from a
/// platform callback or a worker waiting on a fence.
#[derive(Clone, Default)]
pub struct FrameCompletion(Arc<OnceLock<Completion>>);

#[derive(Clone, Copy)]
/// The outcome of tracking a submission on the GPU.
pub enum Completion {
    /// The host observed the GPU finishing the submitted commands at this time.
    Finished(Instant),
    /// This submission has no completion measurement.
    Unavailable,
}

impl FrameCompletion {
    /// Record completion at the point where the GPU's signal is observed.
    pub fn finish(&self) {
        let _ = self.0.set(Completion::Finished(Instant::now()));
    }

    /// Finish the measurement without a GPU timestamp.
    pub fn unavailable(&self) {
        let _ = self.0.set(Completion::Unavailable);
    }
}

#[derive(Clone)]
/// A draw sent to the native window's presentation backend.
pub struct Presentation {
    /// When the CPU started building this frame.
    pub draw_started: Instant,
    /// When the native renderer began presenting this frame.
    pub present_started: Instant,
    completion: FrameCompletion,
}

impl Presentation {
    /// The GPU result once the renderer has reported it.
    pub fn completion(&self) -> Option<Completion> {
        self.completion.0.get().copied()
    }
}

#[derive(Default)]
struct FrameRecords {
    draw_started: Option<Instant>,
    presentations: VecDeque<Presentation>,
    watches: Vec<(Instant, Weak<OnceCell<Presentation>>)>,
}

/// Retains the first matching submission even after it leaves the bounded history.
pub struct PresentationWatch(Rc<OnceCell<Presentation>>);

impl PresentationWatch {
    /// The first matching submitted frame, if any.
    pub fn get(&self) -> Option<&Presentation> {
        self.0.get()
    }
}

/// Opt-in presentation history for one native window. Offscreen draws and draws superseded
/// before presentation never add an entry.
#[derive(Clone, Default)]
pub struct FrameTimings(Rc<RefCell<FrameRecords>>);

impl FrameTimings {
    pub(crate) fn drawn(&self, started: Instant) {
        self.0.borrow_mut().draw_started = Some(started);
    }

    pub(crate) fn presenting(&self, present_started: Instant) -> Option<FrameCompletion> {
        let mut records = self.0.borrow_mut();
        let draw_started = records.draw_started.take()?;
        let completion = FrameCompletion::default();
        const KEPT: usize = 32;
        if records.presentations.len() == KEPT {
            records.presentations.pop_front();
        }
        let frame = Presentation {
            draw_started,
            present_started,
            completion: completion.clone(),
        };
        records.watches.retain(|(since, watch)| {
            let Some(watch) = watch.upgrade() else {
                return false;
            };
            if draw_started < *since {
                return true;
            }
            let _ = watch.set(frame.clone());
            false
        });
        records.presentations.push_back(frame);
        Some(completion)
    }

    /// The first presentation of a scene drawn after the input's last known change.
    pub fn presented_since(&self, since: Instant) -> Option<Presentation> {
        self.0
            .borrow()
            .presentations
            .iter()
            .find(|frame| frame.draw_started >= since)
            .cloned()
    }

    /// Watches for the first presentation of a draw started on or after `since`.
    pub fn watch_since(&self, since: Instant) -> PresentationWatch {
        if let Some(frame) = self.presented_since(since) {
            return PresentationWatch(Rc::new(OnceCell::from(frame)));
        }
        let watch = Rc::new(OnceCell::new());
        self.0
            .borrow_mut()
            .watches
            .push((since, Rc::downgrade(&watch)));
        PresentationWatch(watch)
    }
}

/// Prints how long the GPU took on a frame.
#[cfg(all(target_os = "macos", not(feature = "macos-blade")))]
pub(crate) fn gpu_frame(duration_secs: f64) {
    eprintln!("[gpuijs profile] gpu {:.2} ms", duration_secs * 1000.);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_history_tracks_real_draws_in_each_window() {
        let first = FrameTimings::default();
        let second = FrameTimings::default();
        let start = Instant::now();
        let next = start + Duration::from_millis(1);

        first.drawn(start);
        second.drawn(start);
        first.drawn(next);
        assert!(first.presented_since(start).is_none());

        let second_frame = second.presenting(next).unwrap();
        second_frame.finish();
        assert!(first.presented_since(start).is_none());
        assert!(matches!(
            second.presented_since(start).unwrap().completion(),
            Some(Completion::Finished(_))
        ));

        let first_frame = first.presenting(next).unwrap();
        let first_presented = first.presented_since(start).unwrap();
        assert_eq!(first_presented.draw_started, next);
        assert!(first_presented.completion().is_none());
        assert!(first.presenting(next).is_none());
        first_frame.finish();
        assert!(matches!(
            first_presented.completion(),
            Some(Completion::Finished(_))
        ));
    }

    #[test]
    fn watch_retains_first_submission_after_marker() {
        let timings = FrameTimings::default();
        let start = Instant::now();
        let ready = start + Duration::from_millis(1);
        let watch = timings.watch_since(ready);
        timings.drawn(start);
        timings.presenting(ready).unwrap();
        assert!(watch.get().is_none());

        timings.drawn(ready);
        assert!(watch.get().is_none());
        let completion = timings.presenting(ready).unwrap();
        for offset in 2..40 {
            let later = start + Duration::from_millis(offset);
            timings.drawn(later);
            timings.presenting(later).unwrap();
        }
        assert!(timings.presented_since(ready).unwrap().draw_started > ready);
        completion.unavailable();
        let kept = watch.get().unwrap();
        assert_eq!(kept.draw_started, ready);
        assert!(matches!(kept.completion(), Some(Completion::Unavailable)));
    }
}
