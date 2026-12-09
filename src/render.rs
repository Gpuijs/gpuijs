//! Tree + computed styles -> gpui elements, rebuilt on every render.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::ops::Range;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    AbsoluteLength, AnyElement, AnyWindowHandle, AppContext, Bounds, Context, DefiniteLength, Div,
    Entity, FocusHandle, Focusable, HighlightStyle, Image, ImageFormat, ImageSource,
    Hsla, InteractiveElement, IntoElement, Length, MouseButton, ObjectFit, ParentElement, Pixels,
    Refineable, Render, RenderImage, Rgba, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement,
    Styled, StyledImage, StyledText, Subscription, TextStyleRefinement, WeakEntity, Window,
    WindowAppearance, canvas, div, img, point, px, ScrollDelta, ScrollHandle,
};
use gpui::{
    DispatchPhase, FileDropEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent,
};
use serde_json::json;

use crate::bench::{self, Replies};
use crate::css::cascade::{
    Changes, Computed, PSEUDO, PSEUDO_TEXT, StyleCache, pseudo_id, restyle_in_place,
};
use crate::css::props::{AppRegion, Disp, GENERATED, REM, ScrollbarWidth, TableRole, Ws, counter_style};
use crate::css::{Env, FontFace, Pseudo, Stylesheet, warn_once};
use crate::cull::{self, Cull, Kid, List};
use crate::editing::{self, Segment};
use crate::input::{RangeInput, TextInput};
use crate::media::{self, Player};
use crate::scrollbar;
use crate::sticky::Sticky;
use crate::native;
use crate::protocol::{Msg, Op, Props};
use crate::svg;
use crate::transition::Look;
use crate::tree::{self, BODY, HTML, IdMap, IdSet, Tree};

/// A culled list's children left out of this build: each run's first child maps to the run.
/// A list's left-out children: each run's index among its children, and the run.
type Runs = Vec<(usize, Vec<u64>)>;

/// A benchmark driver's inputs on their way to the screen (see `bench`).
struct BenchState {
    replies: Replies,
    /// Injected, waiting for JS to have handled them: when each was injected.
    injected: HashMap<u64, Instant>,
    /// Handled by JS: when each was injected, and since when the window holds all it changed.
    handled: Vec<(u64, Instant, Instant)>,
    /// When the last commit was applied.
    last_commit: Option<Instant>,
    /// Recent draws: when each began, and the frame number it is presented in.
    draws: std::collections::VecDeque<(Instant, u64)>,
}

/// An SVG's pixels (none if it can't be drawn) and the frame that last drew it.
type RasterizedSvg = (Option<Arc<RenderImage>>, Cell<u64>);
type Rasterize = Arc<dyn Fn(&Image) -> anyhow::Result<Arc<RenderImage>> + Send + Sync>;

/// Bigger SVGs than this (CSS px²) are redrawn off the UI thread when they change (see `svg`).
const SVG_SYNC_AREA: f32 = 128.0 * 128.0;
/// A layer of a big drawing with this little markup and no text draws in a ms or two: now.
const SVG_SYNC_MARKUP: usize = 8 * 1024;
/// An `<svg>` whose picture changes again within this long is animating.
const SVG_ANIMATING: Duration = Duration::from_millis(200);
/// How long a part of a big drawing that changed stays a layer of its own: long enough to outlast
/// pauses between hovers, since merging it back means redrawing its neighbours once more.
const SVG_HOT: Duration = Duration::from_secs(5);

/// Writes events back to the JS side. A thread does the writing: JS stops reading the socket while
/// it waits on a layout sync, and a full socket must not block the UI thread that answers the sync.
#[derive(Clone)]
pub struct Bridge(std::sync::mpsc::Sender<String>, Rc<Cell<bool>>, u64);

/// Events that aren't input: JS sends no `settled` for them (see `Msg::Settled`).
const NOT_INPUT: [&str; 18] = [
    "frame",
    "resize",
    "scroll",
    "benchQuery",
    "benchSettle",
    "visibilitychange",
    "appearance",
    "menu",
    "menu-closed",
    "dialog",
    "clipboard",
    "window",
    "app",
    "media",
    "notification",
    "open-url",
    "protocol",
    "selection",
];

/// A scroll container's handle before its offset first went to JS.
fn unreported() -> (ScrollHandle, gpui::Point<Pixels>) {
    (ScrollHandle::new(), point(px(f32::NAN), px(f32::NAN)))
}

/// Whether a window appearance is the dark scheme: the one place the host turns the
/// platform's appearance (macOS's, or Linux's desktop-portal color scheme, which gpui
/// reports through the same `Window::appearance`) into the `prefers-color-scheme` its
/// cascade and `matchMedia` follow.
fn dark_appearance(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Whether a node's `type` attribute is `expected`: HTML enumerated types are ASCII
/// case-insensitive (`type="Range"` is a slider, `type="SUBMIT"` a submit button), so
/// every host-side type check goes through this one normalization.
fn type_is(props: &Props, expected: &str) -> bool {
    props.attrs.get("type").is_some_and(|t| t.trim().eq_ignore_ascii_case(expected))
}

/// Whether a JS selection write can be applied to a field's native entity right away: the
/// entity exists and was synced from the tree's current props. A field mounted by the commit
/// just before the write (no entity yet), or one whose value that commit changed (the entity
/// still holds the old text `sync_inputs` will replace at the next render), is not current:
/// applying then would drop the write or clamp it against stale text.
fn selection_applies_now(entity_props: Option<&Props>, tree_props: Option<&Props>) -> bool {
    matches!((entity_props, tree_props), (Some(a), Some(b)) if a == b)
}

/// The modifier keys held, as a DOM event's `ctrlKey`/`metaKey`/`shiftKey`/`altKey`
/// (the same names the keyboard payload uses).
fn modifiers_json(m: &gpui::Modifiers) -> serde_json::Value {
    json!({ "ctrlKey": m.control, "metaKey": m.platform, "shiftKey": m.shift, "altKey": m.alt })
}

/// Where the pointer is, as a DOM event's `clientX`/`clientY`, with the modifiers
/// held (drag-and-drop negotiation and ordinary pointer handlers both read them).
fn at(window: &Window) -> serde_json::Value {
    let p = window.mouse_position();
    let mut extra = json!({ "clientX": f32::from(p.x), "clientY": f32::from(p.y) });
    if let (Some(extra), Some(mods)) = (extra.as_object_mut(), modifiers_json(&window.modifiers()).as_object()) {
        extra.extend(mods.clone());
    }
    extra
}

/// The window-space `p` in the hit element's local layout space: inside a transformed
/// container the layout geometry the caret math compares against is untransformed, so
/// the press is inverse-mapped the way hit-testing already inverse-maps it for picking.
fn layout_point(window: &Window, p: gpui::Point<Pixels>) -> gpui::Point<Pixels> {
    match window.inverse_transform_at(p) {
        Some(inverse) => inverse.apply(p),
        None => p,
    }
}

/// Adds `hit` — the deepest element under the pointer, wired or not — when known.
fn with_hit(mut extra: serde_json::Value, hit: Option<u64>) -> serde_json::Value {
    if let Some(hit) = hit {
        extra["hit"] = json!(hit);
    }
    extra
}

/// The deepest hit recorded for this event, else the reporting element itself
/// (a wired element needs no recorder to know it is under the pointer).
fn deepest(hit: Option<u64>, reporter: u64) -> u64 {
    hit.unwrap_or(reporter)
}

/// `at`, plus the innermost node under the press: the DOM target, which JS bubbles the press from
/// up to the listener that reports it, plus the deepest hit for this event (`hit`).
fn pressed_at(window: &Window, reported: &Reported, hit: Option<u64>) -> serde_json::Value {
    let mut extra = at(window);
    if let Some(target) = reported.down_target.get() {
        extra["target"] = json!(target);
    }
    with_hit(extra, hit)
}

/// The writer thread behind a `Bridge`: drains queued lines onto JS's socket.
fn spawn_writer(rx: std::sync::mpsc::Receiver<String>, mut stream: UnixStream) {
    std::thread::spawn(move || {
        for line in rx {
            if let Err(e) = writeln!(stream, "{line}") {
                eprintln!("[gpuijs] failed to send a message to js: {e}");
            }
        }
    });
}

impl Bridge {
    /// An already-attached bridge (the tests' socket pairs); production uses
    /// `deferred` so the event loop need not wait for JS to connect.
    #[allow(dead_code)]
    pub fn new(stream: UnixStream) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        spawn_writer(rx, stream);
        Bridge(tx, Rc::default(), 1)
    }

    /// A bridge whose JS socket has not connected yet. The returned sender
    /// attaches the stream when the deferred `accept` gets it; lines sent
    /// before then queue in the channel and flush in order once it attaches.
    /// This lets the host start its event loop (AppKit on macOS, where a cold
    /// deep link is delivered) before JS connects, instead of deadlocking on
    /// an app whose first window is opened by the `open-url` listener itself:
    /// host waiting for the connection, connection waiting for the window,
    /// window waiting for the URL.
    pub fn deferred() -> (Self, std::sync::mpsc::Sender<UnixStream>) {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let (stream_tx, stream_rx) = std::sync::mpsc::channel::<UnixStream>();
        std::thread::spawn(move || {
            // Blocks until the accept thread hands over JS's connection (or
            // every sender drops, when there will never be one).
            let Ok(stream) = stream_rx.recv() else { return };
            spawn_writer(rx, stream);
        });
        (Bridge(tx, Rc::default(), 1), stream_tx)
    }

    /// The same socket, addressed as one window's events. Input settlement is per window.
    pub fn for_window(&self, window: u64) -> Self {
        Bridge(self.0.clone(), Rc::default(), window)
    }

    /// JS was sent input it hasn't reported done with (`Msg::Settled`).
    fn unsettled(&self) -> bool {
        self.1.get()
    }

    fn settled(&self) {
        self.1.set(false);
    }

    fn send(&self, msg: serde_json::Value) {
        // Fails only once the writer has stopped, which it never does on its own.
        let _ = self.0.send(msg.to_string());
    }

    /// Pointer events no element reported, dispatched from `target` (else `<body>`),
    /// with `hit` the deepest element under the pointer when one was recorded.
    fn document_from(&self, window: &Window, target: Option<u64>, hit: Option<u64>, events: &[&str]) {
        let mut extra = at(window);
        extra["events"] = json!(events);
        if let Some(target) = target {
            extra["target"] = json!(target);
        }
        let extra = with_hit(extra, hit);
        self.event(HTML, "document", extra);
    }

    /// One step of an OS file drag (`entered`/`pending`/`submit`/`exited`) for
    /// JS to turn into HTML5 drag events (see dnd.js). `hit` is the deepest
    /// element under the pointer when one was recorded for the step.
    fn filedrop(&self, window: &Window, phase: &str, paths: &[PathBuf], hit: Option<u64>) {
        let mut extra = at(window);
        extra["phase"] = json!(phase);
        extra["paths"] = json!(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>());
        let extra = with_hit(extra, hit);
        self.event(HTML, "filedrop", extra);
    }

    pub fn event(&self, id: u64, kind: &str, mut extra: serde_json::Value) {
        extra["t"] = json!("event");
        extra["id"] = json!(id);
        extra["type"] = json!(kind);
        extra["window"] = json!(self.2);
        if !NOT_INPUT.contains(&kind) {
            self.1.set(true);
        }
        self.send(extra);
    }
}

/// An SVG's markup drawn to pixels, or none (warned about once) if it can't be.
fn rasterize_svg(rasterize: &Rasterize, markup: &str) -> Option<Arc<RenderImage>> {
    let image = Image::from_bytes(ImageFormat::Svg, markup.as_bytes().to_vec());
    let rendered = rasterize(&image);
    if let Err(e) = &rendered {
        warn_once(&format!("svg that cannot be drawn: {e}"));
    }
    rendered.ok()
}

/// The text `new` adds to `old` when it only adds at the end: to the last sheet, or as new sheets.
fn appended(old: &[String], new: &[String]) -> Option<String> {
    let (last, before) = old.split_last()?;
    let grown = new.get(before.len())?;
    // Split between rules only, or the added text would start inside one.
    let between_rules = last.trim_end().is_empty() || last.trim_end().ends_with('}');
    if new.len() < old.len()
        || before != &new[..before.len()]
        || !grown.starts_with(last.as_str())
        || !between_rules
    {
        return None;
    }
    let mut text = grown[last.len()..].to_owned();
    for sheet in &new[old.len()..] {
        text.push('\n');
        text.push_str(sheet);
    }
    Some(text)
}

/// After each `E` reaches the window: what the host changed for it alone (a scroll) goes to the GPU
/// now; input JS heard of goes once JS has settled (see `Msg::Settled`).
fn present_after<E: gpui::MouseEvent>(window: &mut Window, bridge: &Bridge) {
    let bridge = bridge.clone();
    window.on_mouse_event(move |_: &E, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            let bridge = bridge.clone();
            window.defer(cx, move |window, cx| {
                if !bridge.unsettled() {
                    window.draw_and_present_now(cx);
                }
            });
        }
    });
}

/// Advance widths of printable ASCII in the UI font, in ems, regular and bold: JS measures text
/// synchronously from them (Recharts sizes axis labels that way), so they go out before anything.
fn text_metrics(cx: &gpui::App) -> serde_json::Value {
    let text = cx.text_system();
    let widths = |weight| {
        let id = text.resolve_font(&gpui::Font {
            weight,
            ..gpui::font(".SystemUIFont")
        });
        (' '..='~')
            .map(|c| {
                text.advance(id, px(100.0), c)
                    .map_or(0.55, |s| f32::from(s.width) / 100.0)
            })
            .collect::<Vec<f32>>()
    };
    json!({ "t": "metrics", "regular": widths(gpui::FontWeight::NORMAL), "bold": widths(gpui::FontWeight::BOLD) })
}

/// Per-press flags: whether this mouse event already went to JS (see `Root::boxed`).
#[derive(Default)]
struct Reported {
    down: Cell<bool>,
    up: Cell<bool>,
    click: Cell<bool>,
    /// An element reported the current pointer move; `document` hears it from JS then.
    moved: Cell<bool>,
    /// The innermost node under the current press: the target of a press no element reported.
    down_target: Cell<Option<u64>>,
    /// The deepest hitbox under the pointer for the current move/release (first
    /// recorder wins, as bubble order is innermost first): reported as `hit` so a
    /// delegated handler (a list's, over unwired rows) still learns its row.
    /// Reset by the root's capture handlers as each move/release starts; unlike
    /// `down_target`, this is per event, not per press.
    move_target: Cell<Option<u64>>,
    up_target: Cell<Option<u64>>,
    /// The press is on a native `<select>`, which toggles its own list.
    on_select: Cell<bool>,
    /// The innermost `app-region` box under the press took it (see `AppRegion`).
    region: Cell<bool>,
    /// The innermost `contextmenu` listener under a right press reported it.
    context: Cell<bool>,
    /// The innermost `dblclick` listener under a second click reported it.
    dblclick: Cell<bool>,
    /// The innermost `wheel` listener under the pointer reported the current wheel event.
    wheel: Cell<bool>,
    /// Seq of the wheel event being dispatched (assigned in capture, read by the reporting
    /// element's bubble listener, so JS answers for exactly that event).
    wheel_seq: Cell<u64>,
    /// Whether any element in the current build listens for `wheel`. When none does, capture
    /// takes no snapshot and JS never answers, so scrolling is never deferred.
    any_wheel: Cell<bool>,
    /// The press is in editable content, which keeps the focus it takes.
    editing: Cell<bool>,
    /// The last input was a key, not a press: focus shows as `:focus-visible` then, as in a
    /// browser (a menu opened by mouse shows no ring on its focused item).
    keyboard: Cell<bool>,
    /// The current move/release is gpui's synthetic mouse event for an OS file
    /// drag (see the `filedrop` reporting in `render`): ordinary move/release
    /// reporting stays silent for it and JS hears a `filedrop` message instead.
    /// Set in capture, read by the reporting elements and the root's own
    /// document fallbacks.
    ext_move: Cell<bool>,
    ext_up: Cell<bool>,
    /// The reporting element of the current OS-drag step (its deepest hit),
    /// when no recorder named a deeper box: the step's `hit` for JS.
    ext_hit: Cell<Option<u64>>,
    /// An OS file drag is over the window: its paths (snapshotted while gpui's
    /// active drag holds them) and whether JS has heard `entered` for it yet.
    ext_paths: RefCell<Option<Vec<PathBuf>>>,
    ext_entered: Cell<bool>,
}

/// One dispatched wheel event's scroll snapshot: every scroll container's offset before gpui
/// applied this event's delta, by node id. Taken in capture (before any bubble-phase scroll
/// listener moves an offset), so a canceled wheel can be undone exactly.
struct WheelPending {
    seq: u64,
    before: Vec<(u64, ScrollHandle, gpui::Point<Pixels>)>,
}

/// JS's answer for wheel `seq`. When canceled, subtract the delta gpui scrolled for it
/// (after − before; the after is the next snapshot's before, else the live offsets) from the
/// live offsets, and shift later snapshots by the same delta so their own deltas stay exact
/// when their answers land. The answered entry and every earlier one drop: earlier entries
/// were never dispatched to JS (JS answers in order), so their deltas stand. The after is
/// the snapshot *after the answered entry* (`pending[pos]` once it is removed), not the
/// queue front: an unreported wheel ahead of it (over a region nothing listens on) is
/// still queued there, and reading its older before as the after would subtract the wrong
/// delta and scroll farther instead of restoring.
fn wheel_answer(pending: &mut VecDeque<WheelPending>, seq: u64, prevented: bool) {
    let Some(pos) = pending.iter().position(|p| p.seq == seq) else {
        return;
    };
    let Some(entry) = pending.remove(pos) else {
        return;
    };
    if prevented {
        let next: HashMap<u64, gpui::Point<Pixels>> = pending
            .get(pos)
            .map(|p| p.before.iter().map(|(id, _, o)| (*id, *o)).collect())
            .unwrap_or_default();
        let mut delta: HashMap<u64, gpui::Point<Pixels>> = HashMap::new();
        for (id, handle, before) in &entry.before {
            let after = next.get(id).copied().unwrap_or_else(|| handle.offset());
            let d = point(after.x - before.x, after.y - before.y);
            if d.x != px(0.) || d.y != px(0.) {
                delta.insert(*id, d);
                let live = handle.offset();
                handle.set_offset(point(live.x - d.x, live.y - d.y));
            }
        }
        if !delta.is_empty() {
            for later in pending.iter_mut().skip(pos) {
                for (id, _, o) in &mut later.before {
                    if let Some(d) = delta.get(id) {
                        o.x -= d.x;
                        o.y -= d.y;
                    }
                }
            }
        }
    }
    pending.drain(..pos);
}

/// Pointer and focus state, tracked here rather than by gpui so state styles can be combined and animated.
#[derive(Default)]
struct UiState {
    hovered: bool,
    focused: bool,
    /// When the state last changed and what was on screen at that moment, for transitions.
    changed: Option<(Instant, Look)>,
}

struct Input {
    entity: Entity<TextInput>,
    focus: FocusHandle,
    /// The field's `inert` (see `TextInput`).
    inert: Rc<Cell<bool>>,
    placeholder_style: Rc<RefCell<Option<crate::css::cascade::PlaceholderStyle>>>,
    selection_style: Rc<Cell<Option<(Option<gpui::Hsla>, Option<gpui::Hsla>)>>>,
    grows: Rc<Cell<bool>>,
    _subscriptions: [Subscription; 2],
}

/// A native `<input type=range>` entity (see `RangeInput`), kept like `Input`.
struct RangeEntry {
    entity: Entity<RangeInput>,
    focus: FocusHandle,
    accent: Rc<Cell<Option<gpui::Hsla>>>,
    inert: Rc<Cell<bool>>,
    _subscriptions: [Subscription; 2],
}

pub struct Root {
    _keystrokes: Subscription,
    _key_ups: Subscription,
    this: WeakEntity<Root>,
    tree: Tree,
    sheet: Stylesheet,
    /// The app's stylesheet alone, and the `<style>`s libraries injected, which `sheet` combines.
    app_sheet: Stylesheet,
    injected: Vec<String>,
    // Shared: style-sharing twins (a list's rows) point at one computed style.
    styles: IdMap<std::rc::Rc<Computed>>,
    /// Cascade results for the current stylesheet and environment.
    style_cache: StyleCache,
    /// What commits changed since the last restyle.
    changes: Changes,
    states: IdMap<UiState>,
    /// Elements whose hover restyles a descendant (`group-hover:`), so their hover is tracked:
    /// how many styled nodes name each.
    groups: IdMap<u32>,
    /// The group each styled node names, if any.
    group_of: IdMap<u64>,
    /// Styled nodes with a `transition`.
    transitioning: IdSet,
    /// What removed nodes' styles held, dropped with the tree's garbage once a draw has answered JS.
    garbage: Vec<Box<dyn std::any::Any>>,
    /// Set while building when a transition is still running.
    animating: Cell<bool>,
    dirty: bool,
    env: Option<Env>,
    bridge: Bridge,
    /// Fonts' `1ch` as a fraction of their size (`None`: not installed), looked up as the cascade asks.
    font_ch: RefCell<HashMap<String, Option<f32>>>,
    /// `@font-face` srcs this window already tried (loaded or a failure to read/parse/register):
    /// a src is attempted once, so a re-parsed stylesheet (injected `<style>`s restyle from the
    /// app sheet) never retries a corrupt src. A face's untried fallbacks are *not* marked here
    /// (see `fonts_done`), so another face sharing one can still load it.
    /// A media-gated face tries none of its srcs until its media matches, so it can register later.
    fonts_tried: HashSet<String>,
    /// Srcs successfully registered with the text system (a subset of `fonts_tried`): another
    /// face listing one reuses it — fontdb does not dedupe, so registering the same bytes again
    /// would add a duplicate face — and still counts as loaded for that face.
    fonts_loaded: HashSet<String>,
    /// Faces (by content key, see `font_face_key`) one of whose srcs loaded, so a later pass
    /// never registers a fallback beside the src that loaded, merging a second font into the
    /// family. Per-face, unlike `fonts_tried`: a fallback shared with a different face stays
    /// available to that face.
    fonts_done: HashSet<String>,
    inputs: IdMap<Input>,
    /// Shared with every text field: anything in the page listening for `copy`/`cut`/`paste`
    /// (sticky once set — a removed listener's deferral costs a millisecond, no more).
    clipboard_listening: Rc<Cell<bool>>,
    /// Native `<input type=range>` sliders, one entity per node (see `RangeEntry`).
    ranges: IdMap<RangeEntry>,
    /// `<canvas>` pixels, as JS last sent them.
    canvases: IdMap<Arc<RenderImage>>,
    /// Pictures no longer shown (a canvas's past frames), given back to the GPU at the next render.
    stale_images: Vec<Arc<RenderImage>>,
    /// `<video>` and `<audio>` elements, with a player once they have a source.
    media: IdMap<Option<Player>>,
    /// Rasterizable SVG images by markup; gpui caches their pixels by the image's hash.
    /// Rasterized SVGs by markup, with the frame that last drew each; others are freed after a frame.
    svgs: RefCell<HashMap<String, RasterizedSvg>>,
    /// gpui's SVG rasterizer (its type isn't exported, so it's held by this closure).
    rasterize: Rasterize,
    /// The markup of the layers each `<svg>` last showed, in `svgs`: what it keeps showing while
    /// its new picture is drawn off the UI thread.
    svg_shown: RefCell<IdMap<Vec<String>>>,
    /// When each `<svg>`'s picture last changed: one changing again soon after is animating.
    svg_changed: RefCell<IdMap<Instant>>,
    /// Pictures to draw off the UI thread (an svg's layers to draw, and all it will show),
    /// queued while building; `svg_drawing` are underway.
    svg_jobs: RefCell<Vec<(u64, Vec<String>, Vec<String>)>>,
    svg_drawing: RefCell<IdSet>,
    /// A big drawing's top-level parts: a hash of each one's markup and when it last changed.
    svg_parts: RefCell<IdMap<(u64, Option<Instant>)>>,
    frame: Cell<u64>,
    /// resvg's font database is loaded, so SVGs with text can be drawn without blocking.
    svg_fonts_ready: bool,
    scale: Rc<Cell<f32>>,
    /// When each element's current `@keyframes` animation started, by animation name, and
    /// whether its end was already reported to JS.
    animation_clocks: RefCell<IdMap<(String, Instant, bool)>>,
    /// The transition start instants whose `transitionend` already went to JS.
    transition_reported: RefCell<IdMap<Instant>>,
    /// Newly shown overlays JS positions from their size (floating-ui popovers): kept invisible
    /// until that size reached JS and JS answered, as a browser lays out before it paints.
    /// Value: when first built, and whether it may show.
    reveal: RefCell<IdMap<(Instant, bool)>>,
    /// Fixed boxes with fixed ones inside, as of the last build (see `fixed_layers`).
    fixed_wrappers: RefCell<IdSet>,
    /// Bounds last reported to JS per measured node.
    measured: Rc<RefCell<IdMap<Bounds<Pixels>>>>,
    /// Scroll containers' offsets, which JS sets (`scrollTop`) and hears change (`scroll`), with
    /// the offset last reported.
    scrolls: Rc<RefCell<IdMap<(ScrollHandle, gpui::Point<Pixels>)>>>,
    /// Wheel events dispatched to JS whose scroll gpui already applied, awaiting JS's
    /// cancel answer (`wheel_answer`); empty when nothing listens for `wheel`.
    wheel_pending: Rc<RefCell<VecDeque<WheelPending>>>,
    /// Those changed since the last sync, as JS sees them (rect, padding, border): the answer
    /// carries them. JS has the others already (each change is also sent as a `resize` event).
    rects: Rc<RefCell<IdMap<serde_json::Value>>>,
    /// JS is blocked until the next layout's rects come through `sync_pipe`.
    sync_pending: Rc<Cell<bool>>,
    sync_pipe: Rc<RefCell<std::fs::File>>,
    /// Query containers' laid-out sizes, which `@container` rules read.
    container_sizes: Rc<RefCell<IdMap<(f32, f32)>>>,
    /// Transformed ancestors of fixed boxes, their containing blocks (see `fixed_containing_block`),
    /// with where each was drawn last.
    containing_blocks: Rc<RefCell<IdMap<Option<Bounds<Pixels>>>>>,
    /// Containers whose width changed at the last layout; their subtrees restyle.
    resized_containers: Rc<RefCell<Vec<u64>>>,
    /// The `<select>` whose option list is showing.
    open_select: Option<u64>,
    /// Which of the current press's events already went to JS.
    reported: Rc<Reported>,
    /// Focus JS asked for, applied at the next render where the window is at hand.
    pending_focus: Option<Option<u64>>,
    /// Selection writes JS sent before the field's entity held the tree's current text
    /// (see `selection_applies_now`), applied after `sync_inputs` at the next render.
    pending_selections: IdMap<(usize, usize, bool)>,
    /// The SVG shape under the pointer and its ancestors inside the drawing: their `:hover` paints apply.
    svg_hover: Vec<u64>,
    /// A non-input element JS focused; it shows `:focus` styles until focus moves.
    js_focused: Option<u64>,
    /// Editable paragraphs as laid out in the last frame (see `editing`).
    editables: RefCell<Vec<editing::Para>>,
    /// The selection JS last sent, which the editable paragraphs draw.
    edit: editing::Selection,
    /// gpui's focus while an editing host has it, so typed and composed text comes to `Root`.
    edit_focus: FocusHandle,
    /// The IME's text being composed, as a UTF-16 range in the caret's text node.
    marked: Option<Range<usize>>,
    /// Whether JS was last told the window is visible (`document.visibilityState`).
    visible: bool,
    /// Input-to-pixels benchmarking, when a driver is attached (see `bench`).
    bench: Option<BenchState>,
    /// Long lists' off-screen children, measured and left out of the build (see `cull`).
    cull: Rc<RefCell<Cull>>,
    /// Elements gpui reports hovered: they stay built until it reports them left.
    hovered: Rc<RefCell<IdSet>>,
    /// Elements mid-transition or animation in the last build: they stay built, as their size may change.
    animated: RefCell<IdSet>,
    /// What may not be culled this build: the above and focus, with their ancestors.
    keep: IdSet,
    /// The list being built and the child before the one being built in it, for that child's probe.
    in_list: Cell<Option<(u64, u64)>>,
}

impl Root {
    pub fn new(
        bridge: Bridge,
        sync_pipe: std::fs::File,
        mut rx: UnboundedReceiver<Msg>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let shell = bridge.clone();
        cx.spawn(async move |this, cx| {
            let mut queued = None;
            loop {
                let msg = match queued.take() {
                    Some(msg) => msg,
                    None => match rx.next().await {
                        Some(msg) => msg,
                        None => break,
                    },
                };
                let sync = matches!(msg, Msg::Sync);
                let settled = matches!(msg, Msg::Settled);
                // JS's animation callbacks run as the display's next frame begins, as a browser
                // runs them, whether or not anything is redrawn then; what they change is drawn in
                // the frame after.
                if matches!(msg, Msg::Frame) {
                    let bridge = shell.clone();
                    let _ = cx.update_window(window, |_, window, _| {
                        window.on_next_frame(move |_, _| bridge.event(HTML, "frame", json!({})));
                    });
                    continue;
                }
                let alive = this.update(cx, |root, cx| {
                    if sync {
                        root.sync_pending.set(true);
                        // A window that draws no frames (hidden) still answers, with the rects it has.
                        cx.spawn(async |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            let _ = this.update(cx, |root, _| root.answer_sync());
                        })
                        .detach();
                    }
                    // Between frames: `*` keeps it out of the next frame's total.
                    gpui::profile::time("apply*", || root.handle(msg, cx));
                    if sync {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                // JS waits for this layout: draw it now, not at the next display refresh (it is
                // presented then, as usual).
                if sync {
                    // Not shown until JS has used it (its next message, or 100ms): Radix Select
                    // places its list from this layout, which has the list where it mounted.
                    let _ = cx.update_window(window, |_, window, cx| {
                        window.draw_settled(cx).clear();
                        window.hold_present(Some(Instant::now() + Duration::from_millis(100)));
                    });
                    continue;
                }
                let _ = cx.update_window(window, |_, window, _| window.hold_present(None));
                // JS is done with an input: all it changed (and the host's own changes for it)
                // goes to the GPU now, not at the next refresh.
                if settled {
                    let _ = cx.update_window(window, |_, window, cx| window.draw_and_present_now(cx));
                    continue;
                }
                // JS often reads layout right after a commit. A display refresh drawing the commit
                // first would hold that read up by a frame, so it is drawn when the read comes, or
                // at the refresh after a moment without one.
                let wait = cx.background_executor().timer(Duration::from_millis(4));
                match futures::future::select(rx.next(), wait).await {
                    futures::future::Either::Left((next, _)) => match next {
                        Some(next) => queued = Some(next),
                        None => break,
                    },
                    futures::future::Either::Right(_) => {}
                }
                if !matches!(queued, Some(Msg::Sync)) {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            }
            // A closed window's channel ends here; the dispatcher in main.rs watches JS itself.
        })
        .detach();
        let bench = bench::listen().map(|(mut commands, replies)| {
            gpui::profile::track_frames();
            let this = cx.weak_entity();
            cx.spawn(async move |_, cx| {
                while let Some(command) = commands.next().await {
                    let _ = cx.update_window(window, |_, window, cx| {
                        Root::bench_command(&this, command, window, cx)
                    });
                }
            })
            .detach();
            BenchState {
                replies,
                injected: HashMap::new(),
                handled: Vec::new(),
                last_commit: None,
                draws: Default::default(),
            }
        });
        bridge.send(text_metrics(cx));
        let keys = bridge.clone();
        // Every keystroke in the window, focused or not, as `document` sees keydown in a browser
        // (Escape to dismiss, shortcuts). Inputs that stop a key keep it to themselves. The observer
        // itself is app-global, so each root reports only the keystrokes its own window received.
        let own_window = window;
        let _keystrokes = cx.observe_keystrokes(move |root: &mut Root, e, window, _| {
            if window.window_handle() != own_window {
                return;
            }
            root.reported.keyboard.set(true);
            let (k, m) = (&e.keystroke, &e.keystroke.modifiers);
            let key = dom_key(&k.key, k.key_char.as_deref());
            let mut init = json!({ "key": key, "metaKey": m.platform, "ctrlKey": m.control, "shiftKey": m.shift, "altKey": m.alt });
            // In editable content, where the keys that move by lines take the caret.
            if let Some((node, offset)) = root.caret_move(&key, m.platform) {
                init["caretTo"] = json!([node, offset]);
            }
            keys.event(HTML, "keydown", init);
        });
        // Every physical key release in the window, focused or not, as `document` sees
        // `keyup` in a browser — the mirror of the observer above (vendored gpui patch:
        // releases reach element listeners on the focused path only, which is empty when
        // nothing is focused, so a global observer is the only reliable report). gpui's
        // platform layers already drop auto-repeat release/press pairs (X11's client does),
        // so a held key's repeats fire keydowns only, never a keyup. Modifier keys alone
        // never reach gpui as key events (they arrive as modifiers), as with keydown.
        let keys_up = bridge.clone();
        let _key_ups = cx.observe_key_ups(move |_root: &mut Root, e, window, _| {
            if window.window_handle() != own_window {
                return;
            }
            let (k, m) = (&e.keystroke, &e.keystroke.modifiers);
            let key = dom_key(&k.key, k.key_char.as_deref());
            keys_up.event(
                HTML,
                "keyup",
                json!({ "key": key, "metaKey": m.platform, "ctrlKey": m.control, "shiftKey": m.shift, "altKey": m.alt }),
            );
        });
        Root {
            _keystrokes,
            _key_ups,
            this: cx.weak_entity(),
            tree: Tree::default(),
            sheet: Stylesheet::parse("").expect("UA stylesheet parses"),
            app_sheet: Stylesheet::parse("").expect("UA stylesheet parses"),
            injected: Vec::new(),
            styles: IdMap::default(),
            style_cache: StyleCache::default(),
            changes: Changes::default(),
            states: IdMap::default(),
            groups: IdMap::default(),
            group_of: IdMap::default(),
            transitioning: IdSet::default(),
            garbage: Vec::new(),
            animating: Cell::new(false),
            dirty: true,
            env: None,
            bridge,
            font_ch: RefCell::default(),
            fonts_tried: HashSet::default(),
            fonts_loaded: HashSet::default(),
            fonts_done: HashSet::default(),
            inputs: IdMap::default(),
            clipboard_listening: Rc::default(),
            ranges: IdMap::default(),
            canvases: IdMap::default(),
            stale_images: Vec::new(),
            media: IdMap::default(),
            svgs: RefCell::default(),
            rasterize: {
                let renderer = cx.svg_renderer();
                // The first SVG with text loads the system font database (~0.5 s). That happens
                // off the UI thread; SVGs with text wait for it (see `svg`) and then redraw.
                let warm = renderer.clone();
                let loading = cx.background_executor().spawn(async move {
                    let text = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><text>a</text></svg>"#;
                    let _ = Image::from_bytes(ImageFormat::Svg, text.to_vec()).to_image_data(warm);
                });
                cx.spawn(async move |this, cx| {
                    loading.await;
                    let _ = this.update(cx, |root, cx| {
                        root.svg_fonts_ready = true;
                        cx.notify();
                    });
                })
                .detach();
                Arc::new(move |image| image.to_image_data(renderer.clone()))
            },
            svg_shown: RefCell::default(),
            svg_changed: RefCell::default(),
            svg_jobs: RefCell::default(),
            svg_drawing: RefCell::default(),
            svg_parts: RefCell::default(),
            frame: Cell::new(0),
            svg_fonts_ready: false,
            scale: Rc::new(Cell::new(1.0)),
            measured: Rc::default(),
            scrolls: Rc::default(),
            wheel_pending: Rc::default(),
            rects: Rc::default(),
            sync_pending: Rc::default(),
            sync_pipe: Rc::new(RefCell::new(sync_pipe)),
            container_sizes: Rc::default(),
            containing_blocks: Rc::default(),
            resized_containers: Rc::default(),
            animation_clocks: RefCell::default(),
            transition_reported: RefCell::default(),
            reveal: RefCell::default(),
            fixed_wrappers: RefCell::default(),
            open_select: None,
            reported: Rc::default(),
            pending_focus: None,
            pending_selections: IdMap::default(),
            svg_hover: Vec::new(),
            js_focused: None,
            editables: RefCell::default(),
            edit: editing::Selection::default(),
            edit_focus: cx.focus_handle(),
            marked: None,
            visible: true,
            bench,
            cull: Rc::default(),
            hovered: Rc::default(),
            animated: RefCell::default(),
            keep: IdSet::default(),
            in_list: Cell::new(None),
        }
    }

    /// One benchmark driver command (see `bench`). Runs outside any entity update: injected
    /// input runs the window's listeners, which update the root.
    fn bench_command(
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
            bench::What::Input { input } => {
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

    /// The window was shown or hidden (minimised, covered, another Space). Hidden, it gets no
    /// frames, so CSS animations wait; JS hears it to pause `requestAnimationFrame`, as browsers
    /// do for background tabs.
    pub fn visibility_changed(&mut self, window: &Window) {
        let visible = window.is_window_visible();
        if visible != self.visible {
            self.visible = visible;
            self.bridge
                .event(HTML, "visibilitychange", json!({ "hidden": !visible }));
        }
    }

    /// Tells JS's `Window` the window's new state, named for what prompted it (`focus`,
    /// `bounds`, `state-change`...); JS derives the Electron events from the change.
    pub fn window_event(&self, name: &str, window: &Window) {
        self.bridge
            .event(HTML, "window", native::window_state(name, window));
    }

    /// The cascade is the app's stylesheet followed by injected ones; a bad one is skipped, not fatal.
    fn restyle_sheets(&mut self) {
        let mut sheet = self.app_sheet.clone();
        for text in &self.injected {
            match sheet.with_injected(text) {
                Ok(next) => sheet = next,
                Err(e) => eprintln!("[gpuijs] injected <style> rejected: {e:#}"),
            }
        }
        self.sheet = sheet;
        self.style_cache = StyleCache::default();
        self.changes.all = true;
    }

    /// Registers the sheet's `@font-face` faces not attempted yet, before the next restyle shapes
    /// text with them. gpui matches a family on the font file's internal name, its weight and
    /// its style within the family, so registration is just feeding it the bytes: a `@font-face`
    /// family that differs from the file's own name (allowed in CSS) cannot be aliased here.
    /// Each face's srcs are tried in order until one loads; a face is attempted once all fail
    /// or one succeeds. A face inside `@media` registers only when the media matches `env`
    /// (the window's env at registration; resizing to match registers it later, and a registered
    /// face is never unregistered).
    fn register_fonts(&mut self, cx: &gpui::App, env: Option<Env>) {
        let faces = self.sheet.fonts.clone();
        let text = cx.text_system();
        for face in faces {
            if !face.media.is_empty()
                && env.is_none_or(|env| !crate::css::media_matches(&face.media, &env))
            {
                continue;
            }
            let mut loaded = false;
            let mut error = None;
            while let Some(claim) = claim_font_src(
                &mut self.fonts_tried,
                &self.fonts_loaded,
                &self.fonts_done,
                &face,
            ) {
                // An already-registered src serves this face too, without registering it again.
                let src = match claim {
                    FontClaim::Reuse => {
                        loaded = true;
                        break;
                    }
                    FontClaim::Load(src) => src,
                };
                let Some(bytes) = font_bytes(&src) else {
                    continue;
                };
                match text.add_fonts(vec![std::borrow::Cow::Owned(bytes)]) {
                    Ok(()) => {
                        self.fonts_loaded.insert(src);
                        loaded = true;
                        break;
                    }
                    Err(e) => error = Some(e.to_string()),
                }
            }
            if !loaded {
                if let Some(e) = error {
                    warn_once(&format!("@font-face {} could not be loaded: {e}", face.family));
                }
                continue;
            }
            finish_font_face(&mut self.fonts_done, &face);
            // A family asked about before this face arrived was cached as missing.
            self.font_ch.borrow_mut().remove(&face.family);
            if !text.all_font_names().iter().any(|n| n == &face.family) {
                warn_once(&format!(
                    "@font-face family `{}` differs from the font file's own name, so `font-family: {}` cannot match it",
                    face.family, face.family
                ));
            }
        }
    }

    fn handle(&mut self, msg: Msg, cx: &mut gpui::App) {
        match msg {
            Msg::Css { text } => match Stylesheet::parse(&text) {
                Ok(sheet) => {
                    self.app_sheet = sheet;
                    self.restyle_sheets();
                    self.register_fonts(cx, self.env);
                }
                Err(e) => eprintln!("[gpuijs] stylesheet rejected: {e:#}"),
            },
            Msg::Styles { sheets } => {
                // Libraries like Emotion append rules as new styles render: when only the end grew,
                // only what was added is parsed, after the rest as in source order.
                let added = appended(&self.injected, &sheets);
                self.injected = sheets;
                match added.map(|text| self.sheet.with_injected(&text)) {
                    Some(Ok(sheet)) => {
                        self.sheet = sheet;
                        self.style_cache = StyleCache::default();
                        self.changes.all = true;
                    }
                    _ => self.restyle_sheets(),
                }
                self.register_fonts(cx, self.env);
            }
            Msg::Sync => {}
            Msg::Settled => self.bridge.settled(),
            // Before the `Settled` behind it in the pipe, so the undo lands before that
            // settled draw presents the scrolled frame. No dirty flag: the settled draw is
            // the one that shows it (or its absence).
            Msg::Wheel { seq, prevented } => {
                wheel_answer(&mut self.wheel_pending.borrow_mut(), seq, prevented);
                return;
            }
            Msg::Clipboard { id, seq, prevented, text } => {
                // The deferred clipboard default (see `TextInput::clipboard_answer`): it reads
                // the field's current state, so it needs no sync with the tree's writes.
                if let Some(input) = self.inputs.get(&id) {
                    let entity = input.entity.clone();
                    entity.update(cx, |input, cx| input.clipboard_answer(seq, prevented, text, cx));
                }
                return;
            }
            Msg::Frame => unreachable!("handled before it reaches the root"),
            // The window opened with these; a second `new Window` throws in JS.
            Msg::Window { .. } => {}
            Msg::Native(_) => unreachable!("handled before it reaches the root"),
            // New pixels change no style or layout.
            Msg::Pixels { id, image } => {
                match self.tree.nodes.contains_key(&id) {
                    true => self.stale_images.extend(self.canvases.insert(id, image)),
                    false => self.stale_images.push(image),
                }
                return;
            }
            Msg::Selection(selection) => {
                if selection.caret.map(|c| c.0) != self.edit.caret.map(|c| c.0) {
                    self.marked = None;
                }
                self.edit = selection;
                return;
            }
            Msg::SetSelection { id, start, end, backward } => {
                // The entity may not hold the tree's current text yet: `sync_inputs` runs at
                // render time, after the commit that mounted the field or changed its value
                // (a `setRangeText`) arrived. Applying now would drop the write on a new
                // field or clamp it against the stale text, so defer it to just after that
                // sync (see `apply_pending_selections`).
                let entity_props = self.inputs.get(&id).map(|input| input.entity.read(cx).props().clone());
                let tree_props = self.tree.nodes.get(&id).map(|node| node.props.clone());
                if selection_applies_now(entity_props.as_ref(), tree_props.as_ref()) {
                    if let Some(input) = self.inputs.get(&id) {
                        let entity = input.entity.clone();
                        entity.update(cx, |input, cx| input.set_selection_utf16(start, end, backward, cx));
                    }
                } else if tree_props.is_some() {
                    // Latest write wins, as JS's own `_selectionStart`/`End` already moved.
                    self.pending_selections.insert(id, (start, end, backward));
                    self.dirty = true;
                }
                return;
            }
            Msg::Media { id, op, value } => {
                let Some(Some(player)) = self.media.get_mut(&id) else {
                    return;
                };
                match op.as_str() {
                    "play" => player.play(),
                    "pause" => player.pause(),
                    "seek" => player.seek(value),
                    "volume" => player.set_volume(value),
                    "rate" => player.set_rate(value),
                    _ => warn_once(&format!("media call {op}")),
                }
                return;
            }
            Msg::Bench { req, rect } => {
                let Some(bench) = &mut self.bench else {
                    return;
                };
                match bench.injected.remove(&req) {
                    // JS has handled an injected input; its commits came before this. Its effects
                    // show from the first draw after the input and those commits.
                    Some(start) => {
                        let effects = bench.last_commit.filter(|&c| c > start).unwrap_or(start);
                        bench.handled.push((req, start, effects));
                    }
                    None => bench.replies.send(json!({ "id": req, "rect": rect })),
                }
            }
            Msg::Commit { ops } => {
                if let Some(bench) = &mut self.bench {
                    bench.last_commit = Some(Instant::now());
                }
                // A commit after an overlay's size was reported is JS's answer to it.
                let measured = self.measured.borrow();
                for (id, (first, ready)) in self.reveal.borrow_mut().iter_mut() {
                    if !*ready && measured.contains_key(id) {
                        *ready = true;
                        if first.elapsed() >= Duration::from_millis(100) {
                            continue; // Already shown by the timeout; its animation is underway.
                        }
                        // Its enter animation plays from now, when it's actually seen.
                        let mut clocks = self.animation_clocks.borrow_mut();
                        let mut stack = vec![*id];
                        while let Some(n) = stack.pop() {
                            clocks.remove(&n);
                            stack.extend(self.tree.get(n).children.iter().copied());
                        }
                    }
                }
                drop(measured);
                let mut cull = self.cull.borrow_mut();
                // What a commit changes must be laid out again before it can be culled.
                let mut touched = Vec::new();
                for op in ops {
                    // A node moved among its siblings keeps its ancestors, so its style and size.
                    let moved_from = match &op {
                        Op::Append(_, child) | Op::Insert(_, child, _) => {
                            self.tree.nodes.get(child).and_then(|n| n.parent)
                        }
                        _ => None,
                    };
                    match &op {
                        Op::Set(id, _) | Op::Settext(id, _) => touched.push(*id),
                        Op::Append(parent, child) | Op::Insert(parent, child, _) => {
                            touched.push(*parent);
                            touched.extend(moved_from);
                            if moved_from != Some(*parent) {
                                cull.kids.remove(child);
                            }
                        }
                        Op::Remove(parent, _) | Op::Detach(parent, _) => touched.push(*parent),
                        _ => {}
                    }
                    match &op {
                        Op::Focus(target) => {
                            self.pending_focus = Some(*target);
                            continue;
                        }
                        Op::Scroll(id, x, y) => {
                            let mut scrolls = self.scrolls.borrow_mut();
                            let (handle, _) = scrolls.entry(*id).or_insert_with(unreported);
                            // gpui's offsets move the content: scrolled down is negative.
                            handle.set_offset(point(px(-(*x as f32)), px(-(*y as f32))));
                            continue;
                        }
                        Op::Hover(target) => {
                            self.svg_hover =
                                std::iter::successors(*target, |&n| self.tree.get(n).parent)
                                    .take_while(|&n| self.tree.get(n).tag != "svg")
                                    .collect();
                            continue;
                        }
                        Op::Set(id, _) => self.changes.props.push(*id),
                        Op::Append(parent, child) | Op::Insert(parent, child, _) => {
                            self.changes.children.push(*parent);
                            if moved_from != Some(*parent) {
                                self.changes.attached.push(*child);
                                // The parent it left lost a child (`:last-child` there may move).
                                self.changes.children.extend(moved_from);
                            }
                        }
                        // A removed subtree is freed, and the tree reports it (`take_freed`).
                        Op::Remove(parent, _) => self.changes.children.push(*parent),
                        Op::Detach(parent, child) => {
                            self.changes.children.push(*parent);
                            let mut stack = vec![*child];
                            while let Some(n) = stack.pop() {
                                if let Some(node) = self.tree.nodes.get(&n) {
                                    self.changes.gone.push(n);
                                    stack.extend(&node.children);
                                }
                            }
                        }
                        Op::El(id, tag, _) if matches!(tag.as_str(), "video" | "audio") => {
                            self.media.insert(*id, None);
                        }
                        // New nodes are styled when attached; text needs no restyle.
                        Op::El(..) | Op::Txt(..) | Op::Settext(..) => {}
                    }
                    self.tree.apply_deferred(op);
                }
                self.tree.settle();
                let freed = self.tree.take_freed();
                for id in &freed {
                    self.scrolls.borrow_mut().remove(id);
                    self.svg_shown.get_mut().remove(id);
                    self.svg_parts.get_mut().remove(id);
                    self.svg_changed.get_mut().remove(id);
                    self.media.remove(id);
                    self.stale_images.extend(self.canvases.remove(id));
                }
                self.changes.gone.extend(freed);
                cull.invalidate(&self.tree, touched, &|n| self.cullable(n));
                drop(cull);
                self.sync_media();
            }
        }
        self.dirty = true;
    }

    /// Gives each `<video>` and `<audio>` a player for its source (its `src`, else its first
    /// `<source>`'s) and its `loop` and `muted` attributes; `autoplay` starts a new one.
    fn sync_media(&mut self) {
        let tree = &self.tree;
        for (&id, slot) in &mut self.media {
            let node = tree.get(id);
            let source = node.children.iter().map(|&c| tree.get(c)).find(|c| c.tag == "source" && c.props.src.is_some());
            let src = node.props.src.as_ref().or(source.and_then(|s| s.props.src.as_ref()));
            if slot.as_ref().map(|p| &p.src) != src {
                *slot = src.and_then(|src| Player::open(src, node.tag == "video"));
                if let Some(player) = slot.as_mut().filter(|_| node.props.attrs.contains_key("autoplay")) {
                    player.play();
                    self.bridge.event(id, "media", json!({ "event": "play" }));
                }
            }
            if let Some(player) = slot {
                player.looping = node.props.attrs.contains_key("loop");
                player.set_muted(node.props.attrs.contains_key("muted"));
            }
        }
    }

    /// Reports what media did since the last render to JS, and keeps frames coming while any
    /// plays or loads.
    // shortcut: a playing video rebuilds the whole page each frame; give it its own view if pages get slow.
    fn poll_media(&mut self, window: &mut Window) {
        let mut busy = false;
        for (&id, player) in self.media.iter_mut().filter_map(|(id, p)| Some((id, p.as_mut()?))) {
            let mut events = Vec::new();
            busy |= player.poll(&mut events);
            for event in events {
                self.bridge.event(id, "media", event);
            }
        }
        if busy {
            window.request_animation_frame();
        }
    }

    /// Plays or pauses from the media controls, as JS's `play()`/`pause()` would.
    fn toggle_media(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(Some(player)) = self.media.get_mut(&id) else {
            return;
        };
        let event = match player.playing() {
            true => {
                player.pause();
                "pause"
            }
            false => {
                player.play();
                "play"
            }
        };
        self.bridge.event(id, "media", json!({ "event": event }));
        cx.notify();
    }

    /// Keeps one native input entity per `<input>` node, pushing new props into it.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tree = &self.tree;
        // A field whose `type` flipped to a checkable/range kind in place stops being a text
        // field: its entity goes (the slider sync gives it a range entity instead).
        self.inputs.retain(|id, _| {
            tree.nodes.get(id).is_some_and(|node| {
                node.tag != "input"
                    || !(type_is(&node.props, "checkbox") || type_is(&node.props, "radio") || type_is(&node.props, "range"))
            })
        });
        self.states.retain(|id, _| tree.nodes.contains_key(id));
        self.animation_clocks
            .borrow_mut()
            .retain(|id, _| tree.nodes.contains_key(id));
        self.reveal
            .borrow_mut()
            .retain(|id, _| tree.nodes.contains_key(id));
        self.measured
            .borrow_mut()
            .retain(|id, _| tree.nodes.contains_key(id));
        self.hovered
            .borrow_mut()
            .retain(|id| tree.nodes.contains_key(id));
        // Inputs there were, and new ones: those among the nodes attached since the last restyle.
        let mut ids: Vec<u64> = self.inputs.keys().copied().collect();
        let mut stack = self.changes.attached.clone();
        while let Some(n) = stack.pop() {
            let Some(node) = tree.nodes.get(&n) else {
                continue;
            };
            // Checkboxes and radios are boxes; JS toggles them on click.
            let checkable = type_is(&node.props, "checkbox") || type_is(&node.props, "radio") || type_is(&node.props, "range");
            if matches!(node.tag.as_str(), "input" | "textarea")
                && !checkable
                && !self.inputs.contains_key(&n)
            {
                ids.push(n);
            }
            stack.extend(&node.children);
        }
        for id in ids {
            let props = tree.get(id).props.clone();
            match self.inputs.get(&id) {
                Some(input) => input
                    .entity
                    .update(cx, |input, cx| input.set_props(props, cx)),
                None => {
                    let bridge = self.bridge.clone();
                    let multiline = tree.get(id).tag == "textarea";
                    let entity = cx.new(|cx| TextInput::new(id, props, multiline, bridge, cx));
                    {
                        let cell = self.clipboard_listening.clone();
                        entity.update(cx, |input, _| input.clipboard_listening = cell);
                    }
                    let (focus, inert) = (entity.read(cx).focus_handle(cx), entity.read(cx).inert.clone());
                    let placeholder_style = entity.read(cx).placeholder_style.clone();
                    let selection_style = entity.read(cx).selection_style.clone();
                    let grows = entity.read(cx).grows.clone();
                    // JS learns of focus changes too, for onFocus/onBlur and document.activeElement.
                    let _subscriptions = [
                        cx.on_focus(&focus, window, move |root, _, cx| {
                            root.bridge.event(id, "focus", json!({}));
                            root.set_state(id, |s| s.focused = true, cx)
                        }),
                        cx.on_blur(&focus, window, move |root, _, cx| {
                            root.bridge.event(id, "blur", json!({}));
                            root.set_state(id, |s| s.focused = false, cx)
                        }),
                    ];
                    self.inputs.insert(
                        id,
                        Input {
                            entity,
                            focus,
                            inert,
                            placeholder_style,
                            selection_style,
                            grows,
                            _subscriptions,
                        },
                    );
                }
            }
        }
    }

    /// Keeps one native slider entity per `<input type=range>` node, pushing new props into
    /// it (see `RangeInput`). Ranges discovered from newly attached subtrees and from props
    /// changes, so a `type` flipped to `range` in place gets one too.
    fn sync_ranges(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tree = &self.tree;
        let is_range = |id: u64| {
            let node = tree.nodes.get(&id);
            node.is_some_and(|n| n.tag == "input" && type_is(&n.props, "range"))
        };
        self.ranges.retain(|id, _| is_range(*id));
        let mut ids: Vec<u64> = self.ranges.keys().copied().collect();
        let mut stack = self.changes.attached.clone();
        stack.extend(self.changes.props.iter().copied());
        while let Some(n) = stack.pop() {
            if is_range(n) && !ids.contains(&n) {
                ids.push(n);
            }
            if let Some(node) = tree.nodes.get(&n) {
                stack.extend(&node.children);
            }
        }
        for id in ids {
            let props = tree.get(id).props.clone();
            match self.ranges.get(&id) {
                Some(range) => range.entity.update(cx, |range, cx| range.set_props(props, cx)),
                None => {
                    let bridge = self.bridge.clone();
                    let entity = cx.new(|cx| RangeInput::new(id, props, bridge, cx));
                    let (focus, accent, inert) = (
                        entity.read(cx).focus_handle(cx),
                        entity.read(cx).accent.clone(),
                        entity.read(cx).inert.clone(),
                    );
                    let _subscriptions = [
                        cx.on_focus(&focus, window, move |root, _, cx| {
                            root.bridge.event(id, "focus", json!({}));
                            root.set_state(id, |s| s.focused = true, cx)
                        }),
                        cx.on_blur(&focus, window, move |root, _, cx| {
                            root.bridge.event(id, "blur", json!({}));
                            root.set_state(id, |s| s.focused = false, cx)
                        }),
                    ];
                    self.ranges.insert(id, RangeEntry { entity, focus, accent, inert, _subscriptions });
                }
            }
        }
    }

    /// Applies selection writes deferred by `Msg::SetSelection` (see `pending_selections`):
    /// called right after `sync_inputs`, so each write clamps against the field's current
    /// text and lands before this frame builds (and before any following keystroke edits).
    fn apply_pending_selections(&mut self, cx: &mut Context<Self>) {
        if self.pending_selections.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_selections);
        for (id, (start, end, backward)) in pending {
            // A field removed (or turned into a non-text control) since the write has no
            // entity to apply it to; the write goes with it.
            if let Some(input) = self.inputs.get(&id) {
                let entity = input.entity.clone();
                entity.update(cx, |input, cx| input.set_selection_utf16(start, end, backward, cx));
            }
        }
    }

    /// The element for a node in page flow; `position: fixed` boxes are built by `fixed_layers`.
    fn build(&self, id: u64) -> Option<AnyElement> {
        let c = self.styles.get(&id)?;
        if c.fixed {
            return None;
        }
        let el = self.build_box(id)?;
        // A positioned box with a positive z-index paints over the page after it (a header's
        // dropdown over the cards below), keeping its place in layout and its ancestors' clip.
        // shortcut: positioned boxes without one still paint in tree order; lift them too if a page needs it.
        Some(match c.z_index {
            Some(z) if z > 0 && c.base.position.is_some() && !self.in_stacking_context(id) => gpui::deferred(el)
                .with_priority(z_priority(z))
                .clipped()
                .into_any_element(),
            _ => el,
        })
    }

    /// Whether an ancestor groups its descendants' painting, as a CSS stacking context: a fixed
    /// box, a positioned one with a z-index, or one see-through, transformed or animating. A
    /// z-index inside one stacks within it, so the box isn't lifted out of it (a menu's sticky
    /// subheaders fade and grow in with the menu). Ancestors are built first, so `animated`
    /// already holds those animating in this frame.
    fn in_stacking_context(&self, id: u64) -> bool {
        let animated = self.animated.borrow();
        std::iter::successors(self.tree.get(id).parent, |&a| self.tree.get(a).parent).any(|a| {
            self.styles.get(&a).is_some_and(|s| {
                let b = &s.base;
                s.fixed
                    || (s.z_index.is_some() && b.position.is_some())
                    || b.opacity.is_some_and(|o| o < 1.0)
                    || b.rotate.is_some()
                    || b.scale.is_some()
                    || b.skew.is_some()
                    || b.translate.is_some()
                    || animated.contains(&a)
            })
        })
    }

    fn build_box(&self, id: u64) -> Option<AnyElement> {
        self.build_box_styled(id, self.styles.get(&id)?)
    }

    fn build_box_styled(&self, id: u64, c: &Computed) -> Option<AnyElement> {
        let node = self.tree.get(id);
        if c.disp == Disp::None {
            return None;
        }
        // A range is a slider (its type read case-insensitively, as `sync_ranges` registers
        // it): checked before text fields so a mixed-case `type="Range"` can never render
        // through a text entity the older spelling mistake might have created.
        if node.tag == "input" && type_is(&node.props, "range") {
            return Some(self.range(id, c));
        }
        if let Some(input) = self.inputs.get(&id) {
            input.inert.set(c.no_pointer);
            *input.placeholder_style.borrow_mut() = c.placeholder.clone();
            input.selection_style.set(c.selection);
            input.grows.set(c.field_grows);
            let el = self.boxed(id, c).child(input.entity.clone());
            if c.no_pointer {
                return Some(el.into_any_element());
            }
            // Clicking anywhere in the box focuses the field, and shows the focus style on this press
            // rather than after gpui reports the focus change at the end of the next frame.
            let (focus, this) = (input.focus.clone(), self.this.clone());
            let el = el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus);
                let _ = this.update(cx, |root, cx| root.set_state(id, |s| s.focused = true, cx));
                // The root would otherwise treat this as a click outside and blur.
                cx.stop_propagation();
            });
            return Some(el.into_any_element());
        }
        if node.tag == "select" {
            return Some(self.select(id, c));
        }
        if matches!(node.tag.as_str(), "progress" | "meter") {
            return Some(self.gauge(id, c));
        }
        if node.tag == "canvas" {
            return Some(self.canvas(id, c));
        }
        if matches!(node.tag.as_str(), "video" | "audio") {
            return Some(self.media_element(id, c));
        }
        if node.tag == "svg" {
            return Some(self.svg(id, c));
        }
        if node.tag == "table" || c.table.role == Some(TableRole::Table) {
            return Some(self.table(id, c));
        }
        if node.tag == "img" {
            let Some(src) = &node.props.src else {
                return None;
            };
            // shortcut: local file paths and data: URLs only; URLs need an http client registered with gpui.
            let file = file_url_path(src).unwrap_or_else(|| PathBuf::from(src));
            let mut source = data_image(src).map_or_else(|| file.into(), ImageSource::from);
            if let Some(points) = &c.clip_polygon {
                match clipped_svg_image(src, points) {
                    Some(clipped) => source = clipped,
                    None => warn_once("clip-path on an image that is not SVG"),
                }
            }
            let mut image = img(source)
                .object_fit(c.image.fit)
                .object_position(point(c.image.at.0, c.image.at.1));
            *image.style() = c.base.clone();
            // gpui clips overflow to rectangles, so an image takes the rounded corners of the box
            // clipping it (an avatar's `overflow-hidden rounded-full`) unless it has its own.
            let own = &image.style().corner_radii;
            let unrounded = [
                own.top_left,
                own.top_right,
                own.bottom_right,
                own.bottom_left,
            ]
            .iter()
            .all(Option::is_none);
            if unrounded
                && let Some(parent) = node.parent.and_then(|p| self.styles.get(&p))
                && parent.base.overflow.x == Some(gpui::Overflow::Hidden)
            {
                image.style().corner_radii = parent.base.corner_radii.clone();
            }
            return Some(image.into_any_element());
        }
        let mut el = self.boxed(id, c);
        // Sticky boxes aren't offset in flow; `Sticky` moves them while scrolled.
        let sticky_top = c.sticky.then(|| el.style().inset.top.take()).flatten();
        let el = match self.marker(id) {
            // An inside marker leads the item's content, which keeps to its right.
            // shortcut: wrapped lines hang under the content, not back under the marker.
            Some((marker, true)) => {
                el.style().display = Some(gpui::Display::Flex);
                let content = self.children(div().id(("list-item", id)).flex_1().min_w_0(), id, c.disp);
                let mut m = div().flex_none().whitespace_nowrap();
                if let Some(t) = c.marker.as_ref().and_then(|m| m.text.clone()) {
                    *m.text_style() = Some(t);
                }
                el.items_baseline()
                    .child(m.child(marker))
                    .child(content)
            }
            _ => self.children(el, id, c.disp),
        };
        // The host-painted overlay thumb goes on last, over the content (see `scrollbar`).
        let el = self.scrollbar(el, id, c);
        let el = el.into_any_element();
        Some(match sticky_top {
            Some(Length::Definite(DefiniteLength::Absolute(top))) => {
                Sticky::new(el, top.to_pixels(px(REM))).into_any_element()
            }
            // shortcut: only `top` sticks; percent, `bottom`, `left` and `right` are ignored.
            _ => el,
        })
    }

    /// `position: fixed` boxes, lifted out of the scrolling page into layers that fill the window
    /// (their containing block). Each layer carries the text style the box inherits where it sits.
    /// Unblocks JS waiting on a sync with every rect measured so far, once per request.
    fn answer_sync(&self) {
        if !self.sync_pending.replace(false) {
            return;
        }
        let reply = json!({ "rects": std::mem::take(&mut *self.rects.borrow_mut()) });
        if let Err(e) = writeln!(self.sync_pipe.borrow_mut(), "{reply}") {
            eprintln!("[gpuijs] failed to answer a layout sync: {e}");
        }
    }

    /// Takes freed nodes' styles out of `styles`, to be dropped later (see `drop_garbage`). When
    /// most go (a cleared list), the rest move to a fresh map instead: a `Computed` is over a
    /// kilobyte, and moving tens of thousands out one by one took longer than the restyle.
    fn remove_freed_styles(&mut self, gone: &[u64]) {
        let tree = &self.tree;
        let freed = |id: u64| !tree.nodes.contains_key(&(id & (PSEUDO_TEXT - 1)));
        if gone.len() * 2 > self.styles.len() {
            let mut old = std::mem::take(&mut self.styles);
            let kept: Vec<u64> = old.keys().copied().filter(|&id| !freed(id)).collect();
            self.styles.reserve(old.capacity());
            for id in kept {
                self.styles.insert(id, old.remove(&id).unwrap());
            }
            self.garbage.push(Box::new(old));
            return;
        }
        let mut removed = Vec::new();
        for &id in gone.iter().filter(|&&id| freed(id)) {
            for key in [
                id,
                pseudo_id(id, Pseudo::Before),
                pseudo_id(id, Pseudo::After),
            ] {
                removed.extend(self.styles.remove(&key));
            }
        }
        self.garbage.push(Box::new(removed));
    }

    /// Frees what removed nodes left; called once JS no longer waits on this draw.
    fn drop_garbage(&mut self) {
        drop(self.tree.take_garbage());
        self.garbage.clear();
    }

    fn fixed_layers(&self) -> Vec<AnyElement> {
        let fixed = |id: u64| {
            let c = self.styles.get(&id)?;
            (c.disp != Disp::None).then_some(c.fixed)
        };
        let z_of = |id: u64| self.styles.get(&id).and_then(|c| c.z_index);
        let children_of = |id: u64| self.tree.get(id).children.clone();
        let mut order = Vec::new();
        fixed_order(HTML, None, &fixed, &z_of, &children_of, &mut order);
        let ids: IdSet = order.iter().map(|&(id, _)| id).collect();
        *self.fixed_wrappers.borrow_mut() = order
            .iter()
            .filter_map(|&(id, _)| {
                std::iter::successors(self.tree.get(id).parent, |&a| self.tree.get(a).parent)
                    .find(|a| ids.contains(a))
            })
            .collect();
        order
            .into_iter()
            .filter_map(|(id, z)| {
                let node = self.tree.get(id);
                // A modal dialog is in the top layer: over everything, against the window.
                let modal = node.tag == "dialog" && node.props.modal;
                let el = if modal {
                    // Browsers lay a modal dialog out as a shrink-to-fit item centered in the
                    // viewport. gpui's absolutely positioned layout instead resolves both opposing
                    // insets before `width/height: fit-content`, which stretches the dialog to the
                    // window. Center it as a normal flex item in the fixed layer.
                    let mut c = self.styles.get(&id)?.as_ref().clone();
                    let strip_position = |s: &mut StyleRefinement| {
                        s.position = None;
                        s.inset = Default::default();
                        s.margin = Default::default();
                    };
                    strip_position(&mut c.base);
                    for state in [
                        &mut c.hover,
                        &mut c.active,
                        &mut c.focus,
                        &mut c.hover_focus,
                        &mut c.focus_visible,
                    ] {
                        if let Some(s) = state.as_deref_mut() {
                            strip_position(s);
                        }
                    }
                    if let Some((_, s)) = &mut c.group {
                        strip_position(s);
                    }
                    self.build_box_styled(id, &c)?
                } else {
                    self.build_box(id)?
                };
                let mut text = TextStyleRefinement::default();
                let ancestors: Vec<u64> =
                    std::iter::successors(self.tree.get(id).parent, |&a| self.tree.get(a).parent)
                        .collect();
                for a in ancestors.into_iter().rev() {
                    if let Some(t) = self.styles.get(&a).and_then(|c| c.base.text.as_ref()) {
                        text.refine(t);
                    }
                }
                let mut layer = div().absolute().top_0().left_0().size_full();
                // Inside a transformed ancestor it is placed against that box, not the window.
                if !modal
                    && let Some(Some(b)) = self
                    .fixed_containing_block(id)
                    .and_then(|a| self.containing_blocks.borrow().get(&a).copied())
                {
                    let s = layer.style();
                    s.inset.left = Some(b.origin.x.into());
                    s.inset.top = Some(b.origin.y.into());
                    s.size.width = Some(b.size.width.into());
                    s.size.height = Some(b.size.height.into());
                }
                if modal {
                    layer = layer
                        .child(self.backdrop(id))
                        .flex()
                        .items_center()
                        .justify_center();
                }
                let mut layer = layer.child(el);
                layer.style().text = Some(text);
                // Higher z-index paints later, equal ones in `fixed_order` (gpui's sort is stable),
                // among the page's raised boxes too (a z-99999 modal over a z-99999 header).
                let priority = match modal {
                    true => TOP_LAYER,
                    false => z_priority(z),
                };
                Some(gpui::deferred(layer).with_priority(priority).into_any_element())
            })
            .collect()
    }

    /// What a modal dialog covers the page with: its `::backdrop`'s look over the whole window,
    /// taking the pointer from the page. A click on it is the dialog's, as in a browser ("click
    /// outside to close" compares `event.target` with the dialog).
    fn backdrop(&self, dialog: u64) -> Stateful<Div> {
        let mut el = div().id(("backdrop", dialog)).occlude();
        if let Some(c) = self.styles.get(&dialog).and_then(|c| c.backdrop_box.as_ref()) {
            *el.style() = c.base.clone();
        }
        let el = el.absolute().top_0().left_0().size_full();
        if !self.tree.get(dialog).props.listens("click") {
            return el;
        }
        let bridge = self.bridge.clone();
        el.on_click(move |_, window, _| bridge.event(dialog, "click", at(window)))
    }

    /// A fixed box's containing block when it isn't the window: its nearest transformed ancestor, as
    /// in CSS (MUI X puts a sparkline's tooltip in the data grid's translated rows).
    /// shortcut: `filter`, `perspective`, `will-change` and `contain` make none here.
    fn fixed_containing_block(&self, id: u64) -> Option<u64> {
        std::iter::successors(self.tree.get(id).parent, |&a| self.tree.get(a).parent).find(|a| {
            self.styles.get(a).is_some_and(|c| {
                let b = &c.base;
                b.translate.is_some() || b.rotate.is_some() || b.scale.is_some() || b.skew.is_some()
            })
        })
    }

    /// A `<progress>` or `<meter>`: its track filled to its value, in Chrome's colors; the fallback
    /// content inside isn't shown. An indeterminate progress shows the empty track.
    fn gauge(&self, id: u64, c: &Computed) -> AnyElement {
        let node = self.tree.get(id);
        let num = |v: Option<&String>| v.and_then(|v| v.trim().parse::<f32>().ok());
        let attr = |k: &str| num(node.props.attrs.get(k));
        let meter = node.tag == "meter";
        let min = if meter { attr("min").unwrap_or(0.0) } else { 0.0 };
        let max = attr("max").filter(|m| *m > min).unwrap_or(min + 1.0);
        let value = num(node.props.value.as_ref()).map(|v| v.clamp(min, max));
        let el = self.boxed(id, c);
        let Some(value) = value else {
            return el.child(gauge_track(if meter { 0.3 } else { 0.4 })).into_any_element();
        };
        let color: gpui::Hsla = match meter {
            false => c.accent.unwrap_or_else(|| gpui::rgb(0x0075ff).into()),
            // The spec's regions: optimum, suboptimum, and even less good.
            true => {
                let low = attr("low").map_or(min, |l| l.clamp(min, max));
                let high = attr("high").map_or(max, |h| h.clamp(low, max));
                let optimum = attr("optimum").map_or((min + max) / 2.0, |o| o.clamp(min, max));
                let region = |v: f32| if v < low { 0u8 } else if v > high { 2 } else { 1 };
                let rgb = match region(optimum).abs_diff(region(value)) {
                    0 => 0x107c10,
                    1 => 0xffb900,
                    _ => 0xd83b01,
                };
                gpui::rgb(rgb).into()
            }
        };
        let bar = div().h_full().w(gpui::relative((value - min) / (max - min))).bg(color);
        el.child(gauge_track(if meter { 0.3 } else { 0.4 }).child(bar)).into_any_element()
    }

    /// A `<canvas>`: the pixels JS last drew, stretched over its box (`object-fit` applies), which
    /// is its `width` × `height` attributes in CSS px unless styled.
    fn canvas(&self, id: u64, c: &Computed) -> AnyElement {
        let attrs = &self.tree.get(id).props.attrs;
        let attr = |k: &str, default| attrs.get(k).and_then(|v| v.trim().parse().ok()).unwrap_or(default);
        let mut el = self.boxed(id, c);
        natural_size(el.style(), (attr("width", 300.0), attr("height", 150.0)));
        match self.canvases.get(&id) {
            Some(image) => {
                let pixels = img(ImageSource::Render(image.clone())).object_fit(c.image.fit).size_full();
                el.child(pixels).into_any_element()
            }
            None => el.into_any_element(),
        }
    }

    /// A `<video>`: its current frame, letterboxed in its box as browsers draw video, with a
    /// control bar over it under `controls`. An `<audio>` shows only the bar, and only then.
    fn media_element(&self, id: u64, c: &Computed) -> AnyElement {
        let node = self.tree.get(id);
        let video = node.tag == "video";
        let player = self.media.get(&id).and_then(Option::as_ref);
        let attr = |k: &str| node.props.attrs.get(k).and_then(|v| v.trim().parse::<f32>().ok());
        // Chrome's sizes: a video's own (300×150 until it is known), its audio bar's.
        let size = match video {
            true => player.and_then(Player::natural_size).unwrap_or((300.0, 150.0)),
            false => (300.0, 54.0),
        };
        // One attribute alone sizes the other side at the video's ratio, as in a browser.
        let size = match (attr("width"), attr("height")) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * size.1 / size.0),
            (None, Some(h)) => (h * size.0 / size.1, h),
            (None, None) => size,
        };
        let mut el = self.boxed(id, c);
        natural_size(el.style(), size);
        #[cfg(target_os = "macos")]
        if let Some(frame) = player.and_then(|p| p.frame.clone()) {
            // CSS's initial `fill` would stretch it; a video keeps its shape unless styled to.
            let fit = match c.image.fit {
                gpui::ObjectFit::Fill => gpui::ObjectFit::Contain,
                fit => fit,
            };
            el = el.child(gpui::surface(frame).object_fit(fit).size_full());
        }
        if node.props.attrs.contains_key("controls") {
            el = el.child(self.media_controls(id, player, video));
        }
        el.into_any_element()
    }

    /// Play/pause, the time, and how far it has played, in white over a video's foot or on
    /// Chrome's grey audio bar.
    // shortcut: no seeking, volume or fullscreen; add them when an app relies on native controls.
    fn media_controls(&self, id: u64, player: Option<&Player>, video: bool) -> Div {
        let playing = player.is_some_and(Player::playing);
        let (now, total) = player.map_or((0.0, f64::NAN), |p| (p.current_time(), p.duration()));
        let played = if total > 0.0 { (now / total).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let (ink, track) = match video {
            true => (gpui::rgb(0xffffff), gpui::rgba(0xffffff66)),
            false => (gpui::rgb(0x000000), gpui::rgba(0x0000004d)),
        };
        let this = self.this.clone();
        let toggle = div()
            .id(("media-toggle", id))
            .cursor_pointer()
            .child(if playing { "❚❚" } else { "▶" })
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |root, cx| root.toggle_media(id, cx));
            });
        let bar = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(14.0))
            .text_size(px(13.0))
            .text_color(ink)
            .child(toggle)
            .child(format!("{} / {}", media::clock(now), media::clock(total)))
            .child(div().flex_1().h(px(4.0)).rounded_full().bg(track).child(div().h_full().rounded_full().w(gpui::relative(played)).bg(ink)));
        match video {
            true => bar.absolute().left_0().right_0().bottom_0().h(px(36.0)).bg(gpui::rgba(0x00000080)),
            false => bar.size_full().rounded_full().bg(gpui::rgb(0xf1f3f4)),
        }
    }

    /// An `<input type=range>`: its slider entity (see `RangeInput`) in the styled box, which
    /// focuses the slider on a press and keeps the root from treating it as an outside press,
    /// as with text fields. Without an entity yet (the frame that discovers the node) the box
    /// is empty; `sync_ranges` makes one before the next build.
    fn range(&self, id: u64, c: &Computed) -> AnyElement {
        let Some(range) = self.ranges.get(&id) else {
            return self.boxed(id, c).into_any_element();
        };
        range.inert.set(c.no_pointer);
        range.accent.set(c.accent);
        let el = self.boxed(id, c).child(range.entity.clone());
        if c.no_pointer {
            return el.into_any_element();
        }
        let (focus, this) = (range.focus.clone(), self.this.clone());
        let el = el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus);
            let _ = this.update(cx, |root, cx| root.set_state(id, |s| s.focused = true, cx));
            cx.stop_propagation();
        });
        el.into_any_element()
    }

    /// A native `<select>`: the box shows the chosen option; a click opens the list as an overlay
    /// and picking one reports `change`, like the browser's own popup.
    fn select(&self, id: u64, c: &Computed) -> AnyElement {
        let node = self.tree.get(id);
        let options: Vec<(String, String)> = node
            .children
            .iter()
            .flat_map(|&ch| match self.tree.get(ch).tag.as_str() {
                "optgroup" => self.tree.get(ch).children.clone(),
                _ => vec![ch],
            })
            .filter(|&o| self.tree.get(o).tag == "option")
            .map(|o| {
                let o = self.tree.get(o);
                let label: String = o
                    .children
                    .iter()
                    .filter_map(|&t| self.tree.get(t).text.clone())
                    .collect();
                let value = o.props.value.clone().unwrap_or_else(|| label.clone());
                (value, c.case.apply(&label).into_owned())
            })
            .collect();
        let chosen = options
            .iter()
            .find(|(v, _)| Some(v) == node.props.value.as_ref())
            .or(options.first())
            .map_or(String::new(), |(_, label)| label.clone());
        let this = self.this.clone();
        let mut el = self.boxed(id, c);
        // An author/mask image paints as before; otherwise the native chevron is host-drawn.
        // A browser's arrow is not CSS, so an author `background` shorthand can't erase it.
        if let Some(layer) = mask_image(c).or_else(|| bg_image(c)) {
            el = el.child(layer);
        } else if let Some(layer) = select_chevron(c, node.props.disabled) {
            el = el.child(layer);
        }
        // The chosen label sits at the start, vertically centered in the box, as a browser
        // lays out a select's value (the box's own flex/block alignment would leave it at
        // the top when the box is taller than the text). Browsers also inset the value a
        // few pixels past the padding edge (their internal select text indent), so with
        // no author padding-left the text doesn't sit flush against the border.
        let author_inset = match c.base.padding.left {
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(p))) => f32::from(p),
            Some(DefiniteLength::Absolute(AbsoluteLength::Rems(r))) => r.0 * crate::css::props::REM,
            _ => 0.0,
        };
        let label = div()
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .pl(px((4.0 - author_inset).max(0.0)))
            .child(StyledText::new(chosen));
        let mut el = el.child(label);
        el.style().justify_content = Some(gpui::JustifyContent::FlexStart);
        // The popup wrapper below is `top: 100%` of this box: keep this box a containing
        // block for it even when CSS `position: static` dropped the style's position.
        if el.style().position.is_none() {
            el.style().position = Some(gpui::Position::Relative);
        }
        if !node.props.disabled {
            // Tells the root this press is the select's own, so it doesn't close the list first.
            let reported = self.reported.clone();
            el = el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                reported.on_select.set(true)
            });
            el = el.on_click(move |_, _, cx| {
                let _ = this.update(cx, |root, cx| {
                    root.open_select = (root.open_select != Some(id)).then_some(id);
                    cx.notify();
                });
            });
        }
        if self.open_select == Some(id) {
            let mut list = div()
                .id(("options", id))
                .flex()
                .flex_col()
                .min_w(px(120.0))
                .p_1()
                .rounded_md()
                .border_1()
                .border_color(c.color.opacity(0.15))
                .bg(c.backdrop)
                .text_color(c.color)
                .shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            for (value, label) in options {
                let (this, bridge) = (self.this.clone(), self.bridge.clone());
                let hover = c.color.opacity(0.08);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("option-{id}-{value}")))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .hover(move |s| s.bg(hover))
                        .child(label)
                        .on_click(move |_, _, cx| {
                            bridge.event(id, "change", json!({ "value": value }));
                            let _ = this.update(cx, |root, cx| {
                                root.open_select = None;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                );
            }
            // Anchored at the select's bottom-left corner, drawn above everything, kept inside the window.
            let popup = gpui::deferred(
                gpui::anchored()
                    .snap_to_window_with_margin(px(8.))
                    .child(div().mt_1().child(list)),
            )
            .with_priority(usize::MAX);
            el = el.child(div().absolute().left_0().top_full().child(popup));
        }
        el.into_any_element()
    }

    /// A `<table>` as a grid with one track per column: `auto` sizes columns by content like table
    /// layout does, and a cell's percent or px width sizes its whole column (the `max-w-0 w-2/3`
    /// truncating-column trick included). Rows have no box of their
    /// own: their border and background go on each cell. A cell's `colspan`/`rowspan` spans its
    /// grid area (`rowspan="0"` to its row group's end; spans never cross the group boundary).
    /// shortcut: row hover styles don't apply.
    fn table(&self, id: u64, c: &Computed) -> AnyElement {
        use gpui::{GridLocation, GridPlacement, GridTrack};
        let shown = |id: &u64| self.styles.get(id).is_some_and(|c| c.disp != Disp::None);
        let kids = |id: u64| self.tree.get(id).children.iter().copied().filter(shown);
        // By tag, or by `display` (a `display: table` div's `table-row`s).
        let role = |id: u64| match self.tree.get(id).tag.as_str() {
            "tr" => Some(TableRole::Row),
            "thead" | "tbody" | "tfoot" => Some(TableRole::RowGroup),
            "td" | "th" => Some(TableRole::Cell),
            _ => self.styles.get(&id).and_then(|c| c.table.role),
        };
        let mut rows: Vec<u64> = kids(id)
            .flat_map(|ch| match role(ch) {
                Some(TableRole::Row) => vec![ch],
                Some(TableRole::RowGroup) => kids(ch).filter(|&r| role(r) == Some(TableRole::Row)).collect(),
                _ => vec![],
            })
            .collect();
        // Cells right in the table make one row, as CSS wraps them in an anonymous one.
        // shortcut: only when the table has no rows of its own.
        if rows.is_empty() && kids(id).any(|ch| role(ch) == Some(TableRole::Cell)) {
            rows.push(id);
        }
        let attr = |cell: u64, name: &str| {
            let attrs = &self.tree.get(cell).props.attrs;
            attrs.get(name).and_then(|n| n.trim().parse().ok()).unwrap_or(1u16)
        };
        // Each row's cells with their spans (a `rowspan` of 0 kept: it spans to its group's end).
        let rows_cells: Vec<Vec<(u64, u16, u16)>> = rows
            .iter()
            .map(|&row| kids(row).map(|cell| (cell, attr(cell, "colspan"), attr(cell, "rowspan"))).collect())
            .collect();
        // A span never crosses its row group: `thead`/`tbody`/`tfoot` rows end at their group's
        // end, and rows right in the table share one implicit group.
        let group = |row: u64| {
            self.tree
                .get(row)
                .parent
                .filter(|&p| p != id && role(p) == Some(TableRole::RowGroup))
        };
        let groups: Vec<Option<u64>> = rows.iter().map(|&row| group(row)).collect();
        let group_ends = table_group_ends(&groups);
        // Each cell's row and column, past the cells spanning down from rows above.
        let cells = place_table_cells(&rows, &rows_cells, &group_ends);
        let cols = cells.iter().map(|&(_, _, _, col, cs, _)| col + cs).max().unwrap_or(1).max(1);
        // Inherited, as `border-collapse` and `border-spacing` are.
        let up = || {
            std::iter::successors(Some(id), |&n| self.tree.get(n).parent).filter_map(|n| self.styles.get(&n))
        };
        let collapse = up().find_map(|s| s.table.collapse).unwrap_or(false);
        let spacing = match collapse {
            true => (0.0, 0.0),
            false => up().find_map(|s| s.table.spacing).unwrap_or((0.0, 0.0)),
        };
        // `table-layout: fixed` with a width: the first row's widths make the columns, the rest
        // share what is left, and content never widens them.
        let fixed = c.table.fixed && c.base.size.width.is_some_and(|w| w != Length::Auto);
        let mut tracks = vec![if fixed { GridTrack::Fr(1.0) } else { GridTrack::Auto }; cols];
        for &(cell, _, r, col, cs, _) in &cells {
            if fixed && r > 0 {
                continue;
            }
            let width = match self.styles[&cell].base.size.width {
                // Grows toward its share as space allows; tables squeeze percent columns rather
                // than overflow, and they never set the table's min width.
                Some(Length::Definite(DefiniteLength::Fraction(f))) if fixed => Some(GridTrack::Percent(f)),
                Some(Length::Definite(DefiniteLength::Fraction(f))) => Some(GridTrack::MinMax(
                    Box::new(GridTrack::Length(px(0.0).into())),
                    Box::new(GridTrack::Percent(f)),
                )),
                Some(Length::Definite(DefiniteLength::Absolute(a))) => Some(GridTrack::Length(a)),
                _ => None,
            };
            if let (1, Some(w)) = (cs, width) {
                tracks[col] = w;
            }
        }
        // A table wider than its fixed-width columns (`w-full` over TanStack's column sizes) grows
        // them past those widths as auto table layout does: first those whose content is wider
        // (a long description), then all of them.
        if !fixed
            && c.base.size.width.is_some_and(|w| w != Length::Auto)
            && tracks.iter().all(|t| matches!(t, GridTrack::Length(_)))
        {
            for t in &mut tracks {
                *t = GridTrack::MinMax(Box::new(t.clone()), Box::new(GridTrack::Auto));
            }
        }
        let mut el = self.boxed(id, c);
        let s = el.style();
        s.display = Some(gpui::Display::Grid);
        s.grid_template_columns = Some(tracks);
        s.grid_table_columns = Some(true);
        if spacing != (0.0, 0.0) {
            // shortcut: the spacing replaces any padding of the table's own.
            let (h, v) = (px(spacing.0), px(spacing.1));
            s.gap = gpui::SizeRefinement { width: Some(h.into()), height: Some(v.into()) };
            s.padding = gpui::EdgesRefinement { top: Some(v.into()), bottom: Some(v.into()), left: Some(h.into()), right: Some(h.into()) };
        }
        // A caption spans the table above its rows (MUI X Charts' tooltip titles its rows so).
        // shortcut: `caption-side: bottom` is drawn on top too.
        let mut first_row = 1;
        for caption in kids(id).filter(|&k| self.tree.get(k).tag == "caption") {
            if let Some(built) = self.build(caption) {
                let mut wrap = div().child(built);
                wrap.style().grid_location = Some(GridLocation {
                    row: GridPlacement::Line(first_row)..GridPlacement::Auto,
                    column: GridPlacement::Line(1)..GridPlacement::Line(-1),
                });
                // Not spaced from the rows: the spacing is between cells.
                if spacing.1 > 0.0 {
                    wrap.style().margin.bottom = Some(px(-spacing.1).into());
                }
                el = el.child(wrap);
                first_row += 1;
            }
        }
        for (cell, row, r, col, cs, rs) in cells {
            let Some(built) = self.table_cell(cell) else {
                continue;
            };
            let rs_ = &self.styles[&row].base;
            // A row shows its group's background through it (shadcn's `thead` is `bg-muted`).
            let group = self.tree.get(row).parent.filter(|&p| p != id);
            let background = rs_.background.clone().or_else(|| {
                group.and_then(|g| self.styles.get(&g)?.base.background.clone())
            });
            let mut wrap = div().flex().flex_col().child(built);
            let s = wrap.style();
            s.grid_location = Some(GridLocation {
                row: GridPlacement::Line(first_row + r as i16)..GridPlacement::Span(rs as u16),
                column: GridPlacement::Line(col as i16 + 1)..GridPlacement::Span(cs as u16),
            });
            s.background = background;
            s.border_widths = rs_.border_widths.clone();
            s.border_color = rs_.border_color;
            // Collapsed borders: each cell overlaps the borders of those before it.
            if collapse {
                let width = |w: Option<AbsoluteLength>| w.map_or(0.0, |w| f32::from(w.to_pixels(px(REM))));
                let own = &self.styles[&cell].base.border_widths;
                if col > 0 {
                    s.margin.left = Some(px(-width(own.left)).into());
                }
                if r > 0 {
                    s.margin.top = Some(px(-width(own.top)).into());
                }
            }
            // Percent columns may be squeezed below their content (which then truncates);
            // other columns are never narrower than their content, as in table layout.
            if fixed
                || matches!(
                    self.styles[&cell].base.size.width,
                    Some(Length::Definite(DefiniteLength::Fraction(_)))
                )
            {
                s.min_size.width = Some(px(0.0).into());
            }
            el = el.child(wrap);
        }
        el.into_any_element()
    }

    /// A `<td>`/`<th>` filling its column and row, its content placed by `vertical-align` (the
    /// cell's, else its row's or row group's: `middle` by default).
    /// shortcut: the content is laid out as block flow even if the cell sets `display: flex`.
    fn table_cell(&self, id: u64) -> Option<AnyElement> {
        use crate::css::props::VAlign;
        let c = self.styles.get(&id)?;
        let valign = std::iter::successors(Some(id), |&n| self.tree.get(n).parent)
            .take(3)
            .find_map(|n| self.styles.get(&n)?.table.valign)
            .unwrap_or(VAlign::Middle);
        let mut el = self.boxed(id, c);
        let s = el.style();
        s.size.width = None;
        s.min_size.width = None;
        s.max_size.width = None;
        s.flex_grow = Some(1.0);
        s.display = Some(gpui::Display::Flex);
        s.flex_direction = Some(gpui::FlexDirection::Column);
        s.justify_content = Some(match valign {
            VAlign::Middle => gpui::JustifyContent::Center,
            VAlign::Bottom => gpui::JustifyContent::FlexEnd,
            _ => gpui::JustifyContent::FlexStart,
        });
        let content = self.children(div().id(("cell", id)), id, Disp::Block);
        Some(el.child(content).into_any_element())
    }

    /// An inline `<svg>`, rasterized at the window's scale so it stays sharp.
    fn svg(&self, id: u64, c: &Computed) -> AnyElement {
        let px_of = |l: Option<Length>| match l {
            Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(p)))) => {
                Some(f32::from(p))
            }
            _ => None,
        };
        // A browser's default replaced-element size when nothing else says.
        let (iw, ih) = svg::intrinsic_size(&self.tree, id).unwrap_or((300.0, 150.0));
        let (w, h) = (
            px_of(c.base.size.width).unwrap_or(iw),
            px_of(c.base.size.height).unwrap_or(ih),
        );
        let k = self.scale.get();
        // SVG text inherits the page font, as in a browser; resvg would otherwise fall back to a serif.
        let font = std::iter::successors(Some(id), |&n| self.tree.get(n).parent)
            .find_map(|n| self.styles.get(&n)?.base.text.as_ref()?.font_family.clone());
        let paints_of = |n: u64| {
            let c = self.styles.get(&n)?;
            let (fill, stroke) = match &c.hover_paints {
                Some(paints) if self.svg_hover.contains(&n) => paints.clone(),
                _ => (c.fill.clone(), c.stroke.clone()),
            };
            Some(svg::Paints {
                color: c.color,
                fill,
                stroke,
                vars: c.vars.clone(),
                // As shown: a transition may be animating it (an attribute's included, see the cascade).
                opacity: self.shown(n, c).opacity,
                presentation: {
                    // The element's own font size and weight from CSS reach SVG text through
                    // attributes too (MUI X's pie labels are styled so).
                    let mut p = c.presentation.clone();
                    if let Some(t) = &c.base.text {
                        if let Some(AbsoluteLength::Pixels(size)) = t.font_size {
                            p.push(("font-size", format!("{}px", f32::from(size))));
                        }
                        if let Some(weight) = t.font_weight {
                            p.push(("font-weight", weight.0.to_string()));
                        }
                    }
                    p
                },
                hidden: c.disp == Disp::None || c.base.visibility == Some(gpui::Visibility::Hidden),
            })
        };
        // gpui can't rotate or scale a box; an SVG box is turned inside its own image instead.
        // With a `clip-path`/`mask-image` the turn is left to the group composite instead:
        // baking it into the image would cut the turned drawing in layout space.
        let mut style = self.shown(id, c);
        let shaped = style.clip_path.is_some() || style.mask_gradient.is_some();
        let transform = (!shaped
            && (style.rotate.is_some_and(|r| r != 0.0)
                || style.scale.is_some_and(|s| s.x != 1.0 || s.y != 1.0)))
        .then(|| {
            let scale = style.scale.unwrap_or(gpui::point(1.0, 1.0));
            let background = style
                .background
                .take()
                .and_then(|gpui::Fill::Color(b)| b.solid_color())
                .map(|color| {
                    let radius = match style.corner_radii.top_left {
                        Some(AbsoluteLength::Pixels(r)) => f32::from(r),
                        _ => 0.0,
                    };
                    (color, radius)
                });
            svg::BoxTransform {
                rotate: style.rotate.unwrap_or(0.0),
                scale: (scale.x, scale.y),
                background,
            }
        });
        let sizes = ((w * k, h * k), (w, h));
        let font = font.as_ref().map(|f| f.as_ref());
        // A big plain drawing is drawn in layers, so what changes is redrawn without the rest.
        let layers = match (w * h > SVG_SYNC_AREA && transform.is_none())
            .then(|| svg::parts(&self.tree, id, &paints_of, sizes, font))
            .flatten()
        {
            Some(parts) => self.svg_layers(&parts),
            None => vec![svg::markup(&self.tree, id, &paints_of, sizes, font, transform.as_ref())],
        };
        // Nothing to draw (a chart before it's measured, a hidden root): the box keeps its place,
        // events and size reports.
        let empty = || {
            let mut b = self.boxed(id, c);
            b.style().size.width.get_or_insert(px(w).into());
            b.style().size.height.get_or_insert(px(h).into());
            b.into_any_element()
        };
        if w * k < 1.0 || h * k < 1.0 || layers.iter().all(String::is_empty) {
            return empty();
        }
        if !self.svg_fonts_ready && layers.iter().any(|m| m.contains("<text")) {
            // Holds the space until the font database is loaded; then the window redraws.
            return div().w(px(w)).h(px(h)).into_any_element();
        }
        let frame = self.frame.get();
        let mut svgs = self.svgs.borrow_mut();
        let mut shown = self.svg_shown.borrow_mut();
        // A big one that changed (a chart animating, a map) keeps its last picture while the new
        // layers are drawn off the UI thread, which takes tens of ms; a new or small one (an icon)
        // or a layer with little in it (a hover highlight) is drawn now, so nothing pops in or lags.
        // One changing every frame (an animation) is always drawn off the UI thread: drawn here,
        // its layers took a frame's time several times over.
        let changed = shown.get(&id).is_some_and(|old| *old != layers);
        let animating = changed && {
            let mut at = self.svg_changed.borrow_mut();
            let now = Instant::now();
            let recent = at.get(&id).is_some_and(|t| now - *t < SVG_ANIMATING);
            at.insert(id, now);
            recent
        };
        let quick = |m: &str| {
            w * h <= SVG_SYNC_AREA || (!animating && m.len() < SVG_SYNC_MARKUP && !m.contains("<text"))
        };
        let slow: Vec<String> = layers
            .iter()
            .filter(|m| !svgs.contains_key(*m) && !quick(m))
            .cloned()
            .collect();
        let previous = shown
            .get(&id)
            .filter(|old| !slow.is_empty() && old.iter().all(|m| svgs.contains_key(m)));
        // Layers it will show soon are kept too.
        for m in &layers {
            if let Some(entry) = svgs.get(m) {
                entry.1.set(frame);
            }
        }
        let showing = match previous {
            Some(previous) => {
                self.svg_jobs.borrow_mut().push((id, slow, layers.clone()));
                previous.clone()
            }
            None => {
                if shown.get(&id) != Some(&layers) {
                    shown.insert(id, layers.clone());
                }
                layers
            }
        };
        let images: Vec<Arc<RenderImage>> = showing
            .into_iter()
            .filter_map(|m| {
                let entry = svgs
                    .entry(m)
                    .or_insert_with_key(|m| (rasterize_svg(&self.rasterize, m), Cell::new(frame)));
                entry.1.set(frame);
                entry.0.clone()
            })
            .collect();
        drop((svgs, shown));
        let Some(image) = images.first().cloned() else {
            return empty();
        };
        if images.len() > 1 {
            // Stacked in drawing order, each the size of the box.
            let props = &self.tree.get(id).props;
            let mut wrapper = match props.measure || !props.events.is_empty() {
                true => self.boxed(id, c),
                false => {
                    let mut plain = div().id(("svg", id));
                    if transform.is_some() {
                        (style.rotate, style.scale) = (None, None);
                    }
                    *plain.style() = style;
                    plain
                }
            };
            wrapper.style().size.width.get_or_insert(px(w).into());
            wrapper.style().size.height.get_or_insert(px(h).into());
            let layers = images.into_iter().map(|image| {
                img(ImageSource::Render(image)).absolute().top_0().left_0().size_full()
            });
            return wrapper.children(layers).into_any_element();
        }
        let (mx, my) = transform
            .as_ref()
            .map_or((0.0, 0.0), |t| t.overflow((w, h)));
        // The image already shows the transform; the box itself must not turn again.
        if transform.is_some() {
            (style.rotate, style.scale) = (None, None);
        }
        let mut el = img(ImageSource::Render(image));
        let props = &self.tree.get(id).props;
        if (mx, my) == (0.0, 0.0) && (props.measure || !props.events.is_empty()) {
            // JS hit-tests inside the drawing (a chart's bars, a map's regions) and measures it:
            // the box carries the events and the rect reports, the image fills it.
            let mut wrapper = self.boxed(id, c);
            wrapper.style().size.width.get_or_insert(px(w).into());
            wrapper.style().size.height.get_or_insert(px(h).into());
            return wrapper.child(el.size_full()).into_any_element();
        }
        if (mx, my) == (0.0, 0.0) {
            *el.style() = style;
            el.style().size.width.get_or_insert(px(w).into());
            el.style().size.height.get_or_insert(px(h).into());
            return el.into_any_element();
        }
        // The turned corners reach past the box: the box keeps its layout, the image overhangs it.
        let mut wrapper = div();
        *wrapper.style() = style;
        wrapper.style().size.width.get_or_insert(px(w).into());
        wrapper.style().size.height.get_or_insert(px(h).into());
        let image = el
            .absolute()
            .left(px(-mx))
            .top(px(-my))
            .w(px(w + 2.0 * mx))
            .h(px(h + 2.0 * my));
        wrapper.child(image).into_any_element()
    }

    /// A big drawing's layers: runs of its top-level parts alike in whether they changed lately,
    /// so what keeps changing (a chart's hover highlight, an animating series) is redrawn apart
    /// from what doesn't (axes and their labels).
    fn svg_layers(&self, parts: &svg::Parts) -> Vec<String> {
        use std::hash::{Hash, Hasher};
        let now = Instant::now();
        let mut seen = self.svg_parts.borrow_mut();
        let hot: Vec<bool> = parts
            .children
            .iter()
            .map(|(child, markup, _)| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                markup.hash(&mut h);
                let hash = h.finish();
                let (last, changed) = seen.entry(*child).or_insert((hash, None));
                if *last != hash {
                    (*last, *changed) = (hash, Some(now));
                }
                changed.is_some_and(|t| now - t < SVG_HOT)
            })
            .collect();
        let mut layers = Vec::new();
        let mut start = 0;
        for i in 1..=hot.len() {
            if i == hot.len() || hot[i] != hot[start] {
                layers.push(parts.layer(start..i));
                start = i;
            }
        }
        if layers.is_empty() {
            layers.push(parts.layer(0..0));
        }
        layers
    }

    /// gpui can't rotate or scale a box. A plain one (no content or border, a solid background:
    /// sonner's spinner bars) is painted as a transformed path instead, taking `style`'s background.
    fn transformed_fill(&self, id: u64, style: &mut StyleRefinement) -> Option<AnyElement> {
        if identity_transform(style) {
            return None;
        }
        // The canvas below paints the box already turned, in device space: a `clip-path`
        // or `mask-image` would then cut that turned box in layout space. Leave those to
        // the group composite, which turns the clipped group as one.
        if style.clip_path.is_some() || style.mask_gradient.is_some() {
            return None;
        }
        let border = &style.border_widths;
        // Clockwise from the bottom, as `box_outline` lists the corners.
        let widths = [border.bottom, border.left, border.top, border.right]
            .map(|w| w.map_or(0.0, |w| f32::from(w.to_pixels(px(REM)))));
        let radius = style
            .corner_radii
            .top_left
            .map_or(0.0, |r| f32::from(r.to_pixels(px(REM))));
        // shortcut: bordered boxes only when square-cornered (ApexCharts' tooltip arrow).
        let bordered = widths.iter().any(|&w| w > 0.0);
        if !self.tree.get(id).children.is_empty() || (bordered && radius > 0.0) {
            return None;
        }
        let Some(gpui::Fill::Color(background)) = &style.background else {
            return None;
        };
        let color = background.solid_color()?;
        style.background = None;
        let border_color = style.border_color.unwrap_or(color);
        // The canvas draws the borders turned along with the box.
        style.border_widths = Default::default();
        // The canvas draws the transform; the box itself must not scale its new child again.
        let rotate = style.rotate.take().unwrap_or(0.0);
        let scale = style.scale.take().map_or((1.0, 1.0), |s| (s.x, s.y));
        let skew = style.skew.take().map_or((0.0, 0.0), |s| (s.x, s.y));
        let after = style.translate_after.take();
        let paint = canvas(
            |_, _, _, _| {},
            move |bounds, (), window, _| {
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let along =
                    |l: DefiniteLength, of: f32| f32::from(l.to_pixels(px(of).into(), px(REM)));
                let offset = after.map_or((0.0, 0.0), |a| (along(a.x, size.0), along(a.y, size.1)));
                let center = bounds.center();
                let points: Vec<_> = box_outline(size, radius, rotate, scale, skew, offset)
                    .into_iter()
                    .map(|(x, y)| gpui::point(center.x + px(x), center.y + px(y)))
                    .collect();
                let mut path = gpui::PathBuilder::fill();
                path.add_polygon(&points, true);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
                // Square corners: each corner is one run of identical points, sides between them.
                let corner = |i: usize| points[(i % 4) * points.len() / 4];
                for (side, &w) in widths.iter().enumerate().filter(|(_, w)| **w > 0.0) {
                    let mut edge = gpui::PathBuilder::stroke(px(w));
                    edge.move_to(corner(side));
                    edge.line_to(corner(side + 1));
                    if let Ok(edge) = edge.build() {
                        window.paint_path(edge, border_color);
                    }
                }
            },
        );
        Some(paint.absolute().size_full().into_any_element())
    }

    /// The node's style for its current hover/focus state, partway through a transition if one runs.
    /// The style the node's state calls for, before any transition or animation.
    fn target<'a>(&self, id: u64, c: &'a Computed) -> &'a StyleRefinement {
        let state = self.states.get(&id);
        // shortcut: a group's hover switches its descendants without a transition.
        let group = c
            .group
            .as_ref()
            .filter(|(g, _)| self.states.get(g).is_some_and(|s| s.hovered));
        let focused = state.is_some_and(|s| s.focused);
        // A text field shows focus however it got it; anything else only after a key.
        // shortcut: hover styles don't combine with `:focus-visible` ones; the latter win.
        if focused
            && (self.reported.keyboard.get() || self.inputs.contains_key(&id))
            && let Some(style) = c.focus_visible.as_deref()
        {
            return style;
        }
        // `:focus-within` rules are among the `:focus` ones: focus inside the element shows them.
        // shortcut: so do its `:focus` rules (a focusable box with focus inside it is rare).
        let within = !focused && c.focus.is_some() && self.focus_inside(id);
        match state.map_or((false, within), |s| (s.hovered, s.focused || within)) {
            (true, true) => c
                .hover_focus
                .as_deref()
                .or(c.focus.as_deref())
                .or(c.hover.as_deref()),
            (false, true) => c.focus.as_deref(),
            (true, false) => c.hover.as_deref(),
            (false, false) => group.map(|(_, style)| &**style),
        }
        .unwrap_or(&c.base)
    }

    /// Whether something inside `id` has focus.
    fn focus_inside(&self, id: u64) -> bool {
        let tree = &self.tree;
        self.states.iter().filter(|(_, s)| s.focused).any(|(&f, _)| {
            std::iter::successors(tree.nodes.get(&f).and_then(|n| n.parent), |&p| tree.nodes.get(&p).and_then(|n| n.parent))
                .any(|p| p == id)
        })
    }

    fn shown(&self, id: u64, c: &Computed) -> StyleRefinement {
        let state = self.states.get(&id);
        let target = self.target(id, c);
        let mut style = target.clone();
        if let (Some(t), Some((since, from))) = (&c.transition, state.and_then(|s| s.changed.as_ref())) {
            if !t.is_done(since.elapsed()) {
                Look::mix(
                    from,
                    &Look::of(target).resolved(c.color),
                    t.progress(since.elapsed()),
                    t,
                )
                .apply(&mut style);
                self.animating.set(true);
                self.animated.borrow_mut().insert(id);
            } else if self.transition_reported.borrow().get(&id) != Some(since) {
                // Finished this frame: a `transitionend` per property that changed, as the DOM
                // fires — the real property names even for `transition-property: all`.
                self.transition_reported.borrow_mut().insert(id, *since);
                let to = Look::of(target).resolved(c.color);
                for property in from.moving(&to, t) {
                    self.bridge.event(
                        id,
                        "transitionend",
                        json!({ "propertyName": property, "elapsedTime": t.duration }),
                    );
                }
            }
        }
        let mut clocks = self.animation_clocks.borrow_mut();
        match &c.animation {
            Some(animation) => {
                // An animation starts when the element first shows with it, and again if it changes.
                let now = Instant::now();
                let (name, start, reported) = clocks
                    .entry(id)
                    .or_insert_with(|| (animation.name.clone(), now, false));
                if *name != animation.name {
                    (*name, *start, *reported) = (animation.name.clone(), now, false);
                }
                let elapsed = now.duration_since(*start).as_secs_f32();
                if let Some(look) = animation.sample(&Look::of(&style), elapsed) {
                    look.apply(&mut style);
                }
                if !animation.is_done(elapsed) {
                    self.animating.set(true);
                    self.animated.borrow_mut().insert(id);
                } else if !*reported {
                    *reported = true;
                    self.bridge.event(
                        id,
                        "animationend",
                        json!({
                            "animationName": animation.name,
                            "elapsedTime": animation.duration * animation.iterations,
                        }),
                    );
                }
            }
            None => {
                clocks.remove(&id);
            }
        }
        style
    }

    fn set_state(&mut self, id: u64, update: impl FnOnce(&mut UiState), cx: &mut Context<Self>) {
        let shown = self
            .styles
            .get(&id)
            .map(|c| Look::of(&self.shown(id, c)).resolved(c.color));
        let state = self.states.entry(id).or_default();
        let before = (state.hovered, state.focused);
        update(state);
        // gpui reports focus a frame after we already applied it; a repeat must not restart the transition.
        if before == (state.hovered, state.focused) {
            return;
        }
        state.changed = shown.map(|look| (Instant::now(), look));
        self.cull
            .borrow_mut()
            .invalidate(&self.tree, [id], &|n| self.cullable(n));
        cx.notify();
    }

    /// Focus set from JS: a native input takes keyboard focus; other elements show `:focus` styles.
    fn apply_focus(&mut self, target: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.js_focused.take() {
            self.set_state(prev, |s| s.focused = false, cx);
        }
        match target.and_then(|id| {
            self.inputs
                .get(&id)
                .map(|i| i.focus.clone())
                .or_else(|| self.ranges.get(&id).map(|r| r.focus.clone()))
        }) {
            Some(handle) => window.focus(&handle),
            None => {
                // An editing host takes typed text through `Root`'s input handler.
                match target.is_some_and(|id| self.is_editing_host(id)) {
                    true => window.focus(&self.edit_focus),
                    false => window.blur(),
                }
                if let Some(id) = target {
                    self.js_focused = Some(id);
                    self.set_state(id, |s| s.focused = true, cx);
                }
            }
        }
    }

    /// An editing host's presses place the caret (a double press a word, a triple its block),
    /// Shift and drags extend the selection; while focused it holds gpui's focus for typing.
    fn editing_events(&self, id: u64, mut el: Stateful<Div>) -> Stateful<Div> {
        let (this, reported) = (self.this.clone(), self.reported.clone());
        el = el.on_mouse_down(MouseButton::Left, move |e, window, cx| {
            reported.editing.set(true);
            let Some(root) = this.upgrade() else { return };
            let root = root.read(cx);
            // Editable content with no placed text yet (an empty editor) hits no paragraph;
            // the press still focuses it, the caret at the host's very start.
            let (node, offset) = root.caret_at(id, layout_point(window, e.position)).unwrap_or((id, 0));
            let init = json!({ "node": node, "offset": offset, "extend": e.modifiers.shift, "detail": e.click_count });
            root.bridge.event(id, "caret", init);
        });
        let this = self.this.clone();
        let last = Cell::new(None);
        el = el.on_mouse_move(move |e, window, cx| {
            let Some(root) = this.upgrade() else { return };
            let root = root.read(cx);
            // An OS file drag over an editing host is not a caret drag.
            if e.pressed_button != Some(MouseButton::Left) || root.edit.host != Some(id) || cx.active_external_paths().is_some() {
                return;
            }
            let point = root.caret_at(id, layout_point(window, e.position));
            if let Some((node, offset)) = point
                && last.replace(point) != point
            {
                root.bridge.event(id, "caret", json!({ "node": node, "offset": offset, "drag": true }));
            }
        });
        if self.js_focused == Some(id) {
            el = el.track_focus(&self.edit_focus);
        }
        el
    }

    fn blur_inputs(&mut self, cx: &mut Context<Self>) {
        let focused: Vec<u64> = self
            .states
            .iter()
            .filter(|(_, s)| s.focused)
            .map(|(&id, _)| id)
            .collect();
        for id in focused {
            self.set_state(id, |s| s.focused = false, cx);
        }
    }

    /// A scroll container's host-painted overlay scrollbar (see `scrollbar`), added as the
    /// box's last child so it paints over the content. The canvas is prepainted shifted by the
    /// container's scroll offset like any child, so the offset is subtracted back out: the
    /// thumb belongs to the container's frame and stays at its edge while content moves under
    /// it. Sizes and ranges come from the `ScrollHandle` gpui updates in the container's own
    /// prepaint, which runs before its children's. No hitbox: wheel scrolling over the thumb
    /// scrolls the container as before.
    ///
    /// The canvas is laid out 0x0 at the padding-box corner, not full-size: gpui measures a
    /// scroll container's content from its direct children's layout bounds and adds the
    /// padding on top, so a full-size overlay canvas made a panel whose content exactly fits
    /// scrollable by the padding (capturing wheel events that should scroll the page). A 0x0
    /// box at the corner contributes only that corner point (clamped to the content-box
    /// origin by the vendored div), and the frame comes from the `ScrollHandle` bounds minus
    /// the border instead. Painting is unaffected: the canvas's overflow is visible, so its
    /// own bounds don't mask the quads (the container's padding-box mask still does).
    fn scrollbar(&self, mut el: Stateful<Div>, id: u64, c: &Computed) -> Stateful<Div> {
        if c.scrollbar_width == ScrollbarWidth::None
            || el.style().visibility == Some(gpui::Visibility::Hidden)
        {
            return el;
        }
        let (overflow_x, overflow_y) = (el.style().overflow.x, el.style().overflow.y);
        let scroll = (
            overflow_x == Some(gpui::Overflow::Scroll),
            overflow_y == Some(gpui::Overflow::Scroll),
        );
        if !scroll.0 && !scroll.1 {
            return el;
        }
        let handle = self
            .scrolls
            .borrow_mut()
            .entry(id)
            .or_insert_with(unreported)
            .0
            .clone();
        let (thumb_color, track_color) = match c.scrollbar_color {
            Some((thumb, track)) => (thumb, Some(track)),
            // `auto`: the element's used color scheme decides, as a browser's thumb does.
            None => (scrollbar::default_thumb(c.dark), None),
        };
        let thickness = scrollbar::thickness(c.scrollbar_width);
        // `::-webkit-scrollbar*` overrides per property: the vertical bar's width and the
        // horizontal bar's height, the thumb's color and radius, the track's color.
        let ws = c.webkit_scrollbar.as_deref();
        let style = scrollbar::BarStyle {
            vertical: ws.and_then(|s| s.width).unwrap_or(thickness),
            horizontal: ws.and_then(|s| s.height).unwrap_or(thickness),
            thumb: ws.and_then(|s| s.thumb).unwrap_or(thumb_color),
            thumb_radius: ws.and_then(|s| s.thumb_radius),
            track: ws.and_then(|s| s.track).or(track_color),
        };
        let paint = canvas(
            move |bounds, layout, window, _| {
                let offset = handle.offset();
                let origin = (
                    f32::from(bounds.origin.x - offset.x),
                    f32::from(bounds.origin.y - offset.y),
                );
                // The canvas is 0x0 (see above), so the frame is the container's padding box:
                // its border-box size from the handle (updated in the container's prepaint,
                // before this child's) less the resolved border widths. That padding box is
                // also the scrollport `max_offset` is measured against (vendored gpui adds
                // the borders back to the scroll limit), so `bars` takes the frame itself
                // as the visible size; for a borderless panel it is the border box either way.
                let view = handle.bounds().size;
                let view = (f32::from(view.width), f32::from(view.height));
                let frame = match window.layout_parent_edges(layout) {
                    Some((_, border)) => scrollbar::frame_size(view, border),
                    None => view,
                };
                let max = handle.max_offset();
                scrollbar::bars(
                    origin,
                    frame,
                    (f32::from(max.width), f32::from(max.height)),
                    (-f32::from(offset.x), -f32::from(offset.y)),
                    scroll,
                    &style,
                )
            },
            |_, bars, window, _| scrollbar::paint(&bars, window),
        );
        el.child(paint.absolute().top_0().left_0().size_0())
    }

    /// A div carrying the node's own box: styles, state styles and events.
    fn boxed(&self, id: u64, c: &Computed) -> Stateful<Div> {
        let props = &self.tree.get(id).props;
        let mut el = div().id(("n", id));
        *el.style() = visible_shadows(self.shown(id, c));
        if (type_is(props, "checkbox") || type_is(props, "radio"))
            && props.attrs.contains_key("checked")
            && let Some(accent) = c.accent
        {
            let ua_fill: gpui::Fill = gpui::rgb(0x0075ff).into();
            let ua_color: gpui::Hsla = gpui::rgb(0x0075ff).into();
            if el.style().background == Some(ua_fill) {
                el.style().background = Some(accent.into());
            }
            if el.style().border_color == Some(ua_color) {
                el.style().border_color = Some(accent);
            }
        }
        // A `display: contents` parent has no box to pass its text style down through.
        // shortcut: text directly inside one doesn't get it; only its elements do.
        let contents = std::iter::successors(self.tree.get(id).parent, |&p| self.tree.get(p).parent)
            .map_while(|p| self.styles.get(&p).filter(|s| s.disp == Disp::Contents))
            .collect::<Vec<_>>();
        if !contents.is_empty() {
            let mut text = TextStyleRefinement::default();
            for s in contents.iter().rev() {
                if let Some(t) = &s.base.text {
                    text.refine(t);
                }
            }
            if let Some(own) = &el.style().text {
                text.refine(own);
            }
            el.style().text = Some(text);
        }
        // A fixed box (a modal's overlay, a drawer, a popover) takes the pointer where it is, as
        // the topmost box does in a browser: what it covers gets no hover or press. Its own
        // contents are in front of it and stay interactive; `document` listens at window level.
        // A transparent one around other fixed boxes (MUI's modal root around its backdrop) draws
        // nothing over them, so it doesn't either: they stack just under it (see `fixed_order`),
        // and a press on its empty area is the backdrop's. Presses on its content bubble to it in JS.
        let wrapper = c.fixed
            && self.fixed_wrappers.borrow().contains(&id)
            && paints_nothing(el.style());
        // `pointer-events: none` (MUI's outline over a field): no hitbox, so presses, hovers and
        // the cursor are those of what is behind it.
        let no_pointer = c.no_pointer || wrapper;
        if c.fixed && !no_pointer {
            el = el.occlude();
        }
        if no_pointer {
            el.style().mouse_cursor = None;
        }
        if let Some((list, prev)) = self.in_list.take()
            && self.tree.get(id).parent == Some(list)
        {
            el = self.kid_probe(el, id, c, list, prev);
        }
        if let Some(paint) = self.transformed_fill(id, el.style()) {
            el = el.child(paint);
        }
        if id == HTML {
            // The root fills the window and scrolls, like a browser viewport.
            el = el.size_full().overflow_y_scroll();
            if el.style().background.is_none() {
                el.style().background = self
                    .styles
                    .get(&BODY)
                    .and_then(|b| b.base.background.clone())
                    // A browser's canvas is white when the page paints nothing.
                    .or(Some(gpui::white().into()));
            }
        }
        // A scroll container's offset goes to JS as it changes: `scroll` events and `scrollTop`.
        let scroller = [el.style().overflow.x, el.style().overflow.y].contains(&Some(gpui::Overflow::Scroll));
        let mut own_scroll = None;
        if scroller {
            let handle = self.scrolls.borrow_mut().entry(id).or_insert_with(unreported).0.clone();
            el = el.track_scroll(&handle);
            own_scroll = Some(handle);
            let (scrolls, bridge) = (self.scrolls.clone(), self.bridge.clone());
            let probe = canvas(
                move |_, _, _, _| {
                    if let Some((handle, last)) = scrolls.borrow_mut().get_mut(&id) {
                        let now = handle.offset();
                        if now != *last {
                            // The first report only tells JS the box scrolls (`scrollIntoView` looks for one).
                            let init = f32::from(last.x).is_nan();
                            *last = now;
                            let (left, top) = (-f32::from(now.x), -f32::from(now.y));
                            bridge.event(id, "scroll", json!({ "scrollLeft": left, "scrollTop": top, "init": init }));
                        }
                    }
                },
                |_, _, _, _| {},
            );
            el = el.child(probe.absolute().top_0().left_0().size_0());
        }
        // Absolute boxes in a static body are placed against the viewport (the initial containing
        // block), not its height: a centered `top-1/2` 404 sat above the window in a 0px body.
        // shortcut: a body taller than the window still places them against its own height.
        if id == BODY && c.base.position.is_none() && el.style().min_size.height.is_none() {
            el.style().min_size.height = Some(gpui::relative(1.).into());
        }
        if c.fixed {
            let mut reveal = self.reveal.borrow_mut();
            // Timed from when the box first shows: one measured later (a field read inside an open
            // modal) has been seen already, and hiding it would also drop its pointer listeners.
            let (first, ready) = *reveal.entry(id).or_insert((Instant::now(), false));
            // shortcut: 100 ms cap in case JS never answers (its position didn't change).
            if props.measure && !ready && first.elapsed() < Duration::from_millis(100) {
                el.style().visibility = Some(gpui::Visibility::Hidden);
                self.animating.set(true);
            }
        }
        if let Some(a) = c.active.as_deref().cloned().map(visible_shadows)
            && !no_pointer
        {
            el = el.active(move |_| a);
        }
        // A right press opens a context menu (`menu.popup()` in an `onContextMenu`); JS bubbles it.
        if props.listens("contextmenu") && !no_pointer {
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            el = el.on_mouse_down(MouseButton::Right, move |_, window, _| {
                if !reported.context.replace(true) {
                    bridge.event(id, "contextmenu", at(window));
                }
            });
        }
        // A custom title bar: the innermost `app-region` box under a press decides. Dragging one
        // moves the window, and a double-click does what the system's title bar does.
        if let Some(region) = c.app_region
            && !no_pointer
        {
            let reported = self.reported.clone();
            el = el.on_mouse_down(MouseButton::Left, move |e, window, _| {
                if reported.region.replace(true) || region == AppRegion::NoDrag {
                    return;
                }
                match e.click_count {
                    2 => window.titlebar_double_click(),
                    _ => window.start_window_move(),
                }
            });
        }
        // JS bubbles events itself, so for each press only the innermost listener reports; the root
        // resets these flags as each event starts. Propagation is never stopped, so ancestors' gpui
        // clicks and the root's blur still see the press.
        if props.listens("click") && !props.disabled && !no_pointer {
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            let up_too = props.listens("mouseup");
            el = el.on_click(move |_, window, _| {
                // gpui runs click before mouse-up listeners; browsers send pointerup first.
                // A descendant's release recorder has already run by now (bubble order is
                // innermost first), so `up_target` is the deepest hit when there is one.
                let hit = Some(deepest(reported.up_target.get(), id));
                if reported.ext_up.get() && reported.ext_hit.get().is_none() {
                    reported.ext_hit.set(hit);
                }
                // An OS file drop's synthetic release reports as `filedrop`, never
                // as a mouseup/click (the flags still claim the event, below).
                if !reported.up.replace(true) && !reported.ext_up.get() {
                    match up_too {
                        true => bridge.event(id, "mouseup", pressed_at(window, &reported, hit)),
                        false => bridge.document_from(
                            window,
                            reported.down_target.get(),
                            hit,
                            &["pointerup", "mouseup"],
                        ),
                    }
                }
                if !reported.click.replace(true) && !reported.ext_up.get() {
                    bridge.event(id, "click", pressed_at(window, &reported, hit));
                }
            });
        }
        // gpui counts clicks: the second of a pair is a double-click.
        if props.listens("dblclick") && !props.disabled && !no_pointer {
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            el = el.on_click(move |e, window, _| {
                if e.click_count() == 2 && !reported.dblclick.replace(true) {
                    bridge.event(id, "dblclick", pressed_at(window, &reported, Some(deepest(reported.up_target.get(), id))));
                }
            });
        }
        // A DOM wheel event's deltas: positive scrolls down and right, the opposite of gpui's.
        // Cancelable: capture snapshots every container's offset before gpui scrolls (see the
        // window wheel listener in `render`), and JS's answer (before its `settled`) undoes
        // gpui's delta when a handler called `preventDefault()` — `wheel_answer`.
        // A `copy`/`cut`/`paste` listener anywhere means the fields' clipboard defaults
        // defer to JS's answers (the event target bubbles to it even from another branch).
        if props.listens("copy") || props.listens("cut") || props.listens("paste") {
            self.clipboard_listening.set(true);
        }
        if props.listens("wheel") && !no_pointer {
            self.reported.any_wheel.set(true);
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            el = el.on_scroll_wheel(move |e, window, _| {
                if reported.wheel.replace(true) {
                    return;
                }
                let (dx, dy, mode) = match e.delta {
                    ScrollDelta::Pixels(p) => (-f32::from(p.x), -f32::from(p.y), 0),
                    ScrollDelta::Lines(p) => (-p.x, -p.y, 1),
                };
                let mut init = at(window);
                init["deltaX"] = json!(dx);
                init["deltaY"] = json!(dy);
                init["deltaMode"] = json!(mode);
                if reported.wheel_seq.get() > 0 {
                    init["seq"] = json!(reported.wheel_seq.get());
                }
                bridge.event(id, "wheel", init);
            });
        }
        if c.container {
            let (sizes, resized) = (
                self.container_sizes.clone(),
                self.resized_containers.clone(),
            );
            // `@container` rules read the laid-out size, so a new width restyles the subtree and
            // the frame is drawn again before it shows, as a browser does it within the same one.
            let probe = canvas(
                move |bounds, _, window, _| {
                    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let old = sizes.borrow_mut().insert(id, size);
                    if old.is_none_or(|(width, _)| (width - size.0).abs() >= 0.5) {
                        resized.borrow_mut().push(id);
                        window.redraw_before_present();
                    }
                },
                |_, _, _, _| {},
            );
            el = el.child(probe.absolute().top_0().left_0().size_full());
        }
        if self.containing_blocks.borrow().contains_key(&id) {
            let blocks = self.containing_blocks.clone();
            // Where it is drawn, translation included, for the fixed boxes it contains; a change is
            // drawn again before it shows, as `@container` sizes are.
            let probe = canvas(
                move |bounds, _, window, _| {
                    let old = blocks.borrow_mut().insert(id, Some(bounds));
                    if old != Some(Some(bounds)) {
                        window.redraw_before_present();
                    }
                },
                |_, _, _, _| {},
            );
            el = el.child(probe.absolute().top_0().left_0().size_full());
        }
        if props.measure {
            let (bridge, measured, rects, scale) = (
                self.bridge.clone(),
                self.measured.clone(),
                self.rects.clone(),
                self.scale.clone(),
            );
            let shown = el.style();
            let (_, border) = box_edges(shown);
            let specified_padding = [
                shown.padding.top,
                shown.padding.right,
                shown.padding.bottom,
                shown.padding.left,
            ];
            // Whether each axis clips (`overflow` other than visible): JS's
            // IntersectionObserver clips targets by ancestors that clip, per axis.
            let clips = |v: Option<gpui::Overflow>| v.is_some_and(|v| v != gpui::Overflow::Visible);
            let overflow = [clips(shown.overflow.x), clips(shown.overflow.y)];
            // An absolute child sees the box's laid-out bounds without affecting its layout: its
            // padding box, which the borders grow to the border box JS reads.
            // The probe rides the scrolled content, so a scroller's own box reads shifted by its
            // scroll: subtract that offset — the box itself does not move when its content does.
            let probe = canvas(
                move |bounds, layout, window, _| {
                    let bounds = match &own_scroll {
                        Some(handle) => gpui::Bounds {
                            origin: bounds.origin - handle.offset(),
                            size: bounds.size,
                        },
                        None => bounds,
                    };
                    measured.borrow_mut().insert(id, bounds);
                    let (layout_padding, layout_border) = window
                        .layout_parent_edges(layout)
                        .unwrap_or((specified_padding.map(|l| reported_padding(l, 0.0)), border));
                    let padding: [f32; 4] = std::array::from_fn(|i| reported_padding(specified_padding[i], layout_padding[i]));
                    let (o, s) = (bounds.origin, bounds.size);
                    let [top, right, bottom, left] = layout_border;
                    let mut rect = json!({ "x": f32::from(o.x) - left, "y": f32::from(o.y) - top, "width": f32::from(s.width) + left + right, "height": f32::from(s.height) + top + bottom, "padding": padding, "border": border, "layoutPadding": layout_padding, "layoutBorder": layout_border, "scale": scale.get(), "overflow": overflow });
                    if let Some((width, height)) = window.layout_parent_device_content_size(layout) {
                        rect["deviceContentWidth"] = json!(width);
                        rect["deviceContentHeight"] = json!(height);
                    }
                    let mut rects = rects.borrow_mut();
                    let changed = rects.insert(id, rect.clone()).as_ref() != Some(&rect);
                    drop(rects);
                    if changed {
                        bridge.event(id, "resize", json!({ "rect": rect }));
                    }
                },
                |_, _, _, _| {},
            );
            el = el.child(probe.absolute().top_0().left_0().size_full());
        }
        if no_pointer {
            return el;
        }
        // Every box hears presses, innermost first, so `document` gets the real target of one no
        // element reports (a menu's click-outside check sees the press land inside the menu).
        let listens_down = props.listens("mousedown") && !props.disabled;
        let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
        el = el.on_mouse_down(MouseButton::Left, move |_, window, _| {
            if reported.down_target.get().is_none() {
                reported.down_target.set(Some(id));
            }
            if listens_down && !reported.down.replace(true) {
                bridge.event(id, "mousedown", pressed_at(window, &reported, reported.down_target.get()));
            }
        });
        if self.is_editing_host(id) {
            el = self.editing_events(id, el);
        }
        // Deepest-hit recorders (see `Reported`): every box that does not itself
        // report moves/releases records theirs instead, first (innermost) wins, so
        // the wired ancestor that reports carries the row under the pointer as `hit`.
        // A wired element needs no recorder: its fallback is itself. Boxes without
        // a hitbox at all (`pointer-events: none`, `display: contents` parents, an
        // `<img>`/turned `<svg>` drawn without `boxed`, culled rows) never record —
        // for those the wired ancestor (or JS's in-svg hit-test) remains the target.
        if !props.listens("mousemove") {
            let reported = self.reported.clone();
            el = el.on_mouse_move(move |_, _, _| {
                if reported.move_target.get().is_none() {
                    reported.move_target.set(Some(id));
                }
            });
        }
        if !(props.listens("mouseup") || props.listens("click")) || props.disabled {
            let reported = self.reported.clone();
            el = el.on_mouse_up(MouseButton::Left, move |_, _, _| {
                if reported.up_target.get().is_none() {
                    reported.up_target.set(Some(id));
                }
            });
        }
        if props.listens("mouseup") && !props.disabled {
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            el = el.on_mouse_up(MouseButton::Left, move |_, window, _| {
                let hit = Some(deepest(reported.up_target.get(), id));
                if reported.ext_up.get() && reported.ext_hit.get().is_none() {
                    reported.ext_hit.set(hit);
                }
                if !reported.up.replace(true) && !reported.ext_up.get() {
                    bridge.event(id, "mouseup", pressed_at(window, &reported, hit));
                }
            });
        }
        if props.listens("mousemove") {
            let (bridge, reported) = (self.bridge.clone(), self.reported.clone());
            // Bubbles from the innermost hovered element; only that one reports the move.
            el = el.on_mouse_move(move |_, window, _| {
                let hit = Some(deepest(reported.move_target.get(), id));
                if reported.ext_move.get() && reported.ext_hit.get().is_none() {
                    reported.ext_hit.set(hit);
                }
                if !reported.moved.replace(true) && !reported.ext_move.get() {
                    bridge.event(id, "mousemove", with_hit(at(window), hit));
                }
            });
        }
        let js_hover = props.listens("mouseenter") || props.listens("mouseleave");
        let styled_hover = c.hover.is_some() || self.groups.contains_key(&id);
        if js_hover || styled_hover {
            let (this, bridge) = (self.this.clone(), self.bridge.clone());
            let tracked = self.hovered.clone();
            el = el.on_hover(move |&hovered, window, cx| {
                match hovered {
                    true => tracked.borrow_mut().insert(id),
                    false => tracked.borrow_mut().remove(&id),
                };
                if js_hover {
                    let kind = if hovered { "mouseenter" } else { "mouseleave" };
                    bridge.event(id, kind, at(window));
                }
                if styled_hover {
                    let _ = this.update(cx, |root, cx| {
                        root.set_state(id, |s| s.hovered = hovered, cx)
                    });
                }
            });
        }
        el
    }

    /// For a long list laid out as a vertical stack: adds the probe that measures it and returns
    /// which of its children to leave out of this build (see `cull`).
    fn list_runs(&self, el: &mut Stateful<Div>, id: u64, disp: Disp, kids: &[u64]) -> Option<Runs> {
        use gpui::{FlexDirection, FlexWrap, JustifyContent};
        let s = &self.styles.get(&id)?.base;
        let vertical = match disp {
            // Free space shared out between items would change if a run became one item.
            Disp::Flex | Disp::InlineFlex => {
                s.flex_direction == Some(FlexDirection::Column)
                    && matches!(s.flex_wrap, None | Some(FlexWrap::NoWrap))
                    && matches!(
                        s.justify_content,
                        None | Some(JustifyContent::Start | JustifyContent::FlexStart)
                    )
            }
            Disp::Grid | Disp::InlineGrid => false,
            _ => self.tree.get(id).tag != "button",
        };
        if !vertical || kids.len() < cull::MIN_KIDS {
            return None;
        }
        // Unmeasured children may stand in with an estimate if they are boxes in flow.
        let estimable = |k: u64| {
            let blockified = matches!(
                disp,
                Disp::Flex | Disp::InlineFlex | Disp::Grid | Disp::InlineGrid
            );
            self.flows(k) && (blockified || !self.is_inline(k)) && self.cullable(k)
        };
        let view = self.env.map_or(0.0, |e| e.height);
        let found =
            self.cull
                .borrow_mut()
                .runs(id, kids, &|k| self.keep.contains(&k), &estimable, view);
        let cull = self.cull.clone();
        let guessed = found.guessed;
        let probe = canvas(
            move |bounds, _, window, _| {
                let mask = window.content_mask().bounds;
                let origin = f32::from(bounds.origin.y);
                let mut c = cull.borrow_mut();
                let list = List {
                    frame: c.frame,
                    origin,
                    visible: (
                        f32::from(mask.top()) - origin,
                        f32::from(mask.bottom()) - origin,
                    ),
                    width: f32::from(bounds.size.width),
                };
                c.lists.insert(id, list);
                // Rows left out at a guessed height: lay out again with the built ones' measured.
                if guessed {
                    window.redraw_before_present();
                }
            },
            |_, _, _, _| {},
        );
        el.extend([probe
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element()]);
        Some(found.runs)
    }

    /// In a culled list, the spacer for the run of left-out children starting at `i`, and the
    /// index to go on from after it (`next`: the first run not passed yet). Otherwise notes the
    /// child's place in the list for its probe (see `kid_probe`).
    fn culled(
        &self,
        list: Option<(u64, &Runs)>,
        next: &mut usize,
        i: usize,
        kids: &[u64],
    ) -> Option<(AnyElement, usize)> {
        let (list, runs) = list?;
        while runs.get(*next).is_some_and(|(start, _)| *start < i) {
            *next += 1;
        }
        if let Some((start, run)) = runs.get(*next)
            && *start == i
        {
            *next += 1;
            return Some((self.spacer(list, run.clone()), i + run.len()));
        }
        let prev = i.checked_sub(1).map_or(0, |p| kids[p]);
        self.in_list.set(Some((list, prev)));
        None
    }

    /// Measures a list's child at each layout, so it can be left out while off screen. Children
    /// whose size can change without a commit aren't measured: an image without a set size (it
    /// loads), and anything JS observes (its reported rect must stay current).
    fn kid_probe(
        &self,
        el: Stateful<Div>,
        id: u64,
        c: &Computed,
        list: u64,
        prev: u64,
    ) -> Stateful<Div> {
        // Moved off its place in flow, it isn't where a spacer for it would be.
        let i = &c.base.inset;
        let offset = c.base.position == Some(gpui::Position::Relative)
            && [i.top, i.right, i.bottom, i.left]
                .iter()
                .any(Option::is_some);
        let transformed =
            c.base.translate.is_some() || c.base.rotate.is_some() || c.base.scale.is_some();
        if offset || transformed || !self.cullable(id) {
            self.cull.borrow_mut().kids.remove(&id);
            return el;
        }
        let (_, border) = box_edges(&c.base);
        let cull = self.cull.clone();
        let probe = canvas(
            move |bounds, _, _, _| {
                let mut c = cull.borrow_mut();
                let Some(l) = c.lists.get(&list).filter(|l| l.frame == c.frame).copied() else {
                    return;
                };
                let kid = Kid {
                    top: f32::from(bounds.origin.y) - border[0] - l.origin,
                    height: f32::from(bounds.size.height) + border[0] + border[2],
                    list_width: l.width,
                    prev,
                    estimated: false,
                };
                c.kids.insert(id, kid);
            },
            |_, _, _, _| {},
        );
        el.child(probe.absolute().top_0().left_0().size_full())
    }

    /// A box in its parent's flow, which a list's spacer can stand in for.
    fn flows(&self, id: u64) -> bool {
        self.styles.get(&id).is_some_and(|c| {
            c.disp != Disp::None && !c.fixed && c.base.position != Some(gpui::Position::Absolute)
        })
    }

    fn cullable(&self, id: u64) -> bool {
        let node = self.tree.get(id);
        if node.is_text() {
            return true;
        }
        if node.props.measure {
            return false;
        }
        let sized = |c: &Computed| c.base.size.width.is_some() && c.base.size.height.is_some();
        if node.tag == "img" && !self.styles.get(&id).is_some_and(|c| sized(c)) {
            return false;
        }
        node.children.iter().all(|&ch| self.cullable(ch))
    }

    /// Stands in for a run of culled children: their extent, with the outer margins of the first
    /// and last. If content above moved it, they move along; if it shows, the frame is redrawn
    /// with them built.
    fn spacer(&self, list: u64, run: Vec<u64>) -> AnyElement {
        let (_, height) = self.cull.borrow().extent(&run);
        let margin = |id: &u64| self.styles.get(id).map(|c| c.base.margin.clone());
        let (first, last) = (margin(&run[0]), margin(run.last().unwrap()));
        let mut el = div().flex_shrink_0().h(px(height));
        el.style().margin.top = first.and_then(|m| m.top);
        el.style().margin.bottom = last.and_then(|m| m.bottom);
        let cull = self.cull.clone();
        let probe = canvas(
            move |bounds, _, window, _| {
                let mut c = cull.borrow_mut();
                if let Some(l) = c.lists.get(&list).filter(|l| l.frame == c.frame).copied() {
                    c.moved(&run, f32::from(bounds.origin.y) - l.origin);
                }
                if bounds.intersects(&window.content_mask().bounds) {
                    window.redraw_before_present();
                }
            },
            |_, _, _, _| {},
        );
        el.child(probe.absolute().top_0().left_0().size_full())
            .into_any_element()
    }

    fn children(&self, mut el: Stateful<Div>, id: u64, disp: Disp) -> Stateful<Div> {
        let node = self.tree.get(id);
        let mut kids = self.kids(id);
        let flex_or_grid = matches!(
            disp,
            Disp::Flex | Disp::InlineFlex | Disp::Grid | Disp::InlineGrid
        );
        let order = |k: &u64| self.styles.get(k).map_or(0, |s| s.order);
        if flex_or_grid && kids.iter().any(|k| order(k) != 0) {
            // Stable: items with the same `order` keep tree order.
            kids.sort_by_key(order);
        }
        if let Some((marker, false)) = self.marker(id) {
            // An outside marker ends where the item's box begins.
            let mut m = div().absolute().top_0().whitespace_nowrap();
            if let Some(t) = self.styles.get(&id).and_then(|c| c.marker.as_ref()).and_then(|m| m.text.clone()) {
                *m.text_style() = Some(t);
            }
            let mut m = m.child(marker);
            m.style().inset.right = Some(gpui::relative(1.).into());
            el = el.child(m);
        }
        // Border sides of different colors, mitred at the corners as CSS draws them.
        if let Some(c) = self.styles.get(&id)
            && let Some(colors) = c.border_sides
        {
            let w = |l: Option<AbsoluteLength>| l.map_or(0.0, |l| f32::from(l.to_pixels(px(REM))));
            let b = &c.base.border_widths;
            let [t, r, bm, l] = [w(b.top), w(b.right), w(b.bottom), w(b.left)];
            let mut layer = canvas(
                |_, _, _, _| {},
                move |bounds, _, window, _| {
                    let o = bounds.origin;
                    let (wd, ht) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let at = |x: f32, y: f32| o + point(px(x), px(y));
                    let sides = [
                        [at(0., 0.), at(wd, 0.), at(wd - r, t), at(l, t)],
                        [at(wd, 0.), at(wd, ht), at(wd - r, ht - bm), at(wd - r, t)],
                        [at(wd, ht), at(0., ht), at(l, ht - bm), at(wd - r, ht - bm)],
                        [at(0., ht), at(0., 0.), at(l, t), at(l, ht - bm)],
                    ];
                    for (quad, color) in sides.into_iter().zip(colors) {
                        if color.is_transparent() {
                            continue;
                        }
                        let mut path = gpui::PathBuilder::fill();
                        path.move_to(quad[0]);
                        for p in &quad[1..] {
                            path.line_to(*p);
                        }
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                },
            )
            .absolute();
            // Over the border box, from inside the border the box's children start at.
            let s = layer.style();
            s.inset.top = Some(px(-t).into());
            s.inset.right = Some(px(-r).into());
            s.inset.bottom = Some(px(-bm).into());
            s.inset.left = Some(px(-l).into());
            el = el.child(layer);
        }
        // Gradient layers the element's own background can't draw, under any image.
        if let Some(c) = self.styles.get(&id)
            && !c.bg_layers.is_empty()
        {
            let (layers, radii) = (c.bg_layers.clone(), c.base.corner_radii.clone());
            let layer = canvas(
                |_, _, _, _| {},
                move |bounds, _, window, _| {
                    let rem = window.rem_size();
                    let r = |l: Option<AbsoluteLength>| l.map_or(px(0.0), |l| l.to_pixels(rem));
                    let radii = gpui::Corners {
                        top_left: r(radii.top_left),
                        top_right: r(radii.top_right),
                        bottom_right: r(radii.bottom_right),
                        bottom_left: r(radii.bottom_left),
                    };
                    crate::background::paint(&layers, bounds, radii, window);
                },
            );
            el = el.child(layer.absolute().top_0().left_0().size_full());
        }
        if let Some(layer) = self
            .styles
            .get(&id)
            .and_then(|c| mask_image(c).or_else(|| bg_image(c)))
        {
            el = el.child(layer);
        }
        let runs = self.list_runs(&mut el, id, disp, &kids);
        let list = runs.as_ref().map(|runs| (id, runs));
        if flex_or_grid {
            // Flex and grid items are blockified; each run of text is one anonymous item.
            return el.children(self.items(&kids, false, list));
        }
        // Block flow: consecutive inline-level children share a line box.
        let mut out = Vec::new();
        let mut line = Vec::new();
        // Out-of-flow boxes stay direct children, so this element (not a line box) is their
        // containing block; painted last, as positioned boxes are, in z-index order.
        let mut out_of_flow = Vec::new();
        let (mut i, mut next_run) = (0, 0);
        while i < kids.len() {
            let c = kids[i];
            i += 1;
            let absolute = self
                .styles
                .get(&c)
                .is_some_and(|s| s.base.position == Some(gpui::Position::Absolute));
            if absolute {
                let z = self.styles.get(&c).and_then(|s| s.z_index).unwrap_or(0);
                out_of_flow.extend(self.build(c).map(|el| (z, el)));
            } else if self.is_inline(c) {
                line.push(c);
            } else {
                out.extend(self.line(&std::mem::take(&mut line)));
                // A positioned box paints over the out-of-flow boxes before it that aren't
                // z-indexed above it (tree order, as in CSS: a `relative` label over an
                // `absolute` divider line).
                if let Some(s) = self.styles.get(&c)
                    && s.base.position == Some(gpui::Position::Relative)
                {
                    let z = s.z_index.unwrap_or(0);
                    out_of_flow.sort_by_key(|(z, _)| *z);
                    let below = out_of_flow.partition_point(|(oz, _)| *oz <= z);
                    out.extend(out_of_flow.drain(..below).map(|(_, el)| el));
                }
                if let Some((spacer, end)) = self.culled(list, &mut next_run, i - 1, &kids) {
                    out.push(spacer);
                    i = end;
                    continue;
                }
                let fit = self.styles.get(&c).is_some_and(|s| s.fit_block);
                out.extend(self.build(c).map(|el| match fit {
                    // A row lets the box shrink to its content; block layout would stretch it.
                    true => div().flex().child(el).into_any_element(),
                    false => el,
                }));
                self.in_list.set(None);
            }
        }
        out.extend(self.line(&line));
        out_of_flow.sort_by_key(|(z, _)| *z);
        let out_of_flow = out_of_flow.into_iter().map(|(_, el)| el);
        if node.tag == "button" {
            // Browsers center a button's content vertically (a radio's dot in its `size-4` box).
            return el
                .flex()
                .flex_col()
                .justify_center()
                .child(div().children(out))
                .children(out_of_flow);
        }
        el.children(out).children(out_of_flow)
    }

    /// Brings what is kept per styled node (`groups`, `transitioning`, generated boxes) up to
    /// date with `styles` for a node restyled or gone.
    fn track_style(&mut self, id: u64) {
        let c = self.styles.get(&id);
        let group = c.and_then(|c| Some(c.group.as_ref()?.0));
        let transition = c.is_some_and(|c| c.transition.is_some());
        let old = match group {
            Some(g) => self.group_of.insert(id, g),
            None => self.group_of.remove(&id),
        };
        if old != group {
            if let Some(o) = old
                && let Some(n) = self.groups.get_mut(&o)
            {
                *n -= 1;
                if *n == 0 {
                    self.groups.remove(&o);
                }
            }
            if let Some(g) = group {
                *self.groups.entry(g).or_default() += 1;
            }
        }
        match transition {
            true => self.transitioning.insert(id),
            false => self.transitioning.remove(&id),
        };
        for kind in [Pseudo::Before, Pseudo::After] {
            self.sync_pseudo_box(pseudo_id(id, kind));
        }
    }

    /// `track_style` for every node, after a full restyle.
    fn track_all_styles(&mut self) {
        self.groups.clear();
        self.group_of.clear();
        self.transitioning.clear();
        let ids: Vec<u64> = self
            .styles
            .keys()
            .copied()
            .filter(|id| id & PSEUDO == 0)
            .collect();
        for id in ids {
            self.track_style(id);
        }
        // Generated boxes of nodes no longer styled (detached ones) go too.
        let styles = &self.styles;
        self.tree
            .nodes
            .retain(|&id, _| id & PSEUDO == 0 || styles.contains_key(&(id & !PSEUDO_TEXT)));
    }

    /// `content` text with its `attr()`s and `counter()`s (see `GENERATED`) filled in for the
    /// generated box of `owner` (its `::after` when `after`).
    // shortcut: filled in when the box is styled; counters don't follow later sibling changes.
    fn generated(&self, owner: u64, after: bool, text: &str) -> String {
        let (open, shut) = GENERATED;
        let mut out = String::new();
        let mut parts = text.split(open);
        out.push_str(parts.next().unwrap_or(""));
        for part in parts {
            let (marker, rest) = part.split_once(shut).unwrap_or((part, ""));
            let words: Vec<&str> = marker.split(' ').collect();
            match words[..] {
                ["attr", name] => out.extend(self.tree.nodes.get(&owner).and_then(|n| n.props.attrs.get(name)).cloned()),
                ["counter", name, style] => {
                    let n = counter_value(&self.tree, &self.styles, owner, after, name);
                    let label = counter_style(style).label(n).unwrap_or_default();
                    out.push_str(label.trim_end_matches([' ', '.']));
                }
                _ => {}
            }
            out.push_str(rest);
        }
        out
    }

    /// A `::before`/`::after` box as a host-only node under its element, with its `content` as a
    /// text child, or gone when it has no style. They aren't among its children, so selectors and
    /// JS never see them; `kids` lays them out.
    fn sync_pseudo_box(&mut self, id: u64) {
        let text_id = id | PSEUDO_TEXT;
        let Some(c) = self.styles.get(&id) else {
            self.tree.nodes.remove(&id);
            self.tree.nodes.remove(&text_id);
            return;
        };
        let owner = id & (PSEUDO_TEXT - 1);
        let mut text = c.content.clone().unwrap_or_default();
        if text.contains(GENERATED.0) {
            text = self.generated(owner, id == pseudo_id(owner, Pseudo::After), &text);
        }
        let node = tree::Node {
            tag: "::pseudo".into(),
            children: if text.is_empty() {
                vec![]
            } else {
                vec![text_id]
            },
            parent: Some(owner),
            ..Default::default()
        };
        self.tree.nodes.insert(id, node);
        if !text.is_empty() {
            let text = tree::Node {
                text: Some(text),
                parent: Some(id),
                ..Default::default()
            };
            self.tree.nodes.insert(text_id, text);
        }
    }

    /// An element's children for layout: its `::before` box, its children, its `::after` box.
    fn kids(&self, id: u64) -> Vec<u64> {
        // A generated box has none of its own (and its id would name itself).
        let generated = |kind| {
            Some(pseudo_id(id, kind))
                .filter(|p| id & PSEUDO == 0 && self.tree.nodes.contains_key(p))
        };
        let children = &self.tree.get(id).children;
        let mut out = Vec::new();
        for c in generated(Pseudo::Before)
            .into_iter()
            .chain(children.iter().copied())
            .chain(generated(Pseudo::After))
        {
            // `display: contents` generates no box: its children are laid out in its place (MUI
            // X's grid viewport, around its header and the absolutely placed rows).
            match self.styles.get(&c).is_some_and(|s| s.disp == Disp::Contents) {
                true => out.extend(self.kids(c)),
                false => out.push(c),
            }
        }
        out
    }

    fn is_inline(&self, id: u64) -> bool {
        self.tree.get(id).is_text()
            || self.styles.get(&id).is_some_and(|c| {
                c.disp.is_inline_level()
                    // A float's containing block is its nearest block-level ancestor, and
                    // its percentage width resolves there -- not against a shrink-to-fit
                    // line box. An inline box containing a float therefore lays out as a
                    // block (stretching to that ancestor), or the float's `width: 100%`
                    // is cyclic against its own content and collapses.
                    && !self.contains_float(id)
            })
    }

    /// Whether an inline-level subtree holds a floated box (through inline descendants
    /// only: a float inside a nested block/flex box resolves against that box instead).
    fn contains_float(&self, id: u64) -> bool {
        self.kids(id).into_iter().any(|k| {
            self.styles.get(&k).is_some_and(|c| {
                c.float.is_some() || (c.disp.is_inline_level() && self.contains_float(k))
            })
        })
    }

    /// Plain text and spans become one wrapped paragraph; anything boxier is laid out in a wrapping row.
    fn line(&self, ids: &[u64]) -> Option<AnyElement> {
        if ids.is_empty() {
            return None;
        }
        if ids.iter().all(|&id| self.is_phrasing(id)) {
            // One span of its own size is drawn at that size below, wrapping as text does.
            let mixed = match ids {
                [only] if self.styles.get(only).is_some_and(|c| c.table.valign.is_none() && !inline_box(&c.base)) => {
                    self.kids(*only).into_iter().any(|k| self.needs_words(k))
                }
                _ => ids.iter().any(|&id| self.needs_words(id)),
            };
            if mixed {
                return Some(self.word_boxes(ids));
            }
            // In editable content, what shows where is kept for the caret (see `editing`).
            let host = self.tree.get(ids[0]).parent.and_then(|n| self.editing_host(n));
            let mut p = Paragraph { segments: host.map(|_| Vec::new()), ..Default::default() };
            for &id in ids {
                self.runs(id, HighlightStyle::default(), &mut p);
            }
            // `text-shadow`: the text again under it, offset, all in the shadow's color.
            let parent = self.tree.get(ids[0]).parent;
            let shadow = std::iter::successors(parent, |&n| self.tree.get(n).parent)
                .find_map(|n| self.styles.get(&n)?.text_shadow)
                .flatten();
            let copy = shadow.and_then(|_| {
                let mut copy = p.clone();
                copy.highlights.iter_mut().for_each(|(_, h)| h.color = None);
                copy.finish()
            });
            let segments = p.segments.take();
            // `::selection`'s text color: the selected ranges take it over their runs' color.
            if let Some(host) = host
                && let Some(color) = self.styles.get(&host).and_then(|c| c.selection).and_then(|s| s.0)
                && let Some(segments) = &segments
            {
                let ranges = self.edit.marks(host, segments).ranges;
                p.recolor(&ranges, color);
            }
            let p = p.finish()?;
            let p = match (host, segments) {
                (Some(host), Some(segments)) => self.editable_text(host, ids[0], p, segments),
                _ => p.into_any_element(),
            };
            let p = match (shadow, copy) {
                (Some((color, x, y)), Some(copy)) => {
                    let mut under = div().absolute().left(px(x)).top(px(y)).size_full().child(copy);
                    under.style().text = Some(TextStyleRefinement { color: Some(color), ..Default::default() });
                    div().relative().child(under).child(p).into_any_element()
                }
                _ => p.into_any_element(),
            };
            // gpui's runs share one font size and family, the block's; a line that is one span of
            // its own size (the 404 page's `text-[10rem]` digits) or family takes the span's.
            if let [only] = ids
                && let Some(text) = self.styles.get(only).and_then(|c| c.base.text.clone())
                && (text.font_size.is_some() || text.font_family.is_some())
            {
                let mut line = div().child(p);
                line.style().text = Some(text);
                return Some(line.into_any_element());
            }
            return Some(p.into_any_element());
        }
        // shortcut: approximates an inline formatting context; replace if inline boxes must break across lines.
        let items = self.items(ids, true, None);
        if items.is_empty() {
            return None;
        }
        let row = div().flex().flex_row().flex_wrap();
        // Boxes alone on a line sit on its strut's baseline, which `line-height` puts mid-line:
        // centered in a line at least that tall, as single-line boxes come out (a chip in a data
        // grid cell whose line height is the row's).
        let boxes = ids.iter().all(|&id| self.tree.get(id).text.is_none());
        let strut = boxes
            .then(|| self.tree.get(ids[0]).parent.and_then(|p| self.line_height(p)))
            .flatten();
        let row = match strut {
            Some(h) => row.items_center().min_h(px(h)),
            None => row.items_baseline(),
        };
        Some(row.children(items).into_any_element())
    }

    /// An editable paragraph: its layout kept for hit-testing, over the caret and selected text.
    fn editable_text(&self, host: u64, first: u64, text: StyledText, segments: Vec<Segment>) -> AnyElement {
        let layout = text.layout().clone();
        let segments = Rc::new(segments);
        let mut marks = self.edit.marks(host, &segments);
        marks.caret_color = std::iter::successors(Some(first), |&n| self.tree.get(n).parent)
            .find_map(|n| self.styles.get(&n)?.base.text.as_ref()?.color);
        marks.selection = self.styles.get(&host).and_then(|c| c.selection);
        self.editables.borrow_mut().push(editing::Para { host, layout: layout.clone(), segments });
        let marks = canvas(|_, _, _, _| {}, move |_, _, window, _| editing::paint(&layout, &marks, window))
            .absolute()
            .size_full();
        div().relative().child(marks).child(text).into_any_element()
    }

    /// Whether `id` is in editable content: inside an element whose `contenteditable` is
    /// `true`, empty or `plaintext-only`, with no `false` in between.
    fn editable(&self, id: u64) -> bool {
        editable_at(&self.tree, id)
    }

    /// The outermost editable element around `id`: it takes focus and the caret.
    fn editing_host(&self, id: u64) -> Option<u64> {
        if !self.editable(id) {
            return None;
        }
        let mut host = id;
        while let Some(parent) = self.tree.get(host).parent
            && self.editable(parent)
        {
            host = parent;
        }
        Some(host)
    }

    fn is_editing_host(&self, id: u64) -> bool {
        self.tree.editable.contains(&id) && self.editing_host(id) == Some(id)
    }

    /// Where a press at `at` puts the caret in `host`'s text.
    fn caret_at(&self, host: u64, at: gpui::Point<Pixels>) -> Option<(u64, usize)> {
        editing::hit(&self.editables.borrow(), host, at)
    }

    /// Where a key moves the caret, for the keys that need the layout: up and down a line, and to
    /// the line's ends (Home/End, ⌘← and ⌘→). JS moves it by characters and words itself.
    fn caret_move(&self, key: &str, command: bool) -> Option<(u64, usize)> {
        let (host, caret) = (self.edit.host?, self.edit.caret?);
        let mv = match (key, command) {
            ("ArrowUp", false) => editing::LineMove::Up,
            ("ArrowDown", false) => editing::LineMove::Down,
            ("Home", _) | ("ArrowLeft", true) => editing::LineMove::Start,
            ("End", _) | ("ArrowRight", true) => editing::LineMove::End,
            _ => return None,
        };
        editing::line_target(&self.editables.borrow(), host, caret, mv)
    }

    /// The line height text in `id` gets, in px: set there or inherited, a factor of the font
    /// size there (`normal` is 1.2). `None` if nothing sets one.
    fn line_height(&self, id: u64) -> Option<f32> {
        let texts = || {
            std::iter::successors(Some(id), |&a| self.tree.get(a).parent)
                .filter_map(|a| self.styles.get(&a)?.base.text.as_ref())
        };
        let to_px = |l: &AbsoluteLength| match l {
            AbsoluteLength::Pixels(p) => f32::from(*p),
            AbsoluteLength::Rems(r) => r.0 * REM,
        };
        match texts().find_map(|t| t.line_height)? {
            DefiniteLength::Absolute(l) => Some(to_px(&l)),
            DefiniteLength::Fraction(f) => {
                let font = texts().find_map(|t| t.font_size).map_or(REM, |l| to_px(&l));
                Some(f * font)
            }
            DefiniteLength::Calc(..) | DefiniteLength::Expr(_) => None,
        }
    }

    /// Elements as boxes, with adjacent text nodes (React splits `a {b} c`) merged into one paragraph.
    /// In a line box (`spaces`), whitespace next to an element is kept as a space, as browsers do.
    fn items(&self, ids: &[u64], spaces: bool, list: Option<(u64, &Runs)>) -> Vec<AnyElement> {
        let space = || StyledText::new(" ").into_any_element();
        let mut items = Vec::new();
        let mut text = Paragraph::default();
        let mut trailing_space = false;
        let mut out_of_flow = Vec::new();
        let (mut i, mut next_run) = (0, 0);
        while i < ids.len() {
            let id = ids[i];
            i += 1;
            match &self.tree.get(id).text {
                Some(t) => {
                    if spaces
                        && text.text.is_empty()
                        && !items.is_empty()
                        && t.starts_with(char::is_whitespace)
                    {
                        items.push(space());
                    }
                    text.push(&self.cased(id, t), self.ws(id), HighlightStyle::default());
                    trailing_space = t.ends_with(char::is_whitespace);
                }
                None if self.tree.get(id).tag == "br" => text.line_break(None),
                None => {
                    let had_text = !text.text.is_empty();
                    items.extend(
                        std::mem::take(&mut text)
                            .finish()
                            .map(IntoElement::into_any_element),
                    );
                    if spaces && had_text && trailing_space {
                        items.push(space());
                    }
                    trailing_space = false;
                    let position = self.styles.get(&id).and_then(|s| s.base.position);
                    let z = self.styles.get(&id).and_then(|s| s.z_index).unwrap_or(0);
                    if position == Some(gpui::Position::Absolute) {
                        // Out of flow: painted over the in-flow items, in z-index order, as in
                        // block flow (an input's icon before it in the tree, `z-10`).
                        out_of_flow.extend(self.build(id).map(|el| (z, el)));
                        continue;
                    }
                    if position == Some(gpui::Position::Relative) {
                        out_of_flow.sort_by_key(|(z, _)| *z);
                        let below = out_of_flow.partition_point(|(oz, _)| *oz <= z);
                        items.extend(out_of_flow.drain(..below).map(|(_, el)| el));
                    }
                    if let Some((spacer, end)) = self.culled(list, &mut next_run, i - 1, ids) {
                        items.push(spacer);
                        i = end;
                        continue;
                    }
                    items.extend(self.build(id));
                    self.in_list.set(None);
                }
            }
        }
        items.extend(text.finish().map(IntoElement::into_any_element));
        out_of_flow.sort_by_key(|(z, _)| *z);
        items.extend(out_of_flow.into_iter().map(|(_, el)| el));
        items
    }

    /// Text, or a plain `display: inline` element whose content is also phrasing.
    fn is_phrasing(&self, id: u64) -> bool {
        let node = self.tree.get(id);
        if node.is_text() {
            return true;
        }
        let Some(c) = self.styles.get(&id) else {
            return true;
        };
        c.disp == Disp::None
            || (c.disp == Disp::Inline
                // Out-of-flow boxes (e.g. `sr-only`) aren't part of the line's text.
                && c.base.position != Some(gpui::Position::Absolute)
                && !node.props.listens("click")
                && !matches!(node.tag.as_str(), "input" | "textarea" | "img")
                && c.hover.is_none()
                && self.kids(id).into_iter().all(|ch| self.is_phrasing(ch)))
    }

    /// A text node's text under its element's `text-transform`.
    fn cased<'a>(&self, id: u64, text: &'a str) -> std::borrow::Cow<'a, str> {
        let parent = self.tree.get(id).parent.and_then(|p| self.styles.get(&p));
        parent.map_or(text.into(), |c| c.case.apply(text))
    }

    /// A text node's `white-space`, its element's.
    fn ws(&self, id: u64) -> Ws {
        let parent = self.tree.get(id).parent.and_then(|p| self.styles.get(&p));
        parent.map_or(Ws::Collapse, |c| c.ws)
    }

    fn runs(&self, id: u64, style: HighlightStyle, p: &mut Paragraph) {
        let node = self.tree.get(id);
        if let Some(text) = &node.text {
            p.push_node(Some(id), &self.cased(id, text), self.ws(id), style);
            return;
        }
        let Some(c) = self.styles.get(&id) else {
            return;
        };
        if c.disp == Disp::None {
            return;
        }
        if node.tag == "br" {
            return p.line_break(Some(id));
        }
        let style = c
            .base
            .text
            .as_ref()
            .map_or(style, |t| style.highlight(highlight(t)));
        for child in self.kids(id) {
            self.runs(child, style, p);
        }
    }

    /// A list item's marker text: `list-style-type` set here or inherited (`disc` initially),
    /// numbered by the list items before it, from the list's `start`; and whether it is inside.
    fn marker(&self, id: u64) -> Option<(String, bool)> {
        if !self.styles.get(&id)?.list.item {
            return None;
        }
        let up = || std::iter::successors(Some(id), |&n| self.tree.get(n).parent).filter_map(|n| self.styles.get(&n));
        let marker = up().find_map(|s| s.list.marker.clone()).unwrap_or(crate::css::props::Marker::Disc);
        let inside = up().find_map(|s| s.list.inside).unwrap_or(false);
        let parent = self.tree.get(id).parent?;
        let start = self.tree.get(parent).props.attrs.get("start").and_then(|v| v.trim().parse().ok()).unwrap_or(1);
        let before = self
            .kids(parent)
            .into_iter()
            .take_while(|&k| k != id)
            .filter(|k| self.styles.get(k).is_some_and(|s| s.list.item && s.disp != Disp::None))
            .count() as i32;
        let value = self.tree.get(id).props.attrs.get("value").and_then(|v| v.trim().parse().ok());
        let mut label = marker.label(value.unwrap_or(start + before))?;
        // `::marker { content: "…" }` re-labels the marker, as in a browser.
        if let Some(c) = self.styles.get(&id)
            && let Some(m) = &c.marker
            && let Some(content) = &m.content
        {
            label = content.clone();
        }
        Some((label, inside))
    }

    /// Inline text in `id` that one gpui text can't draw: another font size or family, raised
    /// or lowered (`sub`, `super`), or in a span with a box of its own (a background, padding
    /// or border). Inside editable content a font difference alone never counts (see
    /// `font_needs_words`): the runs path keeps the caret working, in the wrong font.
    fn needs_words(&self, id: u64) -> bool {
        use crate::css::props::VAlign;
        let node = self.tree.get(id);
        let Some(c) = self.styles.get(&id) else {
            return false;
        };
        if node.is_text() || c.disp == Disp::None {
            return false;
        }
        matches!(c.table.valign, Some(VAlign::Sub | VAlign::Super | VAlign::Middle | VAlign::Raise(_)))
            || inline_box(&c.base)
            || font_needs_words(&self.styles, &self.tree, id)
            || self.kids(id).into_iter().any(|k| self.needs_words(k))
    }

    /// Phrasing that one gpui text can't draw (see `needs_words`): each word is its own box in a
    /// wrapping row, on a shared baseline, so lines still break between words. A span's box
    /// paints behind its words, its start and end edges on its first and last.
    fn word_boxes(&self, ids: &[u64]) -> AnyElement {
        use crate::css::props::VAlign;
        fn walk(r: &Root, id: u64, parent: &WordSegment, out: &mut Vec<WordSegment>) {
            let node = r.tree.get(id);
            let here = |text: String, ws: Ws, line_break: bool| WordSegment {
                text,
                style: parent.style.clone(),
                shift: parent.shift,
                boxes: parent.boxes.clone(),
                ws,
                line_break,
            };
            if let Some(text) = &node.text {
                return out.push(here(r.cased(id, text).into_owned(), r.ws(id), false));
            }
            let Some(c) = r.styles.get(&id) else { return };
            if c.disp == Disp::None {
                return;
            }
            if node.tag == "br" {
                return out.push(here("\n".into(), Ws::Preserve, true));
            }
            let mut seg = here(String::new(), parent.ws, false);
            if let Some(t) = &c.base.text {
                seg.style.refine(t);
            }
            let parent_px = node.parent.map_or(REM, |p| r.font_of(p).0.map_or(REM, |l| f32::from(l.to_pixels(px(REM)))));
            seg.shift += match c.table.valign {
                Some(VAlign::Sub) => 0.2 * parent_px,
                Some(VAlign::Super) => -0.34 * parent_px,
                // shortcut: `middle` aligns the box's middle with the baseline plus half the
                // parent's x-height; a constant lift approximates it for text-sized boxes.
                // `top`/`bottom` need the line box's edges, which wrapping rows don't track —
                // they draw on the baseline.
                Some(VAlign::Middle) => -0.25 * parent_px,
                Some(VAlign::Raise(v)) => -v,
                _ => 0.0,
            };
            if inline_box(&c.base) {
                seg.boxes.push(id);
            }
            for k in r.kids(id) {
                walk(r, k, &seg, out);
            }
        }
        let mut segments = Vec::new();
        let root = WordSegment {
            text: String::new(),
            style: TextStyleRefinement::default(),
            shift: 0.0,
            boxes: Vec::new(),
            ws: Ws::Collapse,
            line_break: false,
        };
        for &id in ids {
            walk(self, id, &root, &mut segments);
        }
        // Words with the space after them; `None` ends the row (a hard newline or `<br>`).
        let words = split_words(segments);
        let (mut first, mut last) = (HashMap::new(), HashMap::new());
        for (i, w) in words.iter().enumerate() {
            for &b in w.iter().flat_map(|w| &w.boxes) {
                first.entry(b).or_insert(i);
                last.insert(b, i);
            }
        }
        let items = words.into_iter().enumerate().map(|(i, w)| {
            // A full-width empty box ends the row.
            let Some(w) = w else {
                return div().w_full().h_0().into_any_element();
            };
            let mut el = div().flex_none().relative().child(StyledText::new(w.text));
            let s = el.style();
            s.text = Some(w.style);
            if w.shift != 0.0 {
                s.inset.top = Some(px(w.shift).into());
            }
            for b in &w.boxes {
                let c = &self.styles[b].base;
                s.background = c.background.clone().or(s.background.take());
                s.border_color = c.border_color.or(s.border_color);
                // Vertical padding and borders paint around the line without moving it.
                let (top, bottom) = (c.padding.top, c.padding.bottom);
                s.padding.top = top;
                s.padding.bottom = bottom;
                s.margin.top = top.map(|t| negate(t).into());
                s.margin.bottom = bottom.map(|b| negate(b).into());
                s.border_widths.top = c.border_widths.top;
                s.border_widths.bottom = c.border_widths.bottom;
                if first[b] == i {
                    s.padding.left = c.padding.left;
                    s.border_widths.left = c.border_widths.left;
                    s.corner_radii.top_left = c.corner_radii.top_left;
                    s.corner_radii.bottom_left = c.corner_radii.bottom_left;
                    s.margin.left = c.margin.left;
                }
                if last[b] == i {
                    s.padding.right = c.padding.right;
                    s.border_widths.right = c.border_widths.right;
                    s.corner_radii.top_right = c.corner_radii.top_right;
                    s.corner_radii.bottom_right = c.corner_radii.bottom_right;
                    s.margin.right = c.margin.right;
                }
            }
            el.into_any_element()
        });
        let align = std::iter::successors(ids.first().and_then(|&i| self.tree.get(i).parent), |&n| self.tree.get(n).parent)
            .find_map(|n| self.styles.get(&n)?.base.text.as_ref()?.text_align);
        let row = div().flex().flex_row().flex_wrap().items_baseline();
        let row = match align {
            Some(gpui::TextAlign::Center) => row.justify_center(),
            Some(gpui::TextAlign::Right) => row.justify_end(),
            _ => row,
        };
        row.children(items).into_any_element()
    }

    /// The font size and family in effect at `id`: the nearest ones set at or above it.
    fn font_of(&self, id: u64) -> (Option<AbsoluteLength>, Option<SharedString>) {
        font_at(&self.styles, &self.tree, id)
    }
}

/// The font size and family in effect at `id`: the nearest ones set at or above it.
fn font_at(
    styles: &IdMap<Rc<Computed>>,
    tree: &Tree,
    id: u64,
) -> (Option<AbsoluteLength>, Option<SharedString>) {
    let texts = std::iter::successors(Some(id), |&n| tree.get(n).parent)
        .filter_map(|n| styles.get(&n)?.base.text.as_ref());
    let size = texts.clone().find_map(|t| t.font_size);
    (size, texts.into_iter().find_map(|t| t.font_family.clone()))
}

/// Whether `id` is in editable content: inside an element whose `contenteditable` is
/// `true`, empty or `plaintext-only`, with no `false` in between.
fn editable_at(tree: &Tree, id: u64) -> bool {
    if tree.editable.is_empty() {
        return false;
    }
    for n in std::iter::successors(Some(id), |&n| tree.nodes.get(&n)?.parent) {
        if !tree.editable.contains(&n) {
            continue;
        }
        let value = tree.get(n).props.attrs.get("contenteditable").map(|v| v.to_ascii_lowercase());
        match value.as_deref() {
            Some("false") => return false,
            Some("inherit") | None => {}
            Some(v) => return matches!(v, "" | "true" | "plaintext-only"),
        }
    }
    false
}

/// Whether `id`'s font size or family differing from its parent's sends its paragraph to
/// word boxes (see `Root::needs_words`). Inside editable content it never does, for size
/// any more than family: word boxes don't register text layout positions, so splitting for
/// a font breaks caret placement and selection, while the runs path only draws the span in
/// the paragraph's font. Editing capability wins over font fidelity there.
fn font_needs_words(styles: &IdMap<Rc<Computed>>, tree: &Tree, id: u64) -> bool {
    !editable_at(tree, id) && inline_font_differs(styles, tree, id)
}

/// Whether `id` sets a font size or family differing from its parent's (the in-effect ones,
/// so redeclaring the same value does not count): inline text one gpui paragraph cannot draw
/// in two fonts at once (see `Root::needs_words`).
fn inline_font_differs(styles: &IdMap<Rc<Computed>>, tree: &Tree, id: u64) -> bool {
    let Some(t) = styles.get(&id).and_then(|c| c.base.text.as_ref()) else {
        return false;
    };
    if t.font_size.is_none() && t.font_family.is_none() {
        return false;
    }
    let Some(parent) = tree.get(id).parent else {
        return false;
    };
    let (size, family) = font_at(styles, tree, id);
    let (parent_size, parent_family) = font_at(styles, tree, parent);
    (t.font_size.is_some() && size != parent_size) || (t.font_family.is_some() && family != parent_family)
}

/// One run of phrasing content for `Root::word_boxes`: text with the style, sub/super shift
/// and inline boxes (`boxes`, outermost first) it sits in, its element's `white-space`, and
/// whether it is a `<br>` (a hard line break rather than text).
struct WordSegment {
    text: String,
    style: TextStyleRefinement,
    shift: f32,
    boxes: Vec<u64>,
    ws: Ws,
    line_break: bool,
}

/// `segments` split into word boxes with the space after each word; `None` ends a line.
/// Whitespace follows each segment's `white-space`: collapsed runs become one space (and a
/// newline is just whitespace) under `Collapse`; newlines are hard breaks with other runs
/// still collapsed under `Lines` (the space before a newline is trimmed, as paragraphs do);
/// and under `Preserve` (`pre`/`pre-wrap`) newlines break too, while leading, trailing and
/// consecutive spaces and tabs are kept verbatim — as indentation boxes at a line's start
/// and appended to the word before them mid-line. A space past a span's end (different
/// `boxes`) is its own box outside that span, whatever the mode. A `<br>` always breaks.
fn split_words(segments: Vec<WordSegment>) -> Vec<Option<WordSegment>> {
    let mut words: Vec<Option<WordSegment>> = Vec::new();
    for seg in segments {
        if seg.line_break {
            words.push(None);
            continue;
        }
        let mut rest = seg.text.as_str();
        while !rest.is_empty() {
            let c = rest.chars().next().unwrap();
            if seg.ws != Ws::Collapse && (c == '\n' || c == '\r') {
                if seg.ws == Ws::Lines
                    && let Some(Some(last)) = words.last_mut()
                {
                    let len = last.text.trim_end_matches([' ', '\t']).len();
                    last.text.truncate(len);
                }
                if seg.ws == Ws::Lines && matches!(words.last(), Some(Some(w)) if w.text.is_empty()) {
                    words.pop();
                }
                words.push(None);
                rest = &rest[c.len_utf8()..];
                if c == '\r' && rest.starts_with('\n') {
                    rest = &rest[1..];
                }
                continue;
            }
            if c.is_whitespace() {
                // A run of whitespace, stopping at a hard newline in the keeping modes.
                let end = rest
                    .char_indices()
                    .find(|&(_, ch)| {
                        !ch.is_whitespace() || (seg.ws != Ws::Collapse && (ch == '\n' || ch == '\r'))
                    })
                    .map_or(rest.len(), |(i, _)| i);
                let run = &rest[..end];
                let at_line_start = matches!(words.last(), None | Some(None));
                match seg.ws {
                    Ws::Preserve if at_line_start => words.push(Some(WordSegment {
                        text: run.to_owned(),
                        style: seg.style.clone(),
                        shift: seg.shift,
                        boxes: seg.boxes.clone(),
                        ws: seg.ws,
                        line_break: false,
                    })),
                    // Within the same spans, the spaces end the word before; past a span's
                    // end, they are outside the span's box.
                    Ws::Preserve if matches!(words.last(), Some(Some(w)) if w.boxes == seg.boxes) => {
                        if let Some(Some(w)) = words.last_mut() {
                            w.text.push_str(run);
                        }
                    }
                    Ws::Preserve => words.push(Some(WordSegment {
                        text: run.to_owned(),
                        style: seg.style.clone(),
                        shift: 0.0,
                        boxes: Vec::new(),
                        ws: seg.ws,
                        line_break: false,
                    })),
                    // Collapse and Lines: one space for the run, none at all at a line's
                    // start or right after a collapsed space in the word before.
                    _ if !at_line_start && matches!(words.last(), Some(Some(w)) if !w.text.ends_with(' ')) => {
                        if matches!(words.last(), Some(Some(w)) if w.boxes == seg.boxes) {
                            if let Some(Some(w)) = words.last_mut() {
                                w.text.push(' ');
                            }
                        } else {
                            words.push(Some(WordSegment {
                                text: " ".into(),
                                style: seg.style.clone(),
                                shift: 0.0,
                                boxes: Vec::new(),
                                ws: seg.ws,
                                line_break: false,
                            }));
                        }
                    }
                    _ => {}
                }
                rest = &rest[end..];
                continue;
            }
            let end = rest
                .char_indices()
                .find(|&(_, ch)| ch.is_whitespace())
                .map_or(rest.len(), |(i, _)| i);
            words.push(Some(WordSegment {
                text: rest[..end].to_owned(),
                style: seg.style.clone(),
                shift: seg.shift,
                boxes: seg.boxes.clone(),
                ws: seg.ws,
                line_break: false,
            }));
            rest = &rest[end..];
        }
    }
    words
}

/// Typing into editable content: the IME reads the caret's text node, and what it inserts goes to
/// JS (`textinput`, `composition`), which edits the DOM and sends the new selection back.
impl gpui::EntityInputHandler for Root {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.tree.nodes.get(&self.edit.caret?.0)?.text.as_ref()?.encode_utf16().collect();
        // Both ends inside the node's UTF-16 units, in order: a range made against older text
        // must not slice past (or backwards through) the current one.
        let (lo, hi) = (range.start.min(range.end), range.start.max(range.end));
        let range = lo.min(units.len())..hi.min(units.len());
        adjusted.replace(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<gpui::UTF16Selection> {
        let (node, offset) = self.edit.caret?;
        // The caret node's UTF-16 length, so a selection sent against older text stays inside it.
        let len = self.tree.nodes.get(&node).and_then(|n| n.text.as_ref()).map_or(0, |t| t.encode_utf16().count());
        let clamp = |o: usize| o.min(len);
        // What is selected in the caret's node, when the selection is all in it.
        let range = match self.edit.ranges.as_slice() {
            [(n, a, b)] if *n == node => clamp(*a).min(clamp(*b))..clamp(*a).max(clamp(*b)),
            _ => clamp(offset)..clamp(offset),
        };
        Some(gpui::UTF16Selection { range, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.clone()?;
        // Marked text lives in the caret's node: keep the range the platform sees inside it.
        let len = self.edit.caret.and_then(|(n, _)| self.tree.get(n).text.as_ref()).map_or(0, |t| t.encode_utf16().count());
        let (lo, hi) = (marked.start.min(marked.end).min(len), marked.start.max(marked.end).min(len));
        Some(lo..hi)
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, _: &mut Context<Self>) {
        let Some(host) = self.edit.host else { return };
        // A replacement range outside a composition: an accent picked for the letter before.
        let replace = range.filter(|_| self.marked.is_none()).map(|r| [r.start, r.end]);
        self.marked = None;
        self.bridge.event(host, "textinput", json!({ "text": text, "replace": replace }));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        let Some(host) = self.edit.host else { return };
        let start = (self.marked.as_ref().map(|m| m.start))
            .or(range.map(|r| r.start))
            .or(self.edit.caret.map(|c| c.1))
            .unwrap_or(0);
        self.marked = Some(start..start + text.encode_utf16().count());
        self.bridge.event(host, "composition", json!({ "text": text }));
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        editing::caret_bounds(&self.editables.borrow(), self.edit.caret?)
    }

    fn character_index_for_point(&mut self, _: gpui::Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Rebuilt below as `boxed` walks the tree: whether anything listens for `wheel`
        // decides whether capture snapshots scroll offsets for cancelable wheels.
        self.reported.any_wheel.set(false);
        // Likewise for the clipboard events, rebuilt as `boxed` walks the tree: the fields
        // share this cell, so their copy/paste/cut defer to JS exactly while listeners exist.
        self.clipboard_listening.set(false);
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
        let size = window.viewport_size();
        let env = Env {
            width: size.width.into(),
            height: size.height.into(),
            dark: dark_appearance(window.appearance()),
        };
        let resized = std::mem::take(&mut *self.resized_containers.borrow_mut());
        if !resized.is_empty() {
            self.changes.props.extend(resized);
            self.dirty = true;
        }
        // JS's `matchMedia("(prefers-color-scheme: dark)")`, from the first frame on.
        if self.env.map(|e| e.dark) != Some(env.dark) {
            self.bridge
                .event(HTML, "appearance", json!({ "dark": env.dark }));
        }
        // `@media`-gated faces deferred until the window was known, and faces a resize now
        // matches, register before this frame's restyle shapes text with them.
        if self.env != Some(env) {
            self.register_fonts(cx, Some(env));
        }
        if self.dirty || self.env != Some(env) {
            self.sync_inputs(window, cx);
            self.sync_ranges(window, cx);
            self.apply_pending_selections(cx);
            if self.env != Some(env) {
                self.style_cache = StyleCache::default();
                self.changes.all = true;
            }
            let changes = std::mem::take(&mut self.changes);
            if !changes.is_empty() {
                // What transitioning elements show now, so a restyle that changes them (a class
                // or attribute flip, the theme) transitions from there, as in a browser. Elements
                // whose props changed too: a transition can arrive with the change it animates
                // (vaul ends a drag with `transition: none` and sets one with the new transform).
                let changed: IdSet = changes.props.iter().copied().collect();
                let before: Vec<(u64, Look, Look)> = changed
                    .union(&self.transitioning)
                    .filter_map(|&id| Some((id, self.styles.get(&id)?)))
                    .map(|(id, c)| {
                        (
                            id,
                            Look::of(&self.shown(id, c)).resolved(c.color),
                            Look::of(self.target(id, c)).resolved(c.color),
                        )
                    })
                    .collect();
                self.remove_freed_styles(&changes.gone);
                let (cache, text) = (&self.font_ch, cx.text_system());
                // One family at a time, as stylesheets name them: listing every installed family
                // up front took ~450ms of launch.
                let fonts = &|f: &str| {
                    *cache.borrow_mut().entry(f.to_owned()).or_insert_with(|| {
                        let id = text.font_id(&gpui::font(f.to_owned())).ok()?;
                        Some(text.advance(id, px(100.0), '0').map_or(0.5, |s| f32::from(s.width) / 100.0))
                    })
                };
                let restyled = gpui::profile::time("restyle", || {
                    restyle_in_place(
                        &self.tree,
                        &self.sheet,
                        &env,
                        fonts,
                        &self.style_cache,
                        &self.container_sizes.borrow(),
                        &mut self.styles,
                        &changes,
                    )
                });
                let mut cull = self.cull.borrow_mut();
                if changes.all {
                    cull.kids.clear();
                }
                cull.invalidate(&self.tree, restyled.changed, &|n| {
                    self.flows(n) && self.cullable(n)
                });
                for id in &changes.gone {
                    cull.kids.remove(id);
                    cull.lists.remove(id);
                }
                drop(cull);
                let styles = &self.styles;
                self.container_sizes
                    .borrow_mut()
                    .retain(|id, _| styles.get(id).is_some_and(|c| c.container));
                if changes.all {
                    self.track_all_styles();
                } else {
                    let ids = restyled.visited.into_iter().chain(changes.gone);
                    for id in ids {
                        self.track_style(id);
                    }
                }
                let now = Instant::now();
                for (id, shown, old_target) in before {
                    let Some((c, tr)) = self
                        .styles
                        .get(&id)
                        .and_then(|c| Some((c, c.transition.as_ref()?)))
                    else {
                        continue;
                    };
                    if old_target.moves(&Look::of(self.target(id, c)).resolved(c.color), tr) {
                        self.states.entry(id).or_default().changed = Some((now, shown));
                    }
                }
            }
            self.env = Some(env);
            self.dirty = false;
        }
        if let Some(target) = self.pending_focus.take() {
            self.apply_focus(target, window, cx);
        }
        self.poll_media(window);
        for image in self.stale_images.drain(..) {
            let _ = window.drop_image(image);
        }
        self.animating.set(false);
        self.scale.set(window.scale_factor());
        self.frame.set(self.frame.get() + 1);
        self.cull.borrow_mut().frame = self.frame.get();
        let focused = self
            .states
            .iter()
            .filter(|(_, s)| s.focused)
            .map(|(&id, _)| id);
        // gpui reports focus a frame late; an input it has focused already must stay rendered,
        // or gpui finds the focus gone and blurs it.
        let native = self
            .inputs
            .iter()
            .filter(|(_, i)| i.focus.is_focused(window))
            .map(|(&id, _)| id)
            .chain(self.ranges.iter().filter(|(_, r)| r.focus.is_focused(window)).map(|(&id, _)| id));
        let keep: Vec<u64> = focused
            .chain(native)
            .chain(self.hovered.borrow().iter().copied())
            .chain(std::mem::take(&mut *self.animated.borrow_mut()))
            .chain(self.js_focused)
            .chain(self.open_select)
            .chain(self.svg_hover.iter().copied())
            .chain(self.reported.down_target.get())
            .collect();
        self.keep = cull::with_ancestors(&self.tree, keep);
        // Containing blocks to measure this draw: the fixed boxes' transformed ancestors.
        {
            let wanted: IdSet = self
                .styles
                .iter()
                .filter(|(_, c)| c.fixed && c.disp != Disp::None)
                .filter_map(|(&id, _)| self.fixed_containing_block(id))
                .collect();
            let mut blocks = self.containing_blocks.borrow_mut();
            blocks.retain(|id, _| wanted.contains(id));
            for id in wanted {
                blocks.entry(id).or_insert(None);
            }
        }
        self.editables.borrow_mut().clear();
        let page = gpui::profile::time("build", || self.build(HTML))
            .unwrap_or_else(|| div().into_any_element());
        let layers = gpui::profile::time("build", || self.fixed_layers());
        // Images this frame didn't draw (an animation's past frames) give back their GPU memory.
        let frame = self.frame.get();
        self.svgs.borrow_mut().retain(|_, (image, drawn)| {
            let keep = drawn.get() == frame;
            if let (false, Some(image)) = (keep, image) {
                let _ = window.drop_image(image.clone());
            }
            keep
        });
        // Changed SVGs drawn off the UI thread, one at a time each: when its layers are ready it
        // shows them, and the next frame starts on that SVG's newest markup if it moved on meanwhile.
        for (id, layers, all) in self.svg_jobs.take() {
            if !self.svg_drawing.borrow_mut().insert(id) {
                continue;
            }
            let rasterize = self.rasterize.clone();
            let drawing = cx.background_executor().spawn(async move {
                let images: Vec<_> = layers.iter().map(|m| rasterize_svg(&rasterize, m)).collect();
                layers.into_iter().zip(images).collect::<Vec<_>>()
            });
            cx.spawn(async move |this, cx| {
                let drawn = drawing.await;
                let _ = this.update(cx, |root, cx| {
                    root.svg_drawing.borrow_mut().remove(&id);
                    let mut svgs = root.svgs.borrow_mut();
                    for (markup, image) in drawn {
                        svgs.insert(markup, (image, Cell::new(root.frame.get())));
                    }
                    // The newest picture drawn shows until the next is, even if the svg moved on
                    // meanwhile (an animation's next frame), rather than the one before it.
                    // (Not for an svg freed meanwhile, which `svg_shown` dropped.)
                    let mut shown = root.svg_shown.borrow_mut();
                    if shown.contains_key(&id) && all.iter().all(|m| svgs.contains_key(m)) {
                        shown.insert(id, all);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        let (down, up, pressed, moved, wheel) = (
            self.reported.clone(),
            self.reported.clone(),
            self.reported.clone(),
            self.reported.clone(),
            self.reported.clone(),
        );
        let (this, bridge) = (self.this.clone(), self.bridge.clone());
        let (wheel_pending_cap, scrolls_cap) = (self.wheel_pending.clone(), self.scrolls.clone());
        let (bridge_up, bridge_move) = (self.bridge.clone(), self.bridge.clone());
        let bridge_present = self.bridge.clone();
        // `document`'s view of the mouse: window-level listeners, so boxes that block the pointer
        // (overlays) can't hide events from it. Registered first, they see every event first in
        // the capture phase and last in the bubble phase.
        // A focused editing host's typed and composed text comes to `Root` (see `EntityInputHandler`).
        let typing = self
            .js_focused
            .filter(|&id| self.is_editing_host(id))
            .and_then(|_| self.this.upgrade())
            .map(|root| (self.edit_focus.clone(), root));
        let document = canvas(
            |_, _, _, _| {},
            move |bounds, _, window, cx| {
                if let Some((focus, root)) = typing {
                    window.handle_input(&focus, gpui::ElementInputHandler::new(bounds, root), cx);
                }
                window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| match phase {
                    DispatchPhase::Capture => {
                        down.keyboard.set(false);
                        down.down.set(false);
                        down.down_target.set(None);
                        down.on_select.set(false);
                        down.region.set(false);
                        down.context.set(false);
                        down.editing.set(false);
                        // `document` hears every press (Radix dismisses on outside presses). JS
                        // tells it right after an element's own events; ones no element reported
                        // are sent here once the press has gone everywhere.
                        let (down, bridge) = (down.clone(), bridge.clone());
                        window.defer(cx, move |window, _| {
                            if !down.down.get() {
                                let target = down.down_target.get();
                                bridge.document_from(window, target, target, &["pointerdown", "mousedown"]);
                            }
                        });
                    }
                    // A press that gets here missed every input: blur, as a browser does.
                    DispatchPhase::Bubble => {
                        if pressed.editing.get() {
                            return;
                        }
                        window.blur();
                        let _ = this.update(cx, |root, cx| {
                            root.blur_inputs(cx);
                            // Editable content loses focus to a press outside it; JS hears it.
                            if let Some(host) = root.js_focused.filter(|&id| root.is_editing_host(id)) {
                                root.js_focused = None;
                                root.bridge.event(host, "blur", json!({}));
                            }
                            // A press outside an open select's list dismisses it.
                            if !pressed.on_select.get() && root.open_select.take().is_some() {
                                cx.notify();
                            }
                        });
                    }
                });
                let bridge = bridge_up;
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    up.up.set(false);
                    up.up_target.set(None);
                    up.click.set(false);
                    up.dblclick.set(false);
                    // gpui's synthetic release for an OS file drop: snapshot the
                    // paths now (dispatch clears the active drag when it ends)
                    // and report a `filedrop` submit instead of a release/click.
                    let ext_paths = cx.active_external_paths();
                    up.ext_up.set(ext_paths.is_some());
                    up.ext_hit.set(None);
                    if let Some(paths) = &ext_paths {
                        up.ext_paths.borrow_mut().replace(paths.clone());
                    }
                    let (up, bridge) = (up.clone(), bridge.clone());
                    window.defer(cx, move |window, _| {
                        if up.ext_up.get() {
                            let paths = up.ext_paths.borrow().clone().unwrap_or_default();
                            bridge.filedrop(window, "submit", &paths, up.ext_hit.get().or_else(|| up.up_target.get()));
                            up.ext_entered.set(false);
                            up.ext_paths.borrow_mut().take();
                            return;
                        }
                        let mut events = Vec::new();
                        if !up.up.get() {
                            events.extend(["pointerup", "mouseup"]);
                        }
                        // A release no element turned into a click still clicks `document`
                        // (dismiss logic listens there), even after a drag off the pressed box.
                        if !up.click.get() {
                            events.push("click");
                        }
                        // From the pressed box, with `hit` where the release actually landed:
                        // JS targets that click at their nearest common ancestor, as a browser
                        // does, so a drag off a submit button clicks the shared ancestor and
                        // does not submit, while a click there may still check a box or its
                        // label's radio when press and release share the label.
                        if !events.is_empty() {
                            bridge.document_from(window, up.down_target.get(), up.up_target.get(), &events);
                        }
                    });
                });
                // `document` tracks the pointer too (Radix keeps a tooltip open while the pointer
                // travels from its trigger to it). Moves no element reported are sent here, and
                // the flag is cleared for the next one.
                let bridge = bridge_move.clone();
                let moved_exit = moved.clone();
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    match phase {
                        // Capture runs before any element's bubble handlers: a fresh
                        // deepest-hit for this move (the recorders in `boxed` fill it).
                        DispatchPhase::Capture => {
                            moved.move_target.set(None);
                            moved.ext_hit.set(None);
                            // gpui's synthetic move for an OS file drag: snapshot
                            // its paths, and report a `filedrop` step once the
                            // recorders have named the deepest hit (deferred,
                            // like the release's document fallback above).
                            let ext_paths = cx.active_external_paths();
                            moved.ext_move.set(ext_paths.is_some());
                            if let Some(paths) = &ext_paths {
                                moved.ext_paths.borrow_mut().replace(paths.clone());
                            }
                            if ext_paths.is_some() {
                                let (moved2, bridge2) = (moved.clone(), bridge.clone());
                                window.defer(cx, move |window, _| {
                                    let paths = moved2.ext_paths.borrow().clone().unwrap_or_default();
                                    let phase = if moved2.ext_entered.replace(true) { "pending" } else { "entered" };
                                    bridge2.filedrop(window, phase, &paths, moved2.ext_hit.get().or_else(|| moved2.move_target.get()));
                                });
                            }
                        }
                        DispatchPhase::Bubble => {
                            if !moved.moved.replace(false) && !moved.ext_move.get() {
                                bridge.document_from(window, None, moved.move_target.get(), &["pointermove", "mousemove"])
                            }
                        }
                    }
                });
                // The one file-drop step gpui does not turn into a mouse event:
                // leaving the window (`Exited`). Its active drag is already
                // cleared, so just end JS's session. (Entered/Pending/Submit
                // reach the move/release listeners above instead.)
                let bridge = bridge_move.clone();
                window.on_mouse_event(move |_: &FileDropEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let (moved, bridge) = (moved_exit.clone(), bridge.clone());
                    window.defer(cx, move |window, _| {
                        let was = moved.ext_entered.replace(false);
                        moved.ext_paths.borrow_mut().take();
                        if was {
                            bridge.filedrop(window, "exited", &[], None);
                        }
                    });
                });
                let wheel = wheel.clone();
                let (wheel_pending, scrolls_cap) = (wheel_pending_cap.clone(), scrolls_cap.clone());
                window.on_mouse_event(move |_: &ScrollWheelEvent, phase, _, _| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    wheel.wheel.set(false);
                    // Snapshot before gpui's bubble-phase scroll listeners move anything:
                    // if JS cancels this wheel, the host subtracts gpui's delta again
                    // (`wheel_answer`). Only when something listens for `wheel` — otherwise
                    // no JS answer comes and scrolling must not wait on one.
                    if wheel.any_wheel.get() {
                        let seq = wheel.wheel_seq.get() + 1;
                        wheel.wheel_seq.set(seq);
                        let before = scrolls_cap
                            .borrow()
                            .iter()
                            .map(|(&id, (handle, _))| (id, handle.clone(), handle.offset()))
                            .collect();
                        let mut pending = wheel_pending.borrow_mut();
                        pending.push_back(WheelPending { seq, before });
                        while pending.len() > 128 {
                            pending.pop_front();
                        }
                    }
                });
                present_after::<MouseDownEvent>(window, &bridge_present);
                present_after::<MouseUpEvent>(window, &bridge_present);
                present_after::<MouseMoveEvent>(window, &bridge_present);
                present_after::<ScrollWheelEvent>(window, &bridge_present);
                present_after::<FileDropEvent>(window, &bridge_present);
            },
        );
        let root = div()
            .relative()
            .size_full()
            .child(document.absolute().size_full())
            .child(page)
            .children(layers)
            // Prepaints after every probe above, raised boxes' included, so a sync gets this layout's rects.
            .child({
                let this = self.this.clone();
                gpui::deferred(canvas(
                    move |_, _, window, cx| {
                        // A draw to be redone has stale rects; the redraw answers.
                        if window.redraw_pending() {
                            return;
                        }
                        let _ = this.update(cx, |root, _| {
                            root.answer_sync();
                            root.drop_garbage();
                        });
                    },
                    |_, _, _, _| {},
                ))
                .with_priority(usize::MAX)
            });
        if self.animating.get() {
            window.request_animation_frame();
        }
        root
    }
}

/// The end of each row's group, in one linear pass: `ends[r]` is just past the run of rows
/// sharing `groups[r]`. (Scanning forward from every row made a 10k-row group quadratic.)
fn table_group_ends(groups: &[Option<u64>]) -> Vec<usize> {
    let mut ends = vec![0; groups.len()];
    for r in (0..groups.len()).rev() {
        ends[r] = if r + 1 < groups.len() && groups[r + 1] == groups[r] { ends[r + 1] } else { r + 1 };
    }
    ends
}

/// Each cell's (cell, row node, row, column, colspan, rowspan), past the cells spanning down
/// from rows above. `group_ends[r]` is the end of `r`'s row group: a `rowspan` of 0 spans to
/// there, and any rowspan is clipped there, as browsers clip spans at the group boundary.
fn place_table_cells(
    rows: &[u64],
    cells: &[Vec<(u64, u16, u16)>],
    group_ends: &[usize],
) -> Vec<(u64, u64, usize, usize, usize, usize)> {
    let mut taken: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
    let mut placed = Vec::new();
    for (r, (&row, row_cells)) in rows.iter().zip(cells).enumerate() {
        let end = group_ends[r].min(rows.len()).max(r + 1);
        let mut col = 0;
        for &(cell, colspan, rowspan) in row_cells {
            while taken[r].get(col).copied().unwrap_or(false) {
                col += 1;
            }
            let cs = (colspan as usize).max(1);
            let rs = if rowspan == 0 { end - r } else { (rowspan as usize).min(end - r).max(1) };
            for line in &mut taken[r..r + rs] {
                if line.len() < col + cs {
                    line.resize(col + cs, false);
                }
                line[col..col + cs].fill(true);
            }
            placed.push((cell, row, r, col, cs, rs));
            col += cs;
        }
    }
    placed
}

/// A replaced element's natural size for what CSS leaves auto: both, or the other side at its ratio.
fn natural_size(style: &mut StyleRefinement, (width, height): (f32, f32)) {
    let auto = |l: &Option<Length>| matches!(l, None | Some(Length::Auto));
    match (auto(&style.size.width), auto(&style.size.height)) {
        (true, true) => {
            style.size.width = Some(px(width).into());
            style.size.height = Some(px(height).into());
        }
        (false, false) => {}
        _ if height > 0.0 => style.aspect_ratio = Some(width / height),
        _ => {}
    }
}

/// gpui's key name -> the DOM's `KeyboardEvent.key`.
fn dom_key(key: &str, typed: Option<&str>) -> String {
    let named = match key {
        "escape" => "Escape",
        "enter" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "space" => " ",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        _ => return typed.filter(|t| !t.is_empty()).unwrap_or(key).to_owned(),
    };
    named.to_owned()
}

/// Transparent shadows are placeholders kept for transitions; there is nothing to paint.
/// Whether a box draws nothing of its own: no background, border or shadow.
fn paints_nothing(s: &StyleRefinement) -> bool {
    let b = &s.border_widths;
    s.background
        .as_ref()
        .is_none_or(|f| f.color().is_none_or(|c| c.is_transparent()))
        && [b.top, b.right, b.bottom, b.left]
            .iter()
            .all(|w| w.is_none_or(|w| w.is_zero()))
        && [&s.box_shadow, &s.inset_shadow]
            .iter()
            .all(|v| v.as_ref().is_none_or(|v| v.iter().all(|sh| sh.color.a == 0.0)))
}

fn visible_shadows(mut s: StyleRefinement) -> StyleRefinement {
    for shadows in [&mut s.box_shadow, &mut s.inset_shadow].into_iter().flatten() {
        shadows.retain(|s| s.color.a > 0.0);
    }
    s
}

/// The `position: fixed` boxes under `id` (`fixed` is `None` for one not shown), in document order
/// with the z-index each one's layer stacks by. One inside another is still placed against the
/// window and unclipped, but stacks in that one's context, just before it: a modal's backdrop
/// above the page and under its panel.
/// shortcut: a nested fixed box paints under all of its ancestor's content, even what precedes it.
fn fixed_order(
    id: u64,
    outer: Option<i32>,
    fixed: &dyn Fn(u64) -> Option<bool>,
    z_of: &dyn Fn(u64) -> Option<i32>,
    children_of: &dyn Fn(u64) -> Vec<u64>,
    out: &mut Vec<(u64, i32)>,
) {
    let Some(is_fixed) = fixed(id) else {
        return;
    };
    let z = match is_fixed {
        true => Some(outer.unwrap_or_else(|| layer_z(id, z_of, children_of))),
        false => outer,
    };
    for kid in children_of(id) {
        fixed_order(kid, z, fixed, z_of, children_of, out);
    }
    if let (true, Some(z)) = (is_fixed, z) {
        out.push((id, z));
    }
}

/// A deferred draw's priority for a z-index, in the same order.
/// The top layer's paint priority: over every z-index.
// shortcut: modal dialogs stack in document order, not the order they were opened.
const TOP_LAYER: usize = z_priority(i32::MAX) + 1;

const fn z_priority(z: i32) -> usize {
    (z as i64 - i32::MIN as i64) as usize
}

/// The z-index a fixed layer stacks by. One without its own takes the nearest z-index inside it:
/// Radix copies its content's `getComputedStyle(content).zIndex` onto the fixed popper wrapper,
/// which gpuijs can't answer from JS, so a tooltip's `z-50` would otherwise sink below a `z-50`
/// toolbar painted before it.
fn layer_z(
    id: u64,
    z_of: &dyn Fn(u64) -> Option<i32>,
    children_of: &dyn Fn(u64) -> Vec<u64>,
) -> i32 {
    let mut queue = std::collections::VecDeque::from([id]);
    while let Some(n) = queue.pop_front() {
        if let Some(z) = z_of(n) {
            return z;
        }
        queue.extend(children_of(n));
    }
    0
}

/// The outline of a `w`×`h` box with corner radius `r`, about its center, as the renderer's
/// rotate · skew · scale transform and local translate `offset` place it.
fn box_outline(
    (w, h): (f32, f32),
    r: f32,
    deg: f32,
    (sx, sy): (f32, f32),
    (kxdeg, kydeg): (f32, f32),
    (ox, oy): (f32, f32),
) -> Vec<(f32, f32)> {
    const ARC_STEPS: usize = 6;
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let (hw, hh) = (w / 2.0 - r, h / 2.0 - r);
    // Corners clockwise from bottom-right (y points down), each an arc about its own center.
    let corners = [(hw, hh), (-hw, hh), (-hw, -hh), (hw, -hh)];
    let (sin, cos) = deg.to_radians().sin_cos();
    let (kx, ky) = (kxdeg.to_radians().tan(), kydeg.to_radians().tan());
    // rotate · skew · scale, as `css_transform` composes them in gpui.
    let a = [
        [(cos - sin * ky) * sx, (cos * kx - sin) * sy],
        [(sin + cos * ky) * sx, (sin * kx + cos) * sy],
    ];
    let mut out = Vec::with_capacity(4 * (ARC_STEPS + 1));
    for (i, (cx, cy)) in corners.into_iter().enumerate() {
        for step in 0..=ARC_STEPS {
            let angle = (i as f32 + step as f32 / ARC_STEPS as f32) * std::f32::consts::FRAC_PI_2;
            let (x, y) = (cx + r * angle.cos() + ox, cy + r * angle.sin() + oy);
            out.push((a[0][0] * x + a[0][1] * y, a[1][0] * x + a[1][1] * y));
        }
    }
    out
}

/// Whether the transform values leave every point in place (`rotate: 0`, `scale: 1`, no skew):
/// visually a no-op, so the plain render paths apply. (`fixed` positioning still treats them as
/// transforms, as CSS does — that check is `fixed_containing_block`'s, not this one.)
fn identity_transform(style: &StyleRefinement) -> bool {
    style.rotate.unwrap_or(0.0) == 0.0
        && style.scale.is_none_or(|s| s.x == 1.0 && s.y == 1.0)
        && style.skew.is_none_or(|s| s.x == 0.0 && s.y == 0.0)
}

#[cfg(test)]
mod tests {
    use super::{FontClaim, FontFace, Paragraph, WheelPending, WordSegment, appended, box_outline, claim_font_src, clip_svg_markup, counter_value, data_image, decode_base64, deepest, editable_at, file_url_path, finish_font_face, fixed_order, font_bytes, font_needs_words, inline_box, inline_font_differs, layer_z, modifiers_json, place_table_cells, reported_padding, selection_applies_now, sfnt_bytes, split_words, table_group_ends, type_is, valid_sfnt, wheel_answer, with_hit, z_priority, dark_appearance};
    use crate::css::props::Ws;
    use gpui::{AbsoluteLength, DefiniteLength, HighlightStyle, Length, Modifiers, StyleRefinement, px, rems};

    #[test]
    fn input_types_read_case_insensitively_and_selections_wait_for_a_synced_field() {
        use crate::protocol::Props;
        let with_type = |t: &str| Props {
            attrs: [("type".to_string(), t.to_string())].into(),
            ..Default::default()
        };
        // HTML enumerated types are ASCII case-insensitive, everywhere they are checked.
        assert!(type_is(&with_type("range"), "range"));
        assert!(type_is(&with_type("Range"), "range"));
        assert!(type_is(&with_type(" RANGE "), "range"));
        assert!(type_is(&with_type("Checkbox"), "checkbox"));
        assert!(type_is(&with_type("SUBMIT"), "submit"));
        assert!(!type_is(&with_type("text"), "range"));
        assert!(!type_is(&Props::default(), "range"));

        // A selection write applies at once only to an entity synced from the tree's
        // current props: a newly mounted field (no entity) and a field whose value a
        // just-arrived commit changed (stale entity) must wait for `sync_inputs`.
        let fresh = Props { value: Some("new".into()), ..with_type("text") };
        let stale = Props { value: Some("old".into()), ..with_type("text") };
        assert!(selection_applies_now(Some(&fresh), Some(&fresh)));
        assert!(!selection_applies_now(Some(&stale), Some(&fresh)), "stale text would clamp the write wrongly");
        assert!(!selection_applies_now(None, Some(&fresh)), "a newly mounted field has no entity yet");
        assert!(!selection_applies_now(Some(&fresh), None));
    }

    #[test]
    fn pointer_payloads_carry_modifiers_and_the_deepest_hit() {
        // The host shape JS reads for drag negotiation / ordinary handlers.
        let mods = Modifiers { control: true, shift: true, alt: false, platform: true, function: false };
        assert_eq!(modifiers_json(&mods), serde_json::json!({ "ctrlKey": true, "metaKey": true, "shiftKey": true, "altKey": false }));
        assert_eq!(modifiers_json(&Modifiers::default()), serde_json::json!({ "ctrlKey": false, "metaKey": false, "shiftKey": false, "altKey": false }));
        // `hit` is present only when a recorder saw an element under the pointer,
        // and a wired reporter falls back to itself when none did.
        assert_eq!(with_hit(serde_json::json!({ "clientX": 1 }), Some(7))["hit"], serde_json::json!(7));
        assert!(with_hit(serde_json::json!({}), None).get("hit").is_none());
        assert_eq!(deepest(Some(7), 3), 7);
        assert_eq!(deepest(None, 3), 3);
    }

    #[test]
    fn a_canceled_wheel_undoes_only_its_own_scroll() {
        use gpui::ScrollHandle;
        use std::collections::VecDeque;
        // gpui offsets are negative down/right; a container scrolled −100 then −50 more.
        let handle = ScrollHandle::new();
        let off = |y: f32| gpui::point(px(0.), px(y));
        let mut pending: VecDeque<WheelPending> = VecDeque::new();
        pending.push_back(WheelPending { seq: 1, before: vec![(9, handle.clone(), off(0.))] });
        handle.set_offset(off(-100.));
        pending.push_back(WheelPending { seq: 2, before: vec![(9, handle.clone(), off(-100.))] });
        handle.set_offset(off(-150.));
        // Cancel the first: its −100 comes back out of the live offset, the second stands.
        wheel_answer(&mut pending, 1, true);
        assert_eq!(handle.offset(), off(-50.));
        // Cancel the second too: the first cancel shifted its snapshot, so exactly its
        // −50 is undone and the container is back at the top.
        wheel_answer(&mut pending, 2, true);
        assert_eq!(handle.offset(), off(0.));
        assert!(pending.is_empty());
        // An uncanceled wheel stands, and answering an unknown seq is a no-op.
        pending.push_back(WheelPending { seq: 3, before: vec![(9, handle.clone(), off(0.))] });
        handle.set_offset(off(-30.));
        wheel_answer(&mut pending, 99, true);
        assert_eq!(handle.offset(), off(-30.));
        wheel_answer(&mut pending, 3, false);
        assert_eq!(handle.offset(), off(-30.));
        assert!(pending.is_empty());
        // An unreported wheel ahead of the canceled one (JS never answers it, so its
        // snapshot is still queued): canceling a later wheel must end at that wheel's
        // own successor snapshot, not at the older queued one, or the undo subtracts
        // the wrong delta and scrolls farther instead of restoring.
        pending.push_back(WheelPending { seq: 4, before: vec![(9, handle.clone(), off(-30.))] });
        handle.set_offset(off(-130.));
        pending.push_back(WheelPending { seq: 5, before: vec![(9, handle.clone(), off(-130.))] });
        handle.set_offset(off(-180.));
        pending.push_back(WheelPending { seq: 6, before: vec![(9, handle.clone(), off(-180.))] });
        handle.set_offset(off(-210.));
        wheel_answer(&mut pending, 5, true);
        assert_eq!(handle.offset(), off(-160.));
        // The later snapshot shifted by the same -50, so canceling it undoes exactly
        // its own -30 and the unreported wheel's -100 stands.
        wheel_answer(&mut pending, 6, true);
        assert_eq!(handle.offset(), off(-130.));
        assert!(pending.is_empty());
    }

    #[test]
    fn deferred_bridge_queues_until_the_socket_attaches() {
        use super::Bridge;
        use std::io::{BufRead, BufReader};
        // A cold deep link can be delivered before JS has connected: the line
        // must queue host-side and flush, in order, once the socket attaches.
        let (host_end, js_end) = std::os::unix::net::UnixStream::pair().unwrap();
        js_end.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let (bridge, attach) = Bridge::deferred();
        bridge.event(1, "open-url", serde_json::json!({ "url": "myapp://open" }));
        attach.send(host_end).unwrap();
        let mut line = String::new();
        BufReader::new(js_end).read_line(&mut line).unwrap();
        assert!(line.contains("\"type\":\"open-url\""), "{line}");
        assert!(line.contains("\"url\":\"myapp://open\""), "{line}");
    }

    #[test]
    fn window_appearances_read_as_the_dark_scheme_they_report() {
        use gpui::WindowAppearance;
        assert!(dark_appearance(WindowAppearance::Dark));
        assert!(dark_appearance(WindowAppearance::VibrantDark));
        assert!(!dark_appearance(WindowAppearance::Light));
        assert!(!dark_appearance(WindowAppearance::VibrantLight));
    }

    #[test]
    fn reported_padding_keeps_exact_absolute_lengths_and_uses_layout_for_relative_ones() {
        let abs = |p| Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(p))));
        assert_eq!(reported_padding(abs(0.25), 0.0), 0.25);
        assert_eq!(reported_padding(Some(DefiniteLength::Calc(0.0, px(0.5))), 1.0), 0.5);
        assert_eq!(reported_padding(Some(DefiniteLength::Fraction(0.1)), 12.0), 12.0);
        assert_eq!(reported_padding(None, 3.0), 3.0);
    }

    #[test]
    fn a_span_with_another_font_family_or_size_needs_its_own_word_boxes() {
        use crate::protocol::{Op, Props};
        use crate::tree::{BODY, Tree};
        // Every family name is "installed" here, so Alpha/Beta/Gamma resolve as written.
        let css = ".p { font-family: Alpha } .other { font-family: Beta } .again { font-family: Alpha }
                   .deep { font-family: Gamma } .sized { font-size: 32px } .plain { color: red }";
        let sheet = crate::css::Stylesheet::parse(css).unwrap();
        let mut tree = Tree::default();
        let mut el = |id, parent, class: &str| {
            tree.apply(Op::El(id, "span".into(), Props { class: class.into(), ..Default::default() }));
            tree.apply(Op::Append(parent, id));
        };
        el(2, BODY, "p");
        el(3, 2, "other");
        el(4, 2, "again");
        el(5, 3, "deep");
        el(6, 2, "sized");
        el(7, 2, "plain");
        let env = crate::css::Env { width: 800.0, height: 600.0, dark: false };
        let styles = crate::css::cascade::compute(&tree, &sheet, &env, &|_| Some(0.5));
        let differs = |id| inline_font_differs(&styles, &tree, id);
        assert!(differs(3), "Beta inside Alpha");
        assert!(differs(5), "Gamma inside Beta");
        assert!(differs(6), "another size");
        assert!(!differs(4), "Alpha redeclared inside Alpha");
        assert!(!differs(7), "no font change");
    }

    #[test]
    fn editable_text_never_splits_for_a_font_difference() {
        use crate::protocol::{Op, Props};
        use crate::tree::{BODY, Tree};
        let css = ".p { font-family: Alpha } .other { font-family: Beta } .sized { font-size: 32px }";
        let sheet = crate::css::Stylesheet::parse(css).unwrap();
        let env = crate::css::Env { width: 800.0, height: 600.0, dark: false };
        // A `contenteditable` host (3) holding a different-family span (4) and a
        // different-size span (5); a `contenteditable=false` one (6) holding another (7).
        let build = |editable_host: bool| {
            let mut tree = Tree::default();
            let el = |tree: &mut Tree, id, parent, class: &str, editable: Option<&str>| {
                let attrs = editable
                    .map(|v| [("contenteditable".to_string(), v.to_string())].into())
                    .unwrap_or_default();
                tree.apply(Op::El(id, "span".into(), Props { class: class.into(), attrs, ..Default::default() }));
                tree.apply(Op::Append(parent, id));
            };
            el(&mut tree, 2, BODY, "p", None);
            el(&mut tree, 3, 2, "", editable_host.then_some("true"));
            el(&mut tree, 4, 3, "other", None);
            el(&mut tree, 5, 3, "sized", None);
            el(&mut tree, 6, 3, "", Some("false"));
            el(&mut tree, 7, 6, "other", None);
            let styles = crate::css::cascade::compute(&tree, &sheet, &env, &|_| Some(0.5));
            (tree, styles)
        };
        let (tree, styles) = build(true);
        assert!(editable_at(&tree, 4) && editable_at(&tree, 5), "inside the editable host");
        assert!(!editable_at(&tree, 7), "a `false` in between ends it");
        assert!(inline_font_differs(&styles, &tree, 4) && inline_font_differs(&styles, &tree, 5), "the fonts do differ");
        assert!(!font_needs_words(&styles, &tree, 4), "editable: family diff stays on the runs path");
        assert!(!font_needs_words(&styles, &tree, 5), "editable: size diff stays on the runs path");
        assert!(font_needs_words(&styles, &tree, 7), "not editable: the span splits as words");
        let (tree, styles) = build(false);
        assert!(!editable_at(&tree, 4));
        assert!(font_needs_words(&styles, &tree, 4) && font_needs_words(&styles, &tree, 5), "plain text splits for either");
    }

    #[test]
    fn word_boxes_split_respects_white_space() {
        let seg = |text: &str, ws: Ws, boxes: &[u64]| WordSegment {
            text: text.into(),
            style: Default::default(),
            shift: 0.0,
            boxes: boxes.to_vec(),
            ws,
            line_break: false,
        };
        let texts = |segs: Vec<WordSegment>| split_words(segs).into_iter().map(|w| w.map(|s| s.text)).collect::<Vec<_>>();
        // pre: newlines break, leading/trailing/consecutive spaces and tabs survive.
        assert_eq!(
            texts(vec![seg("  a \n\tb  c\n", Ws::Preserve, &[])]),
            [Some("  "), Some("a "), None, Some("\t"), Some("b  "), Some("c"), None].map(|o| o.map(str::to_owned))
        );
        // pre-line: newlines break and the space before one is trimmed; the rest collapses.
        assert_eq!(
            texts(vec![seg(" a \n b ", Ws::Lines, &[])]),
            [Some("a"), None, Some("b ")].map(|o| o.map(str::to_owned))
        );
        // Normal: a newline is only whitespace, and a lone one is nothing at all.
        assert_eq!(
            texts(vec![seg(" a\n  b ", Ws::Collapse, &[])]),
            [Some("a "), Some("b ")].map(|o| o.map(str::to_owned))
        );
        assert_eq!(texts(vec![seg("\n", Ws::Collapse, &[])]), Vec::<Option<String>>::new());
        // A `<br>` breaks whatever the white-space.
        let br = WordSegment { text: "\n".into(), style: Default::default(), shift: 0.0, boxes: Vec::new(), ws: Ws::Collapse, line_break: true };
        assert_eq!(
            texts(vec![seg("a", Ws::Collapse, &[]), br, seg("b", Ws::Collapse, &[])]),
            [Some("a"), None, Some("b")].map(|o| o.map(str::to_owned))
        );
        // Mixed fonts under `pre`: the new span's leading spaces sit outside the old span's
        // box, and the indentation after the newline sits inside the new span's.
        let words = split_words(vec![seg("a", Ws::Preserve, &[1]), seg("  b\n c", Ws::Preserve, &[2])]);
        let texts: Vec<Option<String>> = words.iter().map(|w| w.as_ref().map(|s| s.text.clone())).collect();
        assert_eq!(texts, [Some("a"), Some("  "), Some("b"), None, Some(" "), Some("c")].map(|o| o.map(str::to_owned)));
        assert_eq!(words[1].as_ref().unwrap().boxes, Vec::<u64>::new(), "the cross-span space is outside both boxes");
        assert_eq!(words[4].as_ref().unwrap().boxes, vec![2], "the indent is inside the new span");
    }

    #[test]
    fn inline_margin_makes_a_box_so_the_word_path_places_it() {
        // A plain span draws no box, but a start/end margin moves its text: it
        // must take the word-boxes path, which applies the margins, instead of
        // the paragraph path, which would drop them.
        let plain = StyleRefinement::default();
        assert!(!inline_box(&plain));

        let definite = |d: DefiniteLength| Some(Length::Definite(d));

        let mut left = StyleRefinement::default();
        left.margin.left = definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(30.0))));
        assert!(inline_box(&left));

        let mut right = StyleRefinement::default();
        right.margin.right = definite(DefiniteLength::Absolute(AbsoluteLength::Rems(rems(2.0))));
        assert!(inline_box(&right));

        let mut zero = StyleRefinement::default();
        zero.margin.left = definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(0.0))));
        zero.margin.right = definite(DefiniteLength::Fraction(0.0));
        assert!(!inline_box(&zero));

        let mut fraction = StyleRefinement::default();
        fraction.margin.left = definite(DefiniteLength::Fraction(0.1));
        assert!(inline_box(&fraction));
    }

    #[test]
    fn paragraphs_keep_whitespace_as_white_space_says() {
        let text = |parts: &[(&str, Ws)]| {
            let mut p = Paragraph::default();
            for (t, ws) in parts {
                p.push(t, *ws, HighlightStyle::default());
            }
            p.text
        };
        assert_eq!(text(&[(" a \n  b ", Ws::Collapse)]), "a b ");
        assert_eq!(text(&[(" a  \n  b", Ws::Lines)]), "a\nb");
        assert_eq!(text(&[("  a \n\tb", Ws::Preserve)]), "  a \n\tb");
        assert_eq!(text(&[("x ", Ws::Collapse), ("  y", Ws::Preserve)]), "x   y");
    }

    #[test]
    fn a_line_break_ends_the_line_and_its_trailing_space() {
        let mut p = Paragraph::default();
        p.push("multi ", Ws::Collapse, HighlightStyle::default());
        p.line_break(None);
        p.push(" line", Ws::Collapse, HighlightStyle::default());
        assert_eq!(p.text, "multi\nline");
    }

    #[test]
    fn editable_paragraphs_map_each_nodes_offsets_to_bytes() {
        use crate::editing::Segment;
        let mut p = Paragraph { segments: Some(Vec::new()), ..Default::default() };
        p.push_node(Some(1), "a  b", Ws::Collapse, HighlightStyle::default());
        p.push_node(Some(2), "é", Ws::Collapse, HighlightStyle::default());
        p.line_break(Some(3));
        p.push_node(Some(4), "c", Ws::Collapse, HighlightStyle::default());
        assert_eq!(p.text, "a bé\nc");
        let segments = p.segments.clone().unwrap();
        // The collapsed second space shares the first's byte; "é" is two bytes, one UTF-16 unit.
        assert_eq!(segments[0], Segment { node: 1, bytes: vec![0, 1, 2, 2, 3] });
        assert_eq!(segments[1], Segment { node: 2, bytes: vec![3, 5] });
        assert_eq!(segments[2], Segment { node: 3, bytes: vec![5] });
        assert_eq!(segments[3], Segment { node: 4, bytes: vec![6, 7] });
        // A block of only a line break keeps its one empty line.
        let mut empty = Paragraph::default();
        empty.line_break(None);
        assert!(empty.finish().is_some());
    }

    #[test]
    fn recolor_splits_highlights_at_the_selected_range() {
        let red = gpui::rgb(0xff0000).into();
        let blue = gpui::rgb(0x0000ff).into();
        let mut p = Paragraph::default();
        p.push_node(Some(1), "hello", Ws::Collapse, HighlightStyle::color(red));
        p.push_node(Some(2), " world", Ws::Collapse, HighlightStyle::default());
        // The selection covers "lo wo": the red run splits around it, the plain text gains a run.
        p.recolor(&[3..8], blue);
        let colored = |r: &std::ops::Range<usize>| p.highlights.iter().find(|(h, _)| h == r).map(|(_, s)| s.color);
        assert_eq!(colored(&(0..3)), Some(Some(red)));
        assert_eq!(colored(&(3..5)), Some(Some(blue)));
        assert_eq!(colored(&(5..8)), Some(Some(blue)));
        assert_eq!(colored(&(8..11)), None);
        // Highlights stay sequential and disjoint, as gpui's runs require.
        assert!(p.highlights.windows(2).all(|w| w[0].0.end <= w[1].0.start));
    }

    #[test]
    fn trimmed_trailing_spaces_cap_segments_and_highlights_at_the_break() {
        use crate::editing::Segment;
        let red = gpui::rgb(0xff0000).into();
        // Pre-wrap text ending in spaces before a `<br>`, multibyte text after it: the spaces are
        // trimmed at the break, so nothing recorded for them may point into the next line.
        let mut p = Paragraph { segments: Some(Vec::new()), ..Default::default() };
        p.push_node(Some(1), "á   ", Ws::Preserve, HighlightStyle::color(red));
        p.line_break(Some(9));
        p.push_node(Some(2), "😀é", Ws::Preserve, HighlightStyle::default());
        assert_eq!(p.text, "á\n😀é");
        let segments = p.segments.clone().unwrap();
        assert_eq!(segments[0], Segment { node: 1, bytes: vec![0, 2, 2, 2, 2] });
        assert_eq!(segments[1], Segment { node: 9, bytes: vec![2] });
        assert_eq!(segments[2], Segment { node: 2, bytes: vec![3, 3, 7, 9] });
        assert_eq!(p.highlights, vec![(0..2, HighlightStyle::color(red))], "the highlight ends at the break");
        for s in &segments {
            assert!(s.bytes.windows(2).all(|w| w[0] <= w[1]), "segment bytes stay in order");
            assert!(s.bytes.iter().all(|&b| p.text.is_char_boundary(b)), "every mapped byte is a boundary");
        }
        // The same trim on an embedded newline (`pre-line`): the node's own bytes cap at it too.
        let mut p = Paragraph { segments: Some(Vec::new()), ..Default::default() };
        p.push_node(Some(1), "á  \n😀", Ws::Lines, HighlightStyle::default());
        assert_eq!(p.text, "á\n😀");
        assert_eq!(p.segments.clone().unwrap(), vec![Segment { node: 1, bytes: vec![0, 2, 2, 2, 3, 3, 7] }]);
    }

    #[test]
    fn recolor_tolerates_stale_and_mid_char_ranges() {
        let blue = gpui::rgb(0x0000ff).into();
        let colored = |p: &Paragraph, r: &std::ops::Range<usize>| p.highlights.iter().find(|(h, _)| h == r).map(|(_, s)| s.color);
        // Offsets inside multibyte chars (or past the end) round outward to the chars they touch.
        let mut p = Paragraph::default();
        p.push_node(Some(1), "áé😀x", Ws::Preserve, HighlightStyle::default());
        p.recolor(&[1..3, 99..200], blue);
        assert_eq!(colored(&p, &(0..4)), Some(Some(blue)));
        assert_eq!(colored(&p, &(4..9)), None);
        let mut p = Paragraph::default();
        p.push_node(Some(1), "áé😀", Ws::Preserve, HighlightStyle::default());
        p.recolor(&[1..5], blue);
        assert_eq!(colored(&p, &(0..8)), Some(Some(blue)));
        for (r, _) in &p.highlights {
            assert!(p.text.is_char_boundary(r.start) && p.text.is_char_boundary(r.end), "{r:?} splits mid-char");
        }
    }

    #[test]
    fn only_text_added_at_the_end_is_parsed_alone() {
        let s = |v: &[&str]| v.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let old = s(&[".a{}", ".b{}"]);
        assert_eq!(appended(&old, &s(&[".a{}", ".b{}.c{}"])).as_deref(), Some(".c{}"));
        assert_eq!(appended(&old, &s(&[".a{}", ".b{}", ".d{}"])).as_deref(), Some("\n.d{}"));
        // A rule added to an earlier sheet comes before later ones: everything is parsed again.
        assert_eq!(appended(&old, &s(&[".a{}.c{}", ".b{}"])), None);
        assert_eq!(appended(&old, &s(&[".a{}"])), None);
        assert_eq!(appended(&s(&[".a{color:"]), &s(&[".a{color:red}"])), None);
        assert_eq!(appended(&[], &s(&[".a{}"])), None);
    }

    fn extent(points: &[(f32, f32)]) -> (f32, f32, f32, f32) {
        let xs = points.iter().map(|p| p.0);
        let ys = points.iter().map(|p| p.1);
        (
            xs.clone().fold(f32::MAX, f32::min),
            xs.fold(f32::MIN, f32::max),
            ys.clone().fold(f32::MAX, f32::min),
            ys.fold(f32::MIN, f32::max),
        )
    }

    #[test]
    fn z_priorities_keep_z_order() {
        let p = [i32::MIN, -1, 0, 1, 99999, i32::MAX].map(z_priority);
        assert!(p.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn fixed_layers_without_a_z_index_take_their_contents() {
        // 1 > 2 > (3 z-50, 4 z-10); 5 has its own z-index 7 and a child 6 at z-90.
        let z_of = |id| match id {
            3 => Some(50),
            4 => Some(10),
            5 => Some(7),
            6 => Some(90),
            _ => None,
        };
        let children_of = |id| match id {
            1 => vec![2],
            2 => vec![3, 4],
            5 => vec![6],
            _ => vec![],
        };
        assert_eq!(layer_z(1, &z_of, &children_of), 50);
        assert_eq!(layer_z(5, &z_of, &children_of), 7);
        assert_eq!(layer_z(9, &z_of, &children_of), 0);
    }

    #[test]
    fn nested_fixed_boxes_stack_just_before_their_fixed_ancestor() {
        // TailAdmin's modal: 1 > (2 page, 3 fixed z-99999 > (4 fixed backdrop, 5 panel)), 6 fixed,
        // 7 hidden fixed.
        let fixed = |id| match id {
            3 | 4 | 6 => Some(true),
            7 => None,
            _ => Some(false),
        };
        let z_of = |id| (id == 3).then_some(99999);
        let children_of = |id| match id {
            1 => vec![2, 3, 6, 7],
            3 => vec![4, 5],
            _ => vec![],
        };
        let mut order = Vec::new();
        fixed_order(1, None, &fixed, &z_of, &children_of, &mut order);
        assert_eq!(order, [(4, 99999), (3, 99999), (6, 0)]);
    }

    #[test]
    fn counters_count_from_their_reset_in_document_order() {
        use crate::protocol::{Op, Props};
        use crate::tree::{BODY, Tree};
        // ol.c (from 4) > li, li > (ol.c > li, li), li: the inner list counts on its own.
        let css = ".c { counter-reset: n 4 } .i::before { counter-increment: n; content: counter(n) }";
        let sheet = crate::css::Stylesheet::parse(css).unwrap();
        let mut tree = Tree::default();
        let el = |id, class: &str| Op::El(id, "div".into(), Props { class: class.into(), ..Default::default() });
        for (id, class, parent) in [(2, "c", BODY), (3, "i", 2), (4, "i", 2), (5, "c", 4), (6, "i", 5), (7, "i", 5), (8, "i", 2)] {
            tree.apply(el(id, class));
            tree.apply(Op::Append(parent, id));
        }
        let env = crate::css::Env { width: 800.0, height: 600.0, dark: false };
        let styles = crate::css::cascade::compute(&tree, &sheet, &env, &|_| Some(0.5));
        let at = |id| counter_value(&tree, &styles, id, false, "n");
        assert_eq!([3, 4, 6, 7, 8].map(at), [5, 6, 5, 6, 7]);
    }

    #[test]
    fn data_urls_decode() {
        assert_eq!(decode_base64("aGk/Pw==").unwrap(), b"hi??");
        assert_eq!(decode_base64("YWJj").unwrap(), b"abc");
        // @tailwindcss/forms' checkbox tick.
        let tick = data_image("data:image/svg+xml,%3csvg viewBox='0 0 16 16' fill='white'%3e%3c/svg%3e").unwrap();
        assert_eq!(tick.format, gpui::ImageFormat::Svg);
        assert_eq!(tick.bytes, b"<svg viewBox='0 0 16 16' fill='white'></svg>");
        let png = data_image("data:image/png;base64,YWJj").unwrap();
        assert_eq!((png.format, png.bytes.as_slice()), (gpui::ImageFormat::Png, &b"abc"[..]));
        assert!(data_image("data:text/plain,hi").is_none());
    }


    #[test]
    fn clip_path_polygon_is_baked_into_svg_markup() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="228" height="120"><rect width="228" height="120"/></svg>"#;
        let clipped = clip_svg_markup(svg, &[(0.5, 0.0), (1.0, 0.0), (1.0, 1.0), (0.5, 1.0)]).unwrap();
        assert!(clipped.contains(r#"<polygon points="114,0 228,0 228,120 114,120"/>"#));
        assert!(clipped.contains(r#"<g clip-path="url(#gpuijs-clip)"><rect"#));
        assert!(clipped.ends_with("</g></svg>"));
    }

    #[test]
    fn file_urls_decode_to_local_paths() {
        assert_eq!(file_url_path("file:///tmp/a%20b.svg"), Some(std::path::PathBuf::from("/tmp/a b.svg")));
        assert_eq!(file_url_path("https://example.test/x.svg"), None);
    }

    /// A one-table sfnt `valid_sfnt` accepts, for the font-loading tests.
    fn minimal_sfnt() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes()); // numTables
        bytes.resize(12, 0); // searchRange, entrySelector and rangeShift, which nothing reads
        bytes.extend_from_slice(b"head");
        bytes.extend_from_slice(&0u32.to_be_bytes()); // checksum
        bytes.extend_from_slice(&28u32.to_be_bytes()); // offset: behind the one directory entry
        bytes.extend_from_slice(&4u32.to_be_bytes()); // length
        bytes.extend_from_slice(b"data");
        bytes
    }

    #[test]
    fn font_bytes_load_data_and_file_urls_only() {
        let font = minimal_sfnt();
        // A data: url's bytes, percent-encoded as a `data:,` url carries them.
        let encoded = font.iter().map(|b| format!("%{b:02X}")).collect::<String>();
        assert_eq!(font_bytes(&format!("data:font/ttf,{encoded}")).unwrap(), font);
        assert!(font_bytes("data:font/ttf;base64,YWJj").is_none(), "abc is no font");
        assert!(font_bytes("https://example.test/font.woff2").is_none(), "no http client");
        // A file: url, as css_asset resolves plain paths too (see its own tests elsewhere);
        // a file that reads fine but is no font falls through like a missing one.
        let path = std::env::temp_dir().join(format!("gpuijs font {}.ttf", std::process::id()));
        std::fs::write(&path, &font).unwrap();
        let url = format!("file://{}", path.display().to_string().replace(' ', "%20"));
        assert_eq!(font_bytes(&url).unwrap(), font);
        std::fs::write(&path, b"font bytes").unwrap();
        assert!(font_bytes(&url).is_none(), "bytes that are no font are rejected");
        std::fs::remove_file(path).unwrap();
        assert!(font_bytes("file:///gpuijs-no-such-font.ttf").is_none());
    }

    #[test]
    fn sfnt_validation_accepts_fonts_and_rejects_garbage() {
        assert!(valid_sfnt(&minimal_sfnt()), "a plain ttf");
        for tag in [b"OTTO".as_slice(), b"true".as_slice(), b"typ1".as_slice()] {
            let mut font = minimal_sfnt();
            font[..4].copy_from_slice(tag);
            assert!(valid_sfnt(&font), "{tag:?} is a font tag");
        }
        assert!(!valid_sfnt(b""), "empty");
        assert!(!valid_sfnt(b"plain sfnt bytes"), "no font tag");
        assert!(!valid_sfnt(b"\x00\x01\x00\x00"), "header truncated");
        // numTables claims a second directory entry the bytes have no room for.
        let mut font = minimal_sfnt();
        font[4..6].copy_from_slice(&2u16.to_be_bytes());
        assert!(!valid_sfnt(&font), "directory past the bytes");
        let mut font = minimal_sfnt();
        font[4..6].copy_from_slice(&0u16.to_be_bytes());
        assert!(!valid_sfnt(&font), "no tables");
        // The one table runs past the end of a truncated file.
        let mut font = minimal_sfnt();
        font.truncate(30);
        assert!(!valid_sfnt(&font), "table past the bytes");
        // A ttcf collection holding the minimal face behind its offset table.
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0002_0000u32.to_be_bytes()); // version
        ttc.extend_from_slice(&1u32.to_be_bytes()); // numFonts
        ttc.extend_from_slice(&16u32.to_be_bytes()); // the face, behind this header
        ttc.extend_from_slice(&minimal_sfnt());
        assert!(valid_sfnt(&ttc), "ttcf with a valid face");
        let mut ttc = ttc.clone();
        ttc[12..16].copy_from_slice(&9999u32.to_be_bytes());
        assert!(!valid_sfnt(&ttc), "ttcf face offset past the bytes");
    }

    fn face(family: &str, srcs: &[&str]) -> FontFace {
        FontFace {
            family: family.to_string(),
            srcs: srcs.iter().map(|s| s.to_string()).collect(),
            weight: None,
            style: None,
            media: Vec::new(),
        }
    }

    #[test]
    fn a_loaded_face_claims_no_fallback_on_the_next_pass() {
        // The first src loads; the fallback was for that face only, so a later pass (a
        // resize re-registers) must not register it beside the src that loaded. It is
        // also never marked tried, which is what lets another face load it (next test).
        let a = face("A", &["good.woff", "backup.ttf"]);
        let (mut tried, mut loaded, mut done) = (
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &a),
            Some(FontClaim::Load("good.woff".to_string()))
        );
        loaded.insert("good.woff".to_string());
        finish_font_face(&mut done, &a);
        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &a),
            None,
            "the fallback stays unregistered"
        );
        assert!(!tried.contains("backup.ttf"), "the fallback was never claimed");
    }

    #[test]
    fn a_failed_src_falls_through_once_and_is_never_retried() {
        let a = face("A", &["corrupt.ttf", "good.ttf"]);
        let (mut tried, mut loaded, mut done) = (
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &a),
            Some(FontClaim::Load("corrupt.ttf".to_string()))
        );
        // The corrupt src failed, so the next candidate is claimed in the same pass.
        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &a),
            Some(FontClaim::Load("good.ttf".to_string()))
        );
        loaded.insert("good.ttf".to_string());
        finish_font_face(&mut done, &a);
        assert_eq!(claim_font_src(&mut tried, &loaded, &done, &a), None);
        // And no later face listing the corrupt src retries loading it (it never loaded,
        // so there is nothing to reuse either).
        let other = face("B", &["corrupt.ttf"]);
        assert_eq!(claim_font_src(&mut tried, &loaded, &done, &other), None);
    }

    #[test]
    fn a_src_shared_across_faces_loads_once_and_serves_each_face() {
        // Face A loads `main.woff`; its fallback `shared.ttf` is that face's alone, so a
        // different face listing `shared.ttf` (another family or weight sharing the file)
        // still loads it — marking it tried when A finished (the old behavior) blocked B.
        // A third face then reuses the registered bytes instead of registering them again.
        let a = face("A", &["main.woff", "shared.ttf"]);
        let b = face("B", &["shared.ttf"]);
        let c = face("C", &["shared.ttf"]);
        let (mut tried, mut loaded, mut done) = (
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &a),
            Some(FontClaim::Load("main.woff".to_string()))
        );
        loaded.insert("main.woff".to_string());
        finish_font_face(&mut done, &a);
        assert!(!tried.contains("shared.ttf"), "A finishing did not claim its fallback");

        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &b),
            Some(FontClaim::Load("shared.ttf".to_string()))
        );
        loaded.insert("shared.ttf".to_string());
        finish_font_face(&mut done, &b);

        assert_eq!(
            claim_font_src(&mut tried, &loaded, &done, &c),
            Some(FontClaim::Reuse),
            "already registered: serves C without registering again"
        );
        finish_font_face(&mut done, &c);

        // Every finished face stays finished, and reuse claims nothing past the reused src.
        for f in [&a, &b, &c] {
            assert_eq!(claim_font_src(&mut tried, &loaded, &done, f), None);
        }
        let d = face("D", &["shared.ttf", "extra.ttf"]);
        assert_eq!(claim_font_src(&mut tried, &loaded, &done, &d), Some(FontClaim::Reuse));
        assert!(!tried.contains("extra.ttf"), "D's fallback was not claimed past the reuse");
    }

    #[test]
    fn woff1_inflates_to_sfnt_and_woff2_is_rejected() {
        use std::io::Write as _;
        // Two tables: one stored literally, one zlib-compressed, in a minimal WOFF1 container.
        let literal = b"head-table-bytes";
        let repeated = [b'A'; 200];
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&repeated).unwrap();
        let compressed = encoder.finish().unwrap();
        assert_ne!(compressed.len(), repeated.len());
        let flavor = 0x0001_0000u32;
        let directory = 44;
        let first_at = directory + 40;
        let second_at = first_at + literal.len();
        let mut woff = Vec::new();
        let header = |v: &mut Vec<u8>, bytes: &[u8]| v.extend_from_slice(bytes);
        header(&mut woff, b"wOFF");
        header(&mut woff, &flavor.to_be_bytes());
        header(&mut woff, &((second_at + compressed.len()) as u32).to_be_bytes());
        header(&mut woff, &2u16.to_be_bytes());
        header(&mut woff, &0u16.to_be_bytes());
        header(&mut woff, &0u32.to_be_bytes()); // totalSfntSize: unused by the decoder
        woff.resize(44, 0);
        let record = |woff: &mut Vec<u8>, tag: &[u8; 4], at: u32, comp: u32, orig: u32, sum: u32| {
            woff.extend_from_slice(tag);
            woff.extend_from_slice(&at.to_be_bytes());
            woff.extend_from_slice(&comp.to_be_bytes());
            woff.extend_from_slice(&orig.to_be_bytes());
            woff.extend_from_slice(&sum.to_be_bytes());
        };
        record(&mut woff, b"head", first_at as u32, literal.len() as u32, literal.len() as u32, 0x1111_1111);
        record(&mut woff, b"name", second_at as u32, compressed.len() as u32, repeated.len() as u32, 0x2222_2222);
        woff.extend_from_slice(literal);
        woff.extend_from_slice(&compressed);

        // Inflating fine is not enough: an unknown flavor inflates to bytes no font starts with.
        let mut corrupt = woff.clone();
        corrupt[4..8].copy_from_slice(b"XXXX");
        assert_eq!(sfnt_bytes(corrupt), None, "inflated bytes with an unknown flavor are no font");

        let sfnt = sfnt_bytes(woff).expect("woff1 inflates");
        let u32be = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap());
        let u16be = |at: usize| u16::from_be_bytes(sfnt[at..at + 2].try_into().unwrap());
        assert_eq!(u32be(0), flavor);
        assert_eq!((u16be(4), u16be(6), u16be(8), u16be(10)), (2, 32, 1, 0));
        assert_eq!(&sfnt[12..16], b"head");
        assert_eq!(u32be(16), 0x1111_1111);
        assert_eq!(&sfnt[28..32], b"name");
        assert_eq!(u32be(32), 0x2222_2222);
        let (first, second) = (u32be(20) as usize, u32be(36) as usize);
        assert_eq!(&sfnt[first..first + literal.len()], literal);
        assert_eq!(&sfnt[second..second + repeated.len()], &repeated[..]);
        assert_eq!(u32be(24), literal.len() as u32);
        assert_eq!(u32be(40), repeated.len() as u32);

        assert_eq!(sfnt_bytes(b"wOF2garbage".to_vec()), None, "woff2 has no decoder");
        assert_eq!(sfnt_bytes(minimal_sfnt()), Some(minimal_sfnt()), "a plain font passes through");
        assert_eq!(sfnt_bytes(b"plain sfnt bytes".to_vec()), None, "bytes that are no font");
        assert_eq!(sfnt_bytes(b"wOFFtruncated".to_vec()), None);
    }


    #[test]
    fn table_cells_place_past_rowspans_from_above() {
        // The css-lab fixture: a colspan-2 and a rowspan-2 in the first row, then plain cells
        // that must skip the slot the rowspan holds in the second row.
        let rows = [10, 11, 12];
        let cells = vec![
            vec![(1, 2, 1), (2, 1, 2)],
            vec![(3, 1, 1), (4, 1, 1)],
            vec![(5, 1, 1), (6, 2, 1)],
        ];
        assert_eq!(
            place_table_cells(&rows, &cells, &[3, 3, 3]),
            [
                (1, 10, 0, 0, 2, 1),
                (2, 10, 0, 2, 1, 2),
                (3, 11, 1, 0, 1, 1),
                (4, 11, 1, 1, 1, 1),
                (5, 12, 2, 0, 1, 1),
                (6, 12, 2, 1, 2, 1),
            ]
        );
    }

    #[test]
    fn rowspan_zero_spans_to_its_row_group_end_and_spans_clip_there() {
        // Two groups: the head's one row, then three body rows. The head cell's rowspan 5
        // clips to its single row, so the body's first cell still starts in column 0.
        let rows = [10, 11, 12, 13];
        let cells = vec![
            vec![(1, 1, 5)],
            vec![(2, 1, 0), (3, 1, 1)],
            vec![(4, 1, 1)],
            vec![(5, 1, 1)],
        ];
        assert_eq!(
            place_table_cells(&rows, &cells, &[1, 4, 4, 4]),
            [
                (1, 10, 0, 0, 1, 1),
                (2, 11, 1, 0, 1, 3),
                (3, 11, 1, 1, 1, 1),
                (4, 12, 2, 1, 1, 1),
                (5, 13, 3, 1, 1, 1),
            ]
        );
        // A colspan of 0 is one column, as an unparseable span is.
        let cells = vec![vec![(1, 0, 1), (2, 1, 1)]];
        assert_eq!(
            place_table_cells(&[10], &cells, &[1]),
            [(1, 10, 0, 0, 1, 1), (2, 10, 0, 1, 1, 1)]
        );
    }

    #[test]
    fn table_group_ends_are_the_end_of_each_rows_group_run() {
        assert_eq!(table_group_ends(&[]), Vec::<usize>::new());
        assert_eq!(table_group_ends(&[None]), [1]);
        // Runs share their end; a group that resumes after another is a new run.
        assert_eq!(
            table_group_ends(&[Some(1), Some(1), None, None, Some(2), Some(1)]),
            [2, 2, 4, 4, 5, 6]
        );
        // One large group: every row ends at the same place (and this stays a single pass).
        let groups = vec![Some(7); 10_000];
        assert!(table_group_ends(&groups).iter().all(|&end| end == 10_000));
    }

    #[test]
    fn box_outline_rotates_after_translating() {
        let near = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
            [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)]
                .iter()
                .all(|(x, y)| (x - y).abs() < 1e-3)
        };
        let plain = box_outline((4.0, 2.0), 1.0, 0.0, (1.0, 1.0), (0.0, 0.0), (0.0, 0.0));
        assert!(near(extent(&plain), (-2.0, 2.0, -1.0, 1.0)));
        // `rotate(90deg) translate(4px)`: the box ends up below its center, turned upright.
        let turned = box_outline((4.0, 2.0), 0.0, 90.0, (1.0, 1.0), (0.0, 0.0), (4.0, 0.0));
        assert!(near(extent(&turned), (-1.0, 1.0, 2.0, 6.0)));
        // skewX(45deg) shifts each horizontal side by its y coordinate.
        let skewed = box_outline((4.0, 2.0), 0.0, 0.0, (1.0, 1.0), (45.0, 0.0), (0.0, 0.0));
        assert!(near(extent(&skewed), (-3.0, 3.0, -1.0, 1.0)));
    }
}

/// Counter `name`'s value at `owner`'s generated box: from the nearest `counter-reset` whose
/// scope it is in (the element, a previous sibling, or theirs up the tree), plus every
/// increment since, in document order.
// shortcut: a counter nobody resets counts from 0 at the root rather than at the element.
fn counter_value(tree: &Tree, styles: &IdMap<std::rc::Rc<Computed>>, owner: u64, after: bool, name: &str) -> i32 {
    let find = |x: u64, reset: bool| {
        let c = styles.get(&x)?.counters.as_ref()?;
        let list = if reset { &c.reset } else { &c.increment };
        list.iter().rev().find(|(n, _)| n == name).map(|(_, v)| *v)
    };
    let inc = |x: u64| find(x, false).unwrap_or(0);
    let own = |x: u64, with_after: bool| {
        inc(x) + inc(pseudo_id(x, Pseudo::Before)) + if with_after { inc(pseudo_id(x, Pseudo::After)) } else { 0 }
    };
    let children = |x: u64| tree.nodes.get(&x).map(|n| n.children.clone()).unwrap_or_default();
    // A subtree's increments, past any that start a counter of their own.
    fn subtree(x: u64, own: &dyn Fn(u64, bool) -> i32, reset: &dyn Fn(u64) -> bool, children: &dyn Fn(u64) -> Vec<u64>) -> i32 {
        if reset(x) {
            return 0;
        }
        own(x, true) + children(x).into_iter().map(|k| subtree(k, own, reset, children)).sum::<i32>()
    }
    let resets = |x: u64| find(x, true).is_some();
    let inside = |x: u64| children(x).into_iter().map(|k| subtree(k, &own, &resets, &children)).sum::<i32>();
    let mut total = own(owner, false) + if after { inside(owner) + inc(pseudo_id(owner, Pseudo::After)) } else { 0 };
    let mut at = owner;
    loop {
        if let Some(r) = find(at, true) {
            return r + total;
        }
        let Some(parent) = tree.nodes.get(&at).and_then(|n| n.parent) else {
            return total;
        };
        let siblings = children(parent);
        let before = siblings.iter().position(|&s| s == at).unwrap_or(0);
        for &s in siblings[..before].iter().rev() {
            if let Some(r) = find(s, true) {
                return r + own(s, true) + inside(s) + total;
            }
            total += subtree(s, &own, &resets, &children);
        }
        at = parent;
        total += own(at, false);
    }
}

/// A simple icon mask as a tinted image. This covers the common desktop/browser pattern of
/// painting an empty box with `background-color` and cutting an SVG glyph out of it with
/// `mask-image`; it is not general alpha compositing of the element's contents.
fn mask_image(c: &Computed) -> Option<gpui::Img> {
    let (url, color) = c.mask_image.as_ref()?;
    let mut layer = img(css_mask_image(url, *color)?)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .object_fit(ObjectFit::Contain)
        .object_position(point(0.5, 0.5));
    layer.style().corner_radii = c.base.corner_radii.clone();
    Some(layer)
}

/// A background image as a layer under the content, over the background color.
fn bg_image(c: &Computed) -> Option<gpui::Img> {
    let (url, at) = c.bg_image.as_ref()?;
    let mut layer = img(css_image(url)?)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .object_fit(at.fit)
        .object_position(point(at.at.0, at.at.1))
        .tiled(at.repeat);
    layer.style().corner_radii = c.base.corner_radii.clone();
    Some(layer)
}

/// The native `<select>` chevron, tinted with the text color (dimmed when disabled).
/// It is host-drawn because a browser's arrow is not CSS: an author's `background`
/// shorthand must not erase it, while `appearance: none` still removes it.
fn select_chevron(c: &Computed, disabled: bool) -> Option<gpui::Img> {
    if !c.native_appearance || c.mask_image.is_some() || c.bg_image.is_some() {
        return None;
    }
    let ink = if disabled { c.color.opacity(0.3) } else { c.color };
    let rgba = Rgba::from(ink);
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (r, g, b) = (channel(rgba.r), channel(rgba.g), channel(rgba.b));
    let alpha = rgba.a.clamp(0.0, 1.0);
    let url = format!("data:image/svg+xml,%3csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20'%3e%3cpath d='M6.5 8.5l3.5 3.5 3.5-3.5' fill='none' stroke='%23{r:02x}{g:02x}{b:02x}' stroke-opacity='{alpha:.2}' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'/%3e%3c/svg%3e");
    let mut layer = img(css_image(&url)?)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .object_fit(ObjectFit::Contain)
        .object_position(point(1.0, 0.5));
    layer.style().corner_radii = c.base.corner_radii.clone();
    Some(layer)
}

/// A progress, meter or range track: `height` of the box tall, centered, fully rounded, clipping
/// what fills it.
fn gauge_track(height: f32) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(gpui::relative((1.0 - height) / 2.0))
        .h(gpui::relative(height))
        .rounded_full()
        .overflow_hidden()
        .bg(gpui::rgb(0xefefef))
        .border(px(0.5))
        .border_color(gpui::rgb(0xb2b2b2))
}

/// A mask image, tinting inline SVG shapes with the element's background color. SVG fill is
/// inherited by paths that do not set their own, which matches the icon fonts/octicons masks this
/// is intended for.
fn css_mask_image(url: &str, color: Hsla) -> Option<ImageSource> {
    if !url.starts_with("data:image/svg+xml") {
        return css_image(url);
    }
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let (base64, body) = match head.strip_suffix(";base64") {
        Some(_) => (true, body),
        None => (false, body),
    };
    let bytes = match base64 {
        true => decode_base64(body)?,
        false => percent_decode(body),
    };
    let mut svg = String::from_utf8(bytes).ok()?;
    let rgba = Rgba::from(color);
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut paint = format!(
        " fill=\"#{:02x}{:02x}{:02x}\"",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    );
    if rgba.a < 1.0 {
        paint.push_str(&format!(" fill-opacity=\"{}\"", rgba.a));
    }
    if let Some(start) = svg.find("<svg")
        && let Some(end) = svg[start..].find('>')
    {
        svg.insert_str(start + end, &paint);
    }
    Some(ImageSource::from(Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        svg.into_bytes(),
    ))))
}

/// A local file URL as a filesystem path. JS passes `encodePathAsUrl()` values through unchanged
/// when they are already `file:` URLs, as Electron also accepts them.
fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    String::from_utf8(percent_decode(rest)).ok().map(PathBuf::from)
}

/// An SVG image with a CSS percentage polygon baked into its markup as an SVG `clipPath`. gpui's
/// scene graph clips only rectangles and rounded rectangles, so clipping a replaced SVG before it
/// is rasterized covers the common split-image swatch case without renderer-specific masking.
fn clipped_svg_image(url: &str, points: &[(f32, f32)]) -> Option<ImageSource> {
    let image = if url.starts_with("data:") {
        data_image(url)?
    } else {
        let path = file_url_path(url).or_else(|| css_asset(url))?;
        let bytes = std::fs::read(path).ok()?;
        if !bytes.windows(4).any(|w| w == b"<svg") {
            return None;
        }
        Arc::new(Image::from_bytes(ImageFormat::Svg, bytes))
    };
    if image.format != ImageFormat::Svg {
        return None;
    }
    let svg = String::from_utf8(image.bytes.clone()).ok()?;
    let svg = clip_svg_markup(&svg, points)?;
    Some(ImageSource::from(Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        svg.into_bytes(),
    ))))
}

fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let key = format!("{name}={quote}");
        if let Some(start) = tag.find(&key) {
            let start = start + key.len();
            let end = tag[start..].find(quote)? + start;
            return Some(&tag[start..end]);
        }
    }
    None
}

fn svg_size(tag: &str) -> Option<(f32, f32)> {
    let number = |name: &str| {
        xml_attr(tag, name)?
            .trim()
            .trim_end_matches("px")
            .parse::<f32>()
            .ok()
    };
    if let (Some(w), Some(h)) = (number("width"), number("height")) {
        return Some((w, h));
    }
    let view_box = xml_attr(tag, "viewBox")?;
    let values: Vec<f32> = view_box
        .split([',', ' '])
        .filter(|v| !v.is_empty())
        .filter_map(|v| v.parse().ok())
        .collect();
    match values.as_slice() {
        [_, _, w, h] => Some((*w, *h)),
        _ => None,
    }
}

fn clip_number(n: f32) -> String {
    let mut s = format!("{n:.3}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

/// `svg` with `points` (fractions of the image box) applied as a user-space clip path.
fn clip_svg_markup(svg: &str, points: &[(f32, f32)]) -> Option<String> {
    if points.len() < 3 {
        return None;
    }
    let svg_start = svg.find("<svg")?;
    let open_end = svg[svg_start..].find('>')? + svg_start;
    let tag = &svg[svg_start..=open_end];
    let (width, height) = svg_size(tag)?;
    let point_text = points
        .iter()
        .map(|(x, y)| format!("{},{}", clip_number(x * width), clip_number(y * height)))
        .collect::<Vec<_>>()
        .join(" ");
    let close = svg.rfind("</svg>")?;
    let mut out = String::with_capacity(svg.len() + 220);
    out.push_str(&svg[..=open_end]);
    out.push_str("<defs><clipPath id=\"gpuijs-clip\"><polygon points=\"");
    out.push_str(&point_text);
    out.push_str("\"/></clipPath></defs><g clip-path=\"url(#gpuijs-clip)\">");
    out.push_str(&svg[open_end + 1..close]);
    out.push_str("</g>");
    out.push_str(&svg[close..]);
    Some(out)
}

/// A CSS `url()` image: a `data:` URL's, or a file's (see `css_asset`).
fn css_image(url: &str) -> Option<ImageSource> {
    match url.starts_with("data:") {
        true => data_image(url).map(ImageSource::from),
        false => css_asset(url).map(ImageSource::from),
    }
}

/// A `data:` URL's image, percent-encoded or base64; `None` (warned about) if gpui can't decode it.
fn data_image(url: &str) -> Option<Arc<Image>> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let (head, base64) = match head.strip_suffix(";base64") {
        Some(head) => (head, true),
        None => (head, false),
    };
    let mime = head.split(';').next().unwrap_or("").trim();
    let Some(format) = ImageFormat::from_mime_type(mime) else {
        warn_once(&format!("data: URL of type {mime}"));
        return None;
    };
    let bytes = match base64 {
        true => decode_base64(body)?,
        false => percent_decode(body),
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

fn percent_decode(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| std::str::from_utf8(b.get(i + 1..i + 3)?).ok()).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    out
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    };
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=').map(value).collect::<Option<_>>()?;
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &d)| n | (d as u32) << (18 - 6 * i));
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    Some(out)
}

/// A face's identity for "already loaded" purposes: its whole descriptor (family, srcs, weight,
/// style, media), so a re-parsed stylesheet still recognizes it even if faces moved or one was
/// removed, while the same file at another weight or behind another `@media` is its own face.
fn font_face_key(face: &FontFace) -> String {
    format!("{face:?}")
}

/// What a face's next src needs (see `claim_font_src`).
#[derive(Debug, PartialEq)]
enum FontClaim {
    /// Register this src, claimed in `tried`: it is attempted once, whether it loads or not.
    Load(String),
    /// A src already registered (`loaded`) serves this face too: it counts as loaded for the
    /// face without registering the same bytes again (fontdb does not dedupe).
    Reuse,
}

/// The face's next action, in `src` order: `Reuse` at the first already-registered src, else
/// the first src not tried yet, marked tried whether it loads or not (a failed src falls
/// through to the next in the same pass and is never retried, by any face). `None` once the
/// face already loaded (`done`, see `finish_font_face`) or every src was tried and failed —
/// the face's remaining fallbacks are never claimed, but they stay untried for other faces
/// that list them, unlike the one global `tried` set this used to also record them in.
fn claim_font_src(
    tried: &mut HashSet<String>,
    loaded: &HashSet<String>,
    done: &HashSet<String>,
    face: &FontFace,
) -> Option<FontClaim> {
    if done.contains(&font_face_key(face)) {
        return None;
    }
    for src in &face.srcs {
        if loaded.contains(src) {
            return Some(FontClaim::Reuse);
        }
        if tried.insert(src.clone()) {
            return Some(FontClaim::Load(src.clone()));
        }
    }
    None
}

/// Marks a face one of whose srcs loaded (registered, or reused): a later pass (a resize
/// re-registers media-gated faces) must never register one of its fallbacks beside the src
/// that loaded, merging a second font into the family. Per-face only — the fallbacks
/// themselves are not marked tried, so a different face sharing one can still load it.
fn finish_font_face(done: &mut HashSet<String>, face: &FontFace) {
    done.insert(font_face_key(face));
}

/// A `@font-face` `src` url() as font bytes: a `data:` URL's, or a local file's (see `css_asset`:
/// under public/, else as a path, relative ones against the host's working directory).
// shortcut: http(s) fonts aren't fetched: gpui's client here is the null one, and no other
// blocking client is in the dependency tree.
fn font_bytes(src: &str) -> Option<Vec<u8>> {
    if let Some(url) = src.strip_prefix("data:") {
        let (head, body) = url.split_once(',')?;
        let bytes = match head.strip_suffix(";base64") {
            Some(_) => decode_base64(body),
            None => Some(percent_decode(body)),
        };
        return bytes
            .or_else(|| {
                warn_once("@font-face data: url that cannot be decoded");
                None
            })
            .and_then(sfnt_bytes);
    }
    if src.starts_with("http://") || src.starts_with("https://") {
        warn_once("@font-face with an http(s) src (only local files and data: urls are loaded)");
        return None;
    }
    let path = file_url_path(src).or_else(|| css_asset(src))?;
    match std::fs::read(&path) {
        Ok(bytes) => sfnt_bytes(bytes),
        Err(e) => {
            warn_once(&format!("@font-face could not be read: {}: {e}", path.display()));
            None
        }
    }
}

/// Font bytes as raw sfnt, as fontdb parses only raw sfnt (`ttf_parser::RawFace::parse`):
/// a WOFF1 container is inflated to sfnt, a WOFF2 container is rejected (no lightweight
/// pure-Rust decoder with its glyf/loca transforms is in the tree), anything else passes
/// through — unless it is no sfnt at all, which is rejected too (see `valid_sfnt`), so a
/// corrupt file falls through to the face's next src like a missing one.
fn sfnt_bytes(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let sfnt = match bytes.get(..4) {
        Some(b"wOFF") => woff1_to_sfnt(&bytes).or_else(|| {
            warn_once("@font-face woff file that cannot be decompressed");
            None
        }),
        Some(b"wOF2") => {
            warn_once("@font-face woff2 fonts are not supported (use woff, ttf or otf)");
            None
        }
        _ => Some(bytes),
    }?;
    // On Linux fontdb skips unparseable faces without error, so `add_fonts` would report a
    // corrupt src loaded and the face's fallback would never be tried: reject it here.
    match valid_sfnt(&sfnt) {
        true => Some(sfnt),
        false => {
            warn_once("@font-face file that is not a valid font");
            None
        }
    }
}

/// Whether bytes start an sfnt font fontdb could parse a face from: a known version tag
/// (`0x00010000`, `OTTO`, `true`, `typ1`, or a `ttcf` collection holding such a face) and a
/// table directory that fits in the bytes, each table within them. fontdb is not a direct
/// dependency, so this sniff stands in for parsing; it only has to tell a corrupt file
/// from a font.
fn valid_sfnt(bytes: &[u8]) -> bool {
    let u32be = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let u16be = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
    };
    // One face at `at`: tag, table count, and a directory whose tables lie in the bytes.
    let face_ok = |at: usize| -> bool {
        if !matches!(
            bytes.get(at..at + 4),
            Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"typ1")
        ) {
            return false;
        }
        let Some(num_tables) = u16be(at + 4).map(usize::from).filter(|n| *n > 0) else {
            return false;
        };
        if at + 12 + 16 * num_tables > bytes.len() {
            return false;
        }
        (0..num_tables).all(|i| {
            let record = at + 12 + 16 * i;
            let (Some(offset), Some(length)) = (u32be(record + 8), u32be(record + 12)) else {
                return false;
            };
            (offset as usize)
                .checked_add(length as usize)
                .is_some_and(|end| end <= bytes.len())
        })
    };
    if matches!(bytes.get(..4), Some(b"ttcf")) {
        // A collection is usable when a face in it parses (fontdb registers each that does).
        let Some(num_fonts) = u32be(8).map(|n| n as usize).filter(|n| *n > 0) else {
            return false;
        };
        if 12 + 4 * num_fonts > bytes.len() {
            return false;
        }
        (0..num_fonts).any(|i| u32be(12 + 4 * i).is_some_and(|at| face_ok(at as usize)))
    } else {
        face_ok(0)
    }
}

/// A WOFF1 container as raw sfnt: tables are zlib-inflated unless stored literally
/// (compressed length equal to original), then laid out behind an sfnt directory.
fn woff1_to_sfnt(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let u32be = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    };
    let u16be = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
    };
    if data.len() < 44 || &data[..4] != b"wOFF" {
        return None;
    }
    let flavor = u32be(4)?;
    let num_tables = u16be(12)? as usize;
    if num_tables == 0 || data.len() < 44 + 20 * num_tables {
        return None;
    }
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let at = 44 + 20 * i;
        let tag: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
        let offset = u32be(at + 4)? as usize;
        let comp_len = u32be(at + 8)? as usize;
        let orig_len = u32be(at + 12)? as usize;
        let checksum = u32be(at + 16)?;
        let stored = data.get(offset..offset + comp_len)?;
        let table = match comp_len == orig_len {
            true => stored.to_vec(),
            false => {
                let mut table = Vec::with_capacity(orig_len);
                flate2::read::ZlibDecoder::new(stored)
                    .take(orig_len as u64 + 1)
                    .read_to_end(&mut table)
                    .ok()?;
                if table.len() != orig_len {
                    return None;
                }
                table
            }
        };
        tables.push((tag, checksum, table));
    }
    // sfnt header search parameters for num_tables directory entries.
    let entry_selector = usize::BITS - num_tables.leading_zeros() - 1;
    let search_range = (1usize << entry_selector) * 16;
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    out.extend_from_slice(&(search_range as u16).to_be_bytes());
    out.extend_from_slice(&(entry_selector as u16).to_be_bytes());
    out.extend_from_slice(&((num_tables * 16 - search_range) as u16).to_be_bytes());
    // Table offsets, each aligned to 4 bytes after the header and directory.
    let mut offsets = Vec::with_capacity(num_tables);
    let mut at = 12 + 16 * num_tables;
    for (_, _, table) in &tables {
        at = at.div_ceil(4) * 4;
        offsets.push(at);
        at += table.len();
    }
    for ((tag, checksum, table), offset) in tables.iter().zip(&offsets) {
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(*offset as u32).to_be_bytes());
        out.extend_from_slice(&(table.len() as u32).to_be_bytes());
    }
    for ((_, _, table), offset) in tables.iter().zip(&offsets) {
        out.resize(*offset, 0);
        out.extend_from_slice(table);
    }
    Some(out)
}

/// A CSS `url()` as a local file, as JS's `assetPath` resolves `<img src>`: root-relative URLs are
/// under the app's public/ dir (beside the packaged app's executable once built).
// shortcut: remote and `data:` URLs aren't loaded; JS downloads only `<img src>`.
fn css_asset(url: &str) -> Option<PathBuf> {
    if url.contains("://") {
        warn_once("url() that is remote");
        return None;
    }
    let public = std::env::var_os("GPUIJS_PUBLIC")
        .map(PathBuf::from)
        .or_else(|| Some(std::env::current_exe().ok()?.parent()?.parent()?.join("Resources/public")))?;
    let file = public.join(url.trim_start_matches('/'));
    match file.exists() {
        true => Some(file),
        false => Some(PathBuf::from(url)).filter(|f| f.exists()),
    }
}

/// Inline text with CSS whitespace collapsing and per-span highlight runs.
#[derive(Clone, Default)]
struct Paragraph {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// Some text kept its whitespace (`white-space: pre…`), so the end isn't trimmed.
    kept: bool,
    /// Has a `<br>`: a paragraph of only line breaks still takes a line.
    broke: bool,
    /// In editable content: where each node's text landed, to map caret offsets (see `editing`).
    segments: Option<Vec<Segment>>,
}

impl Paragraph {
    fn push(&mut self, text: &str, ws: Ws, style: HighlightStyle) {
        self.push_node(None, text, ws, style);
    }

    fn push_node(&mut self, node: Option<u64>, text: &str, ws: Ws, style: HighlightStyle) {
        let start = self.text.len();
        let mut bytes = Vec::new();
        let map = node.is_some() && self.segments.is_some();
        for c in text.chars() {
            if map {
                bytes.extend(std::iter::repeat_n(self.text.len(), c.len_utf16()));
            }
            let keep = match ws {
                Ws::Collapse => false,
                Ws::Lines => c == '\n',
                Ws::Preserve => true,
            };
            if keep || !c.is_whitespace() {
                if c == '\n' && ws == Ws::Lines {
                    let len = self.trim_trailing_spaces();
                    if map {
                        bytes.iter_mut().for_each(|b| *b = (*b).min(len));
                    }
                }
                self.text.push(c);
            } else if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                self.text.push(' ');
            }
        }
        self.kept |= ws != Ws::Collapse;
        if self.text.len() > start && style != HighlightStyle::default() {
            self.highlights.push((start..self.text.len(), style));
        }
        if let (Some(node), Some(segments)) = (node.filter(|_| map), &mut self.segments) {
            bytes.push(self.text.len());
            segments.push(Segment { node, bytes });
        }
    }

    /// The trailing spaces before a line break go: what was recorded past them (segment bytes,
    /// highlights) now points into the next line — mid-char, for multibyte text there. Cap it
    /// all at the trim point, where the break itself lands. Returns the trimmed length.
    fn trim_trailing_spaces(&mut self) -> usize {
        let len = self.text.trim_end_matches(' ').len();
        self.text.truncate(len);
        if let Some(segments) = &mut self.segments {
            for s in segments.iter_mut() {
                for b in &mut s.bytes {
                    *b = (*b).min(len);
                }
            }
        }
        for (r, _) in &mut self.highlights {
            r.start = r.start.min(len);
            r.end = r.end.min(len);
        }
        len
    }

    /// Gives the ranges their text `color`, splitting the highlights at their edges (gpui's
    /// runs must be sequential and disjoint): `::selection` in editable content.
    fn recolor(&mut self, ranges: &[Range<usize>], color: gpui::Hsla) {
        if ranges.is_empty() {
            return;
        }
        // Selection bytes can be stale against this text (made before it was trimmed or
        // replaced): clamp them to it and its char boundaries before they split any run.
        let ranges: Vec<Range<usize>> = ranges.iter().map(|r| editing::clamp_range_to_text(&self.text, r.clone())).collect();
        let ranges = &ranges;
        let len = self.text.len();
        let mut cuts = vec![0, len];
        for (r, _) in &self.highlights {
            cuts.push(r.start.min(len));
            cuts.push(r.end.min(len));
        }
        for r in ranges {
            cuts.push(r.start.min(len));
            cuts.push(r.end.min(len));
        }
        cuts.sort_unstable();
        cuts.dedup();
        let mut out = Vec::new();
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            if a >= b {
                continue;
            }
            let mut style = self
                .highlights
                .iter()
                .find(|(r, _)| r.start <= a && a < r.end)
                .map_or(HighlightStyle::default(), |(_, s)| *s);
            if ranges.iter().any(|r| r.start <= a && a < r.end) {
                style.color = Some(color);
            }
            if style != HighlightStyle::default() {
                out.push((a..b, style));
            }
        }
        self.highlights = out;
    }

    /// `<br>`: the line ends here, whatever the white-space.
    fn line_break(&mut self, node: Option<u64>) {
        self.trim_trailing_spaces();
        if let (Some(node), Some(segments)) = (node, &mut self.segments) {
            segments.push(Segment { node, bytes: vec![self.text.len()] });
        }
        self.text.push('\n');
        self.broke = true;
    }

    fn finish(mut self) -> Option<StyledText> {
        // As in browsers, a final newline doesn't start another line: preformatted text's, or a
        // last `<br>`'s (`a<br><br>` is two lines).
        let len = match self.kept {
            true => self.text.strip_suffix('\n').unwrap_or(&self.text).len(),
            false => {
                let text = self.text.trim_end_matches(' ');
                text.strip_suffix('\n').unwrap_or(text).len()
            }
        };
        self.text.truncate(len);
        if self.text.is_empty() {
            if !self.broke {
                return None;
            }
            // An empty line's height (an editor's empty `<p><br></p>`).
            self.text.push('\u{200B}');
        }
        for (range, _) in &mut self.highlights {
            // The trim above can strand a highlight past (or inside) the text's new end.
            *range = editing::clamp_range_to_text(&self.text[..len], range.clone());
        }
        self.highlights.retain(|(r, _)| !r.is_empty());
        Some(StyledText::new(SharedString::from(self.text)).with_highlights(self.highlights))
    }
}

/// Whether an inline element's start or end margin must be honored: a margin
/// moves the text it precedes/follows, so the plain paragraph path (which
/// carries only font styles) would silently drop it; the word-boxes path
/// applies `margin.left`/`margin.right` to the first/last word.
fn inline_margins(s: &StyleRefinement) -> bool {
    let nonzero = |l: &Option<Length>| match l {
        Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(p)))) => *p != px(0.0),
        Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Rems(r)))) => r.0 != 0.0,
        Some(Length::Definite(DefiniteLength::Fraction(f))) => *f != 0.0,
        Some(Length::Definite(DefiniteLength::Calc(f, p))) => *f != 0.0 || *p != px(0.0),
        Some(Length::Definite(DefiniteLength::Expr(_))) => true,
        _ => false,
    };
    nonzero(&s.margin.left) || nonzero(&s.margin.right)
}

/// An inline element that draws a box around its text: a background, padding or
/// border, or a start/end margin the word-boxes path has to place.
fn inline_box(s: &StyleRefinement) -> bool {
    let (p, b) = box_edges(s);
    let painted = s.background.as_ref().is_some_and(|f| f.color().is_none_or(|c| !c.is_transparent()));
    painted || p.iter().chain(&b).any(|&e| e > 0.0) || inline_margins(s)
}

/// `-l`, for a padding that must not move the line.
fn negate(l: DefiniteLength) -> DefiniteLength {
    match l {
        DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => DefiniteLength::Absolute(AbsoluteLength::Pixels(-p)),
        DefiniteLength::Absolute(AbsoluteLength::Rems(r)) => DefiniteLength::Absolute(AbsoluteLength::Rems(gpui::Rems(-r.0))),
        // shortcut: percent padding moves the line.
        _ => DefiniteLength::Absolute(AbsoluteLength::Pixels(px(0.0))),
    }
}

fn highlight(t: &TextStyleRefinement) -> HighlightStyle {
    HighlightStyle {
        color: t.color,
        font_weight: t.font_weight,
        font_style: t.font_style,
        background_color: t.background_color,
        underline: t.underline,
        strikethrough: t.strikethrough,
        fade_out: None,
    }
}

/// The padding to report for a measured box. Layout gives relative and mixed lengths, but is
/// rounded to device pixels; a purely absolute length keeps its exact CSS value instead.
fn reported_padding(l: Option<DefiniteLength>, resolved: f32) -> f32 {
    match l {
        Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(p))) => f32::from(p),
        Some(DefiniteLength::Absolute(AbsoluteLength::Rems(r))) => r.0 * REM,
        Some(DefiniteLength::Calc(0.0, p)) => f32::from(p),
        _ => resolved,
    }
}

/// Padding and border widths in px (top, right, bottom, left), for `getComputedStyle`; lengths
/// other than px and rem count as 0.
fn box_edges(s: &StyleRefinement) -> ([f32; 4], [f32; 4]) {
    let abs = |l: Option<AbsoluteLength>| match l {
        Some(AbsoluteLength::Pixels(p)) => f32::from(p),
        Some(AbsoluteLength::Rems(r)) => r.0 * crate::css::props::REM,
        None => 0.0,
    };
    let def = |l: Option<DefiniteLength>| match l {
        Some(DefiniteLength::Absolute(a)) => abs(Some(a)),
        _ => 0.0,
    };
    let (p, b) = (&s.padding, &s.border_widths);
    (
        [def(p.top), def(p.right), def(p.bottom), def(p.left)],
        [abs(b.top), abs(b.right), abs(b.bottom), abs(b.left)],
    )
}
