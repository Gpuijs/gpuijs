//! Synchronous Range and caret queries over the boxes and text laid out by GPUI.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Point, StyledText, TextLayout, TransformationMatrix,
    WeakEntity, Window, point, px,
};
use lightningcss::properties::overflow::OverflowKeyword;
use serde_json::{Value, json};

use crate::css::cascade::PSEUDO_TEXT;
use crate::css::props::{Disp, TextCase};
use crate::editing::Segment;
use crate::geometry::{layout_position, viewport_bounds};
use crate::protocol::RangePart;
use crate::tree::{IdMap, IdSet};

use super::Root;

type BoxSlot = Rc<Cell<Option<Bounds<Pixels>>>>;

fn case_units(case: TextCase, c: char, word_start: bool) -> usize {
    match case {
        TextCase::Upper => c.to_uppercase().map(char::len_utf16).sum(),
        TextCase::Lower => c.to_lowercase().map(char::len_utf16).sum(),
        TextCase::Capitalize if word_start && c.is_alphanumeric() => {
            c.to_uppercase().map(char::len_utf16).sum()
        }
        _ => c.len_utf16(),
    }
}

/// The inline renderer maps displayed text, including case expansions such as ß → SS.
/// Translate DOM offsets and include the whole scalar when only one UTF-16 half is selected.
fn displayed_offsets(text: &str, case: TextCase, start: usize, end: usize) -> (usize, usize) {
    if text.is_ascii() {
        return (start, end);
    }
    let mut source = 0;
    let mut displayed = 0;
    let mut first = None;
    let mut word_start = true;
    for c in text.chars() {
        let next = source + c.len_utf16();
        let length = case_units(case, c, word_start);
        if start < next && first.is_none() {
            first = Some(displayed);
        }
        if end < next {
            let last = if start != end && end > source {
                displayed + length
            } else {
                displayed
            };
            return (first.unwrap_or(displayed), last);
        }
        source = next;
        displayed += length;
        word_start = c.is_whitespace();
    }
    (first.unwrap_or(displayed), displayed)
}

fn source_offset(text: &str, case: TextCase, offset: usize) -> usize {
    if text.is_ascii() || matches!(case, TextCase::None) {
        return offset;
    }
    let (mut source, mut displayed, mut word_start) = (0, 0, true);
    for c in text.chars() {
        let next = displayed + case_units(case, c, word_start);
        if offset < next {
            // A caret in an expanded character must snap to a boundary of the source scalar.
            return source
                + if offset - displayed >= next - offset {
                    c.len_utf16()
                } else {
                    0
                };
        }
        source += c.len_utf16();
        displayed = next;
        word_start = c.is_whitespace();
    }
    source
}

struct TextPlacement {
    layout: TextLayout,
    segments: Rc<Vec<Segment>>,
    /// Word boxes may display just one slice of a paragraph's byte offsets.
    bytes: Range<usize>,
    transform: Cell<Option<TransformationMatrix>>,
}

struct TextFragment {
    placement: Rc<TextPlacement>,
    segment: usize,
}

/// A probe on the text element itself so its layout, transform, and paint stay in the same
/// native subtree. The usual unobserved text path still uses StyledText directly.
struct MeasuredText {
    text: StyledText,
    placement: Rc<TextPlacement>,
}

impl IntoElement for MeasuredText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for MeasuredText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        self.text.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.text.source_location()
    }

    fn request_layout(
        &mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>,
        window: &mut Window, cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>, layout: &mut (), window: &mut Window, cx: &mut App,
    ) {
        self.placement.transform.set(window.prepaint_transform());
        self.text.prepaint(id, inspector, bounds, layout, window, cx);
    }

    fn paint(
        &mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>, layout: &mut (), prepaint: &mut (), window: &mut Window, cx: &mut App,
    ) {
        self.text.paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

#[derive(Default)]
pub(super) struct RangeGeometry {
    nodes: IdSet,
    text: IdSet,
    boxes: IdMap<BoxSlot>,
    fragments: RefCell<IdMap<Vec<TextFragment>>>,
    caret: RefCell<Vec<Rc<TextPlacement>>>,
    collecting_carets: bool,
    carets_current: bool,
}

impl RangeGeometry {
    fn begin(&mut self, parts: &[RangePart]) {
        self.nodes.extend(parts.iter().map(RangePart::id));
        for part in parts {
            match *part {
                RangePart::Text { id, .. } => {
                    self.text.insert(id);
                }
                RangePart::Element { id } => {
                    self.boxes.entry(id).or_default();
                }
            }
        }
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.nodes.iter().copied()
    }

    pub(super) fn box_slot(&self, id: u64) -> Option<BoxSlot> {
        self.boxes.get(&id).cloned()
    }

    pub(super) fn wants_text(&self, id: u64) -> bool {
        self.collecting_carets || self.text.contains(&id)
    }

    pub(super) fn clear_fragments(&mut self) {
        self.fragments.get_mut().clear();
        self.caret.get_mut().clear();
        self.carets_current = false;
        for slot in self.boxes.values() {
            slot.set(None);
        }
    }

    pub(super) fn register_text(
        &self,
        text: StyledText,
        segments: Option<&Rc<Vec<Segment>>>,
        bytes: Range<usize>,
    ) -> AnyElement {
        let Some(segments) = segments.filter(|_| self.collecting_carets || !self.text.is_empty()) else {
            return text.into_any_element();
        };
        let placement = Rc::new(TextPlacement {
            layout: text.layout().clone(),
            segments: segments.clone(),
            bytes,
            transform: Cell::new(None),
        });
        if self.collecting_carets {
            self.caret.borrow_mut().push(placement.clone());
        } else {
            let mut fragments = self.fragments.borrow_mut();
            for (segment, span) in segments.iter().enumerate() {
                if self.text.contains(&span.node) && span.bytes[0] <= placement.bytes.end
                    && *span.bytes.last().unwrap() >= placement.bytes.start
                {
                    fragments.entry(span.node).or_default().push(TextFragment {
                        placement: placement.clone(),
                        segment,
                    });
                }
            }
        }
        MeasuredText { text, placement }.into_any_element()
    }

    fn text_rects(&self, id: u64, start: usize, end: usize) -> Vec<Bounds<Pixels>> {
        let fragments = self.fragments.borrow();
        let Some(placements) = fragments.get(&id) else {
            return Vec::new();
        };
        let mut rects: Vec<(Bounds<Pixels>, Option<TransformationMatrix>)> = Vec::new();
        let collapsed = start == end;
        for fragment in placements {
            let p = &fragment.placement;
            let segment = &p.segments[fragment.segment];
            let source_end = segment.start + segment.bytes.len() - 1;
            if start > source_end || end < segment.start {
                continue;
            }
            let a = segment.byte(start);
            let b = segment.byte(end);
            let from = a.max(p.bytes.start);
            let to = b.min(p.bytes.end);
            if from > to || (from == to && !collapsed) {
                continue;
            }
            let boxes = p
                .layout
                .rects_for_range(from - p.bytes.start..to - p.bytes.start);
            if collapsed {
                if !boxes.is_empty() {
                    return boxes.into_iter().map(|rect| viewport_bounds(rect, p.transform.get())).collect();
                }
                continue;
            }
            let transform = p.transform.get();
            for rect in boxes {
                if let Some((last, previous_transform)) = rects.last_mut()
                    && *previous_transform == transform
                    && last.top() == rect.top()
                    && last.size.height == rect.size.height
                    && rect.left() >= last.left()
                    && rect.left() <= last.right() + px(1.0)
                {
                    last.size.width = last.right().max(rect.right()) - last.left();
                } else {
                    rects.push((rect, transform));
                }
            }
        }
        rects.into_iter().map(|(rect, transform)| viewport_bounds(rect, transform)).collect()
    }
}

pub(super) fn write_geometry(root: &Root, value: Value) {
    let reply = json!({ "value": value, "rects": root.rects.borrow_mut().take_pending() });
    if let Err(error) = writeln!(root.sync_pipe.borrow_mut(), "{reply}") {
        eprintln!("[gpuijs] failed to answer text geometry inspection: {error}");
    }
}

impl Root {
    pub(super) fn inspect_caret(
        this: &WeakEntity<Self>,
        [x, y]: [f32; 2],
        window: &mut Window,
        cx: &mut App,
    ) {
        let size = window.viewport_size();
        let at = point(px(x), px(y));
        if !(x >= 0.0 && y >= 0.0 && at.x < size.width && at.y < size.height) {
            let _ = this.update(cx, |root, _| write_geometry(root, Value::Null));
            return;
        }
        let Ok(draw) = this.update(cx, |root, cx| {
            let draw = !root.range_geometry.carets_current || !root.can_reuse_layout(window);
            if draw {
                root.range_geometry.collecting_carets = true;
                cx.notify();
            }
            draw
        }) else {
            return;
        };
        if draw {
            window.draw_settled(cx).clear();
        }
        let hits: Vec<_> = window
            .hitbox_tags_at(at)
            .map(|id| id & (PSEUDO_TEXT - 1))
            .collect();
        let _ = this.update(cx, |root, cx| {
            root.range_geometry.collecting_carets = false;
            root.range_geometry.carets_current = true;
            let result = hits.first().copied().and_then(|id| {
                if let Some(input) = root.inputs.get(&id) {
                    return input
                        .entity
                        .read(cx)
                        .caret_offset_at(at)
                        .map(|offset| (id, offset));
                }
                root.caret_in_text(&hits, id, at)
            });
            write_geometry(root, json!(result));
        });
    }

    fn caret_in_text(&self, hits: &[u64], hit: u64, at: Point<Pixels>) -> Option<(u64, usize)> {
        let inside_hit = |mut id| {
            while let Some(node) = self.tree.nodes.get(&id) {
                if id == hit {
                    return true;
                }
                // A clipped descendant can still have layout outside its parent's hitbox.
                if self.styles.get(&id).is_some_and(|style| {
                    style.disp != Disp::Contents
                        && style
                            .overflow
                            .iter()
                            .any(|o| *o != OverflowKeyword::Visible)
                }) && !hits.contains(&id)
                {
                    break;
                }
                let Some(parent) = node.parent else { break };
                id = parent;
            }
            false
        };
        let placements = self.range_geometry.caret.borrow();
        let (_, id, offset) = placements
            .iter()
            .rev()
            .filter_map(|placement| {
                let transform = placement.transform.get();
                let local = layout_position(at, transform)?;
                let (byte, distance) = placement.layout.caret_at(local)?;
                let byte = placement.bytes.start + byte;
                let segment = placement.segments.iter().find(|span| {
                    span.bytes[0] <= byte
                        && byte <= *span.bytes.last().unwrap()
                        && inside_hit(span.node)
                        && self
                            .tree
                            .nodes
                            .get(&span.node)
                            .is_some_and(|node| node.is_text() && span.node < PSEUDO_TEXT)
                })?;
                let offset = segment.bytes.partition_point(|&b| b < byte);
                let distance = transform.map_or(distance, |matrix| {
                    distance * matrix.rotation_scale[0][0].hypot(matrix.rotation_scale[1][0])
                });
                Some((distance, segment.node, segment.start + offset))
            })
            .min_by_key(|(distance, ..)| *distance)?;
        let node = self.tree.get(id);
        let case = node
            .parent
            .and_then(|id| self.styles.get(&id))
            .map_or(TextCase::None, |style| style.case);
        Some((id, source_offset(node.text.as_ref()?, case, offset)))
    }

    pub(super) fn inspect_range(
        this: &WeakEntity<Self>,
        parts: Vec<RangePart>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if this
            .update(cx, |root, cx| {
                root.range_geometry.begin(&parts);
                cx.notify();
            })
            .is_err()
        {
            return;
        }
        window.draw_settled(cx).clear();
        let _ = this.update(cx, |root, _| {
            let geometry = std::mem::take(&mut root.range_geometry);
            let mut result = Vec::new();
            for part in parts {
                let rects = match part {
                    RangePart::Text { id, start, end } => root
                        .tree
                        .nodes
                        .get(&id)
                        .and_then(|node| {
                            let text = node.text.as_ref()?;
                            let case = node
                                .parent
                                .and_then(|id| root.styles.get(&id))
                                .map_or(TextCase::None, |style| style.case);
                            let (start, end) = displayed_offsets(text, case, start, end);
                            Some(geometry.text_rects(id, start, end))
                        })
                        .unwrap_or_default(),
                    RangePart::Element { id } => root.range_element_rects(&geometry, id),
                };
                result.extend(rects.into_iter().map(|rect| {
                    [
                        f32::from(rect.origin.x),
                        f32::from(rect.origin.y),
                        f32::from(rect.size.width),
                        f32::from(rect.size.height),
                    ]
                }));
            }
            write_geometry(root, json!(result));
        });
    }

    fn range_element_rects(&self, geometry: &RangeGeometry, id: u64) -> Vec<Bounds<Pixels>> {
        if let Some(rect) = geometry.boxes.get(&id).and_then(|slot| slot.get()) {
            return vec![rect];
        }
        // Plain inline spans are flattened into their paragraph. Their text placements
        // still locate each visible line of the span.
        if !self.styles.get(&id).is_some_and(|c| c.disp == Disp::Inline) {
            return Vec::new();
        }
        let mut stack = vec![id];
        let mut rects: Vec<Bounds<Pixels>> = Vec::new();
        while let Some(id) = stack.pop() {
            let n = self.tree.get(id);
            stack.extend(n.children.iter().rev().copied());
            if n.is_text() {
                for rect in geometry.text_rects(id, 0, usize::MAX) {
                    if let Some(last) = rects.last_mut()
                        && last.top() == rect.top()
                    {
                        *last = last.union(&rect);
                    } else {
                        rects.push(rect);
                    }
                }
            }
        }
        rects
    }
}
