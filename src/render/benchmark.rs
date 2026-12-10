use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Context, WeakEntity, Window};
use serde_json::json;

use crate::bench;
use crate::bench::Replies;
use crate::tree::HTML;

use super::Root;

/// A benchmark driver's inputs on their way to the screen (see `bench`).
pub(super) struct BenchState {
    pub(super) replies: Replies,
    pub(super) _server: bench::BenchServer,
    /// Injected, waiting for JS to have handled them: when each was injected.
    pub(super) injected: HashMap<u64, Instant>,
    /// Handled by JS: when each was injected, and since when the window holds all it changed.
    pub(super) handled: Vec<(u64, Instant, Instant)>,
    /// When the last commit was applied.
    pub(super) last_commit: Option<Instant>,
    /// JS turns that explicitly released a forced-layout presentation hold.
    pub(super) layout_settlements: u64,
    /// Recent draws: when each began, and the frame number it is presented in.
    pub(super) draws: std::collections::VecDeque<(Instant, u64)>,
}

impl Root {
    /// One benchmark driver command (see `bench`). Runs outside any entity update: injected
    /// input runs the window's listeners, which update the root.
    pub(super) fn bench_command(
        this: &WeakEntity<Root>,
        command: bench::Command,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let Some(root) = this.upgrade() else {
            return;
        };
        let id = command.id;
        match command.what {
            bench::What::RenderState => {
                let root = root.read(cx);
                if let Some(bench) = &root.bench {
                    bench.replies.send(json!({
                        "id": id,
                        "frame": root.frame.get(),
                        "presentationHeld": window.presentation_held(),
                        "layoutSettlements": bench.layout_settlements,
                    }));
                }
            }
            bench::What::Query { selector, index } => root.update(cx, |root, _| {
                let query = json!({ "req": id, "selector": selector, "index": index });
                root.bridge.event(HTML, "benchQuery", query);
            }),
            bench::What::Screenshot { path } => {
                // Offscreen capture (see `Window::capture_frame`): redraws the
                // current scene settled, so it is fresh even if no frame was
                // presented since the last input.
                let reply = match window.capture_frame(cx) {
                    Some((width, height, rgba)) => match bench::write_png(&path, width, height, &rgba) {
                        Ok(()) => json!({ "id": id, "screenshot": { "path": path, "width": width, "height": height } }),
                        Err(error) => json!({ "id": id, "error": error }),
                    },
                    None => json!({ "id": id, "error": "frame capture is not supported on this platform" }),
                };
                if let Some(bench) = &root.read(cx).bench {
                    bench.replies.send(reply);
                }
            }
            bench::What::Input { input, acknowledge } => {
                // Hidden, it draws nothing (minimised, covered, the display asleep).
                if !window.is_window_visible() {
                    if let Some(bench) = &root.read(cx).bench {
                        bench
                            .replies
                            .send(json!({ "id": id, "error": "the gpuijs window is hidden" }));
                    }
                    return;
                }
                let focused = root
                    .read(cx)
                    .inputs
                    .values()
                    .find(|i| i.focus.is_focused(window))
                    .map(|i| i.entity.clone());
                let field = focused.is_some();
                let start = bench::inject(&input, focused, window, cx);
                // Typed into focused editable content as the platform's input handler would.
                if let (Some(text), false) = (input.text_insertion(), field) {
                    root.update(cx, |root, cx| {
                        if root.edit.host.is_some() {
                            gpui::EntityInputHandler::replace_text_in_range(root, None, text, window, cx);
                        }
                    });
                }
                if acknowledge {
                    if let Some(bench) = &root.read(cx).bench {
                        bench.replies.send(json!({ "id": id, "injected": true }));
                    }
                    return;
                }
                root.update(cx, |root, _| {
                    if let Some(bench) = &mut root.bench {
                        bench.injected.insert(id, start);
                    }
                    // Sent after the events the input caused: JS answers once it has handled them.
                    root.bridge.event(HTML, "benchSettle", json!({ "req": id }));
                });
            }
        }
    }

    pub(super) fn track_bench_frame(&mut self, cx: &mut Context<Self>) {
        // An injected input's time runs until the GPU has finished the first frame drawn with all
        // it changed: a recent draw's, or this one's.
        if let Some(bench) = &mut self.bench {
            bench
                .draws
                .push_back((Instant::now(), gpui::profile::frames_submitted() + 1));
            if bench.draws.len() > 32 {
                bench.draws.pop_front();
            }
            for (id, start, effects) in std::mem::take(&mut bench.handled) {
                let frame = bench
                    .draws
                    .iter()
                    .find(|(drawn, _)| *drawn >= effects)
                    .map(|d| d.1);
                let Some(frame) = frame else { continue };
                let replies = bench.replies.clone();
                cx.spawn(async move |_, cx| {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    let ms = loop {
                        if let Some(done) = gpui::profile::frame_completed_at(frame) {
                            break Some(done.duration_since(start).as_secs_f64() * 1000.);
                        }
                        if Instant::now() > deadline {
                            break None;
                        }
                        cx.background_executor()
                            .timer(Duration::from_micros(250))
                            .await;
                    };
                    replies.send(json!({ "id": id, "ms": ms }));
                })
                .detach();
            }
        }
    }
}
