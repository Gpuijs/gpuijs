use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::profile::{Completion, FrameTimings};
use gpui::{App, WeakEntity, Window};
use serde_json::json;

use crate::bench;
use crate::bench::Reply;
use crate::tree::HTML;

use super::Root;

/// A benchmark driver's inputs on their way to the screen (see `bench`).
pub(super) struct BenchState {
    pub(super) _server: bench::BenchServer,
    pub(super) queries: HashMap<u64, Reply>,
    pub(super) injected: HashMap<u64, InputMeasurement>,
    /// When the last commit was applied.
    pub(super) last_commit: Option<Instant>,
    /// JS turns that explicitly released a forced-layout presentation hold.
    pub(super) layout_settlements: u64,
}

pub(super) struct InputMeasurement {
    started: Instant,
    timings: FrameTimings,
    reply: Reply,
}

impl BenchState {
    pub(super) fn input_handled(&self, sample: InputMeasurement, cx: &App) {
        let effects = self
            .last_commit
            .filter(|at| *at > sample.started)
            .unwrap_or(sample.started);
        cx.spawn(async move |cx| {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut frame = None;
            let completion = loop {
                if frame.is_none() {
                    frame = sample.timings.presented_since(effects);
                }
                if let Some(completion) = frame.as_ref().and_then(|frame| frame.completion()) {
                    break Some(completion);
                }
                if Instant::now() >= deadline {
                    break None;
                }
                cx.background_executor().timer(Duration::from_millis(1)).await;
            };
            let elapsed_ms = |at: Instant| at.duration_since(sample.started).as_secs_f64() * 1000.0;
            let mut reply = match completion {
                Some(Completion::Finished(at)) => json!({ "ms": elapsed_ms(at) }),
                Some(Completion::Unavailable) => json!({ "ms": null, "reason": "gpu-unavailable" }),
                None => json!({ "ms": null, "reason": if frame.is_some() { "gpu-timeout" } else { "no-frame" } }),
            };
            if let Some(frame) = frame {
                reply["drawStartMs"] = json!(elapsed_ms(frame.draw_started));
                reply["presentStartMs"] = json!(elapsed_ms(frame.present_started));
            }
            sample.reply.send(reply);
        }).detach();
    }
}

impl Root {
    /// One benchmark driver command (see `bench`). Runs outside any entity update: injected
    /// input runs the window's listeners, which update the root.
    pub(super) fn bench_command(
        this: &WeakEntity<Root>,
        request: bench::Request,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let Some(root) = this.upgrade() else {
            return;
        };
        let bench::Request { sequence, what, reply } = request;
        match what {
            bench::What::RenderState => {
                let root = root.read(cx);
                if let Some(bench) = &root.bench {
                    reply.send(json!({
                        "frame": root.frame.get(),
                        "presentationHeld": window.presentation_held(),
                        "layoutSettlements": bench.layout_settlements,
                    }));
                }
            }
            bench::What::Query { selector, index } => root.update(cx, |root, _| {
                if let Some(bench) = &mut root.bench {
                    bench.queries.insert(sequence, reply);
                }
                let query = json!({ "req": sequence, "selector": selector, "index": index });
                root.bridge.event(HTML, "benchQuery", query);
            }),
            bench::What::Screenshot { path } => {
                // Offscreen capture (see `Window::capture_frame`): redraws the
                // current scene settled, so it is fresh even if no frame was
                // presented since the last input.
                let output = match window.capture_frame(cx) {
                    Some((width, height, rgba)) => match bench::write_png(&path, width, height, &rgba) {
                        Ok(()) => json!({ "screenshot": { "path": path, "width": width, "height": height } }),
                        Err(error) => json!({ "error": error }),
                    },
                    None => json!({ "error": "frame capture is not supported on this platform" }),
                };
                reply.send(output);
            }
            bench::What::Input { input, acknowledge } => {
                // Hidden, it draws nothing (minimised, covered, the display asleep).
                if !window.is_window_visible() {
                    reply.send(json!({ "error": "the gpuijs window is hidden" }));
                    return;
                }
                let focused = root
                    .read(cx)
                    .inputs
                    .values()
                    .find(|i| i.focus.is_focused(window))
                    .map(|i| i.entity.clone());
                let field = focused.is_some();
                let timings = (!acknowledge).then(|| window.track_presentations());
                let start = bench::inject(&input, focused, window, cx);
                // Typed into focused editable content as the platform's input handler would.
                if let (Some(text), false) = (input.text_insertion(), field) {
                    root.update(cx, |root, cx| {
                        if root.edit.host.is_some() {
                            gpui::EntityInputHandler::replace_text_in_range(root, None, text, window, cx);
                        }
                    });
                }
                let Some(timings) = timings else {
                    reply.send(json!({ "injected": true }));
                    return;
                };
                root.update(cx, |root, _| {
                    if let Some(bench) = &mut root.bench {
                        bench.injected.insert(sequence, InputMeasurement { started: start, timings, reply });
                    }
                    // Sent after the events the input caused: JS answers once it has handled them.
                    root.bridge.event(HTML, "benchSettle", json!({ "req": sequence }));
                });
            }
        }
    }
}
