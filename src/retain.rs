//! Boxes drawn again unchanged. A full draw records what each box it builds adds to the frame as
//! it prepaints and paints (`Recorder`); the next full draw, a box nothing under it changed since
//! is replayed from that record (`Retained`) instead of being built, laid out and painted again,
//! as ui replays its cached views. Hovering a row or typing a key changes a few boxes of
//! thousands, and a full rebuild took ~15 ms.
//!
//! A replay is only right where the box is drawn as before: same size, clip and inherited text
//! style. One that only moved (scrolled) is drawn moved, when that is exact: by whole device
//! pixels, nothing cut by its clip moving into view, and nothing in it that depends on where it
//! is (see `Record::movable`). Otherwise it asks for the frame to be drawn again before it shows,
//! with that box built (`missed`).

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use ui::{
    AnyElement, App, Bounds, Clip, ClipMove, ContentMask, Element, ElementId, GlobalElementId, 
    IntoElement, LayoutId, PaintIndex, Pixels, Point, PrepaintStateIndex, TextStyle, Window,
};

use crate::editing::Para;
use crate::render::Measure;
use crate::tree::{IdMap, IdSet};

/// What a box added to the frame drawn as `frame`, and what that drawing depended on.
pub struct Record {
    pub frame: u64,
    prepaint: Range<PrepaintStateIndex>,
    paint: Range<PaintIndex>,
    bounds: Bounds<Pixels>,
    clip: Clip,
    text: TextStyle,
    /// Boxes recorded while this one was, whose ranges lie inside its own.
    kids: Vec<u64>,
    /// What the box's build added to per-frame lists the replay must add again: the SVG pictures
    /// it showed (kept only while shown), its editable paragraphs and its measured boxes.
    pub svgs: Rc<[String]>,
    pub editables: Rc<[Para]>,
    pub measured: Rc<[(u64, Measure)]>,
    /// `ui::assets_loaded()` when built, if it shows images (one loading paints nothing yet).
    pub assets: Option<u64>,
    /// Nothing in it is built from where it is: a culled list (what shows of it), editable or
    /// inline measured text (hit-tested and reported where it was laid out).
    pub movable: bool,
}

/// Records kept between frames, and the bookkeeping recording them takes.
#[derive(Default)]
pub struct Records {
    pub map: RefCell<IdMap<Record>>,
    /// Full draws so far; a record replays only in the draw after its own.
    pub frame: Cell<u64>,
    /// The boxes being prepainted, innermost last, each with the boxes recorded inside it so far.
    open: RefCell<Vec<(u64, Vec<u64>)>>,
    /// Replays found moved or resized: built in the draw that redoes this one.
    pub missed: RefCell<IdSet>,
    /// Measured boxes inside boxes drawn moved this draw, and by how much: JS hears where they are.
    pub moved: RefCell<Vec<(Rc<[(u64, Measure)]>, Point<Pixels>)>>,
}

impl Records {
    /// Whether `id` has a record this draw can replay.
    pub fn replayable(&self, id: u64) -> Option<std::cell::Ref<'_, Record>> {
        let frame = self.frame.get();
        std::cell::Ref::filter_map(self.map.borrow(), |m| m.get(&id).filter(|r| r.frame + 1 == frame)).ok()
    }

    /// Drops records too old to replay (boxes no longer drawn).
    pub fn prune(&self) {
        let frame = self.frame.get();
        self.map.borrow_mut().retain(|_, r| r.frame + 2 >= frame);
    }

    /// The records inside the scroller `id`, recorded the draw before, that can't be drawn moved as
    /// it scrolls by `offset` (see `unmovable`), into `out`. `drawn` is `drawn_children`.
    pub fn unmovable_scrolled(
        &self,
        window: &Window,
        id: u64,
        bounds: Bounds<Pixels>,
        offset: Point<Pixels>,
        out: &mut impl Extend<u64>,
        drawn: &IdMap<Vec<u64>>,
    ) {
        let map = self.map.borrow();
        let frame = self.frame.get().wrapping_sub(1);
        let inside = drawn.get(&id).cloned().unwrap_or_default();
        // The scroller's clip stays where it is, around what it scrolls. One built every draw (the
        // page's root, or with a `<select>` inside) has no record; its `bounds` are at least its clip.
        let clip = map
            .get(&id)
            .filter(|r| r.frame == frame)
            .and_then(|r| r.kids.iter().find_map(|k| Some(map.get(k)?.clip.mask.clone())))
            .unwrap_or(ContentMask { bounds, ..Default::default() });
        let inside = inside.into_iter().map(|k| (k, clip.clone())).collect();
        let scroller = Some(ui::layout_place_for(&ElementId::unique(id)));
        unmovable(window, &map, frame, inside, offset, scroller, out, Some(drawn));
    }

    /// The boxes the draw before recorded and those around them, by the box each is in in the
    /// document (`parent`). A long list's children left out of the draw aren't in it: walking
    /// those, a scroll took longer the longer the document.
    pub fn drawn_children(&self, parent: &dyn Fn(u64) -> Option<u64>) -> IdMap<Vec<u64>> {
        let frame = self.frame.get().wrapping_sub(1);
        let mut drawn: IdMap<Vec<u64>> = IdMap::default();
        let mut seen = IdSet::default();
        for (&id, _) in self.map.borrow().iter().filter(|(_, r)| r.frame == frame) {
            let mut at = id;
            while seen.insert(at)
                && let Some(p) = parent(at)
            {
                drawn.entry(p).or_default().push(at);
                at = p;
            }
        }
        drawn
    }

    fn open(&self, id: u64) {
        self.open.borrow_mut().push((id, Vec::new()));
    }

    /// Closes `id`'s prepaint: the boxes recorded inside it, and it joins its parent's.
    fn close(&self) -> Vec<u64> {
        let mut open = self.open.borrow_mut();
        let (id, kids) = open.pop().unwrap_or_default();
        if let Some((_, parent)) = open.last_mut() {
            parent.push(id);
        }
        kids
    }

    /// Moves the records inside a replayed one (`kids`, recorded within `from`) to where the replay
    /// put them (`to` starts), as current in this draw, and where on screen if it moved. Ones not
    /// inside it (drawn deferred, as a raised box is) aren't moved and won't replay.
    fn rebase(
        &self,
        kids: Vec<u64>,
        from: (&Range<PrepaintStateIndex>, &Range<PaintIndex>),
        to: (&PrepaintStateIndex, &PaintIndex),
        moved: Option<&ClipMove>,
        scale: f32,
    ) {
        let frame = self.frame.get();
        let mut map = self.map.borrow_mut();
        let mut stack = kids;
        while let Some(id) = stack.pop() {
            let Some(r) = map.get_mut(&id) else { continue };
            let inside = r.frame + 1 == frame
                && r.prepaint.start.within(from.0)
                && r.prepaint.end.within(from.0)
                && r.paint.start.within(from.1)
                && r.paint.end.within(from.1);
            if !inside {
                continue;
            }
            r.prepaint = r.prepaint.start.rebase(&from.0.start, to.0)..r.prepaint.end.rebase(&from.0.start, to.0);
            r.paint = r.paint.start.rebase(&from.1.start, to.1)..r.paint.end.rebase(&from.1.start, to.1);
            r.frame = frame;
            if let Some(m) = moved {
                r.bounds.origin = r.bounds.origin + m.offset;
                // shortcut: a clip inside that reached past the moved box's, and wasn't kept, isn't
                // recovered exactly; the box then misses its next replay and is built.
                r.clip = m.clip(&r.clip, scale);
            }
            stack.extend_from_slice(&r.kids);
        }
    }
}

/// A box built this draw, recording what it draws.
pub struct Recorder {
    pub id: u64,
    pub inner: AnyElement,
    pub records: Rc<Records>,
    pub svgs: Rc<[String]>,
    pub editables: Rc<[Para]>,
    pub measured: Rc<[(u64, Measure)]>,
    pub assets: Option<u64>,
    pub movable: bool,
}

#[derive(Default)]
pub struct Prepainted {
    range: Range<PrepaintStateIndex>,
    kids: Vec<u64>,
    bounds: Bounds<Pixels>,
    clip: Clip,
    text: TextStyle,
}

impl IntoElement for Recorder {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Recorder {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let start = window.prepaint_index();
        self.records.open(self.id);
        self.inner.prepaint(window, cx);
        let kids = self.records.close();
        Prepainted {
            range: start..window.prepaint_index(),
            kids,
            bounds,
            clip: window.clip(),
            text: window.text_style(),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let start = window.paint_index();
        self.inner.paint(window, cx);
        let p = std::mem::take(prepainted);
        let record = Record {
            frame: self.records.frame.get(),
            prepaint: p.range,
            paint: start..window.paint_index(),
            bounds: p.bounds,
            clip: p.clip,
            text: p.text,
            kids: p.kids,
            svgs: self.svgs.clone(),
            editables: self.editables.clone(),
            measured: self.measured.clone(),
            assets: self.assets,
            movable: self.movable,
        };
        self.records.map.borrow_mut().insert(self.id, record);
    }
}

/// A box drawn again from its record (see `Records::replayable`), its layout kept by the layout
/// engine (`Window::reuse_layout`).
pub struct Retained {
    pub id: u64,
    pub records: Rc<Records>,
}

pub struct Replay {
    /// The record's prepaint range, and where the replay of it started.
    old: Range<PrepaintStateIndex>,
    start: PrepaintStateIndex,
    moved: Option<ClipMove>,
}

/// The records of `boxes` (current in draw `frame`) that can't be drawn moved by `offset`, and the
/// ones inside those that can't either, into `out`. Each box comes with at most what any clip
/// inside it becomes once moved. `scroller` scrolled them (its layout place), if known. Inside a box are its children in the document, if `drawn` (one
/// recorded apart from it, as CodeMirror's absolutely placed line numbers are, missed its replay
/// otherwise), else the boxes recorded inside it.
pub fn unmovable(
    window: &Window,
    map: &IdMap<Record>,
    frame: u64,
    mut boxes: Vec<(u64, ContentMask<Pixels>)>,
    offset: Point<Pixels>,
    scroller: Option<u64>,
    out: &mut impl Extend<u64>,
    drawn: Option<&IdMap<Vec<u64>>>,
) {
    while let Some((id, most)) = boxes.pop() {
        let record = map.get(&id).filter(|k| k.frame == frame);
        let by = |k: &Record| scroller.filter(|&s| k.clip.in_scroller(s));
        if record.is_some_and(|k| movable(window, k, offset, by(k), &most)) {
            continue;
        }
        if record.is_some() {
            out.extend([id]);
        }
        let inside = drawn.and_then(|d| d.get(&id).cloned()).or_else(|| record.map(|k| k.kids.clone())).unwrap_or_default();
        boxes.extend(inside.into_iter().map(|k| (k, most.clone())));
    }
}

/// Whether `r` can be drawn moved by `offset`, into a clip that is at most `most`: by whole device
/// pixels, its clips move with it (see `Window::movable`), and nothing it left out as cut by its
/// clip moves into view (a box taller than its scroller is drawn moved too). What `scroller`, the
/// one that scrolled it, hid of it was kept to come into view.
fn movable(window: &Window, r: &Record, offset: Point<Pixels>, scroller: Option<u64>, most: &ContentMask<Pixels>) -> bool {
    let scale = window.scale_factor();
    let whole = |v: Pixels| (f32::from(v) * scale).fract() == 0.0;
    r.movable
        && whole(offset.x)
        && whole(offset.y)
        && window.movable(&r.prepaint, &r.paint, &r.clip.mask, offset, scroller, |cut| {
            most.bounds.intersect(&Bounds { origin: cut.origin + offset, size: cut.size }).is_empty()
        })
}

impl IntoElement for Retained {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Retained {
    type RequestLayoutState = ();
    /// None without a record.
    type PrepaintState = Option<Replay>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = window.reuse_layout(&ElementId::unique(self.id)).unwrap_or_else(|| {
            self.records.missed.borrow_mut().insert(self.id);
            window.request_layout(ui::Style::default(), [], cx)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        let clip = window.clip();
        let (old, moved) = {
            let map = self.records.map.borrow();
            let r = map.get(&self.id)?;
            let same = !self.records.missed.borrow().contains(&self.id)
                && r.bounds.size == bounds.size
                && r.text == window.text_style();
            let offset = bounds.origin - r.bounds.origin;
            let scroller = r.clip.scrolled(&clip, offset);
            let replay = match (same, offset == Point::default() && r.clip.mask == clip.mask) {
                (true, true) => Some((r.prepaint.clone(), None)),
                // Moved, or its clip changed (a clip above it moved).
                (true, false) if movable(window, r, offset, scroller, &clip.mask) => Some((
                    r.prepaint.clone(),
                    Some(ClipMove::new(offset, r.clip.clone(), clip.clone())),
                )),
                _ => None,
            };
            // A miss still replays where it was, in this frame that won't show: so the records
            // inside it stay current, and replay inside it when it is built.
            replay.unwrap_or_else(|| {
                let mut missed = self.records.missed.borrow_mut();
                missed.insert(self.id);
                // The boxes inside one that can't move can't either when they too cross a clip's
                // edge: built in the same redo, not found a level per redo.
                if same {
                    let inside = r.kids.iter().map(|&k| (k, clip.mask.clone())).collect();
                    unmovable(window, &map, r.frame, inside, offset, scroller, &mut *missed, None);
                } else {
                    // What changed size with it (rows whose rounded height flips as a list moves by
                    // a fraction) would miss too, a level per redo, and after two the whole window
                    // is built again.
                    let mut inside = r.kids.clone();
                    while let Some(k) = inside.pop() {
                        if let Some(kr) = map.get(&k).filter(|kr| kr.frame == r.frame) {
                            missed.insert(k);
                            inside.extend(&kr.kids);
                        }
                    }
                }
                window.redraw_before_present();
                (r.prepaint.clone(), None)
            })
        };
        let start = window.prepaint_index();
        match &moved {
            Some(m) => window.replay_prepaint_moved(old.clone(), m),
            None => window.replay_prepaint(old.clone()),
        }
        // It joins its parent's record, as a recorded box does.
        self.records.open(self.id);
        self.records.close();
        Some(Replay { old, start, moved })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        replayed: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let Some(Replay { old, start, moved }) = replayed.take() else { return };
        let Some(paint) = self.records.map.borrow().get(&self.id).map(|r| r.paint.clone()) else {
            return;
        };
        let paint_start = window.paint_index();
        match &moved {
            Some(m) => window.replay_paint_moved(paint.clone(), m),
            None => window.replay_paint(paint.clone()),
        }
        let (kids, measured) = match self.records.map.borrow_mut().get_mut(&self.id) {
            Some(r) => (std::mem::take(&mut r.kids), r.measured.clone()),
            None => return,
        };
        self.records.rebase(kids.clone(), (&old, &paint), (&start, &paint_start), moved.as_ref(), window.scale_factor());
        if let Some(m) = &moved
            && !measured.is_empty()
        {
            self.records.moved.borrow_mut().push((measured, m.offset));
        }
        if let Some(r) = self.records.map.borrow_mut().get_mut(&self.id) {
            r.prepaint = start.clone()..old.end.rebase(&old.start, &start);
            r.paint = paint_start..window.paint_index();
            r.kids = kids;
            r.frame = self.records.frame.get();
            if let Some(m) = &moved {
                r.bounds.origin = r.bounds.origin + m.offset;
                r.clip = m.clip(&r.clip, window.scale_factor());
            }
        }
    }
}
