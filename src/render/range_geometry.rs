//! One synchronous Range query, using the boxes and text actually laid out by GPUI.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::ops::Range;
use std::rc::Rc;

use gpui::{App, Bounds, Pixels, TextLayout, WeakEntity, Window, px};
use serde_json::json;

use crate::css::props::{Disp, TextCase};
use crate::editing::Segment;
use crate::protocol::RangePart;
use crate::tree::{IdMap, IdSet};

use super::Root;

type BoxSlot = Rc<Cell<Option<Bounds<Pixels>>>>;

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
        let units = |c: char| c.len_utf16();
        let length = match case {
            TextCase::Upper => c.to_uppercase().map(units).sum(),
            TextCase::Lower => c.to_lowercase().map(units).sum(),
            TextCase::Capitalize if word_start && c.is_alphanumeric() => {
                c.to_uppercase().map(units).sum()
            }
            _ => c.len_utf16(),
        };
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

struct TextPlacement {
    layout: TextLayout,
    segments: Rc<Vec<Segment>>,
    segment: usize,
    /// Word boxes may display just one slice of a paragraph's byte offsets.
    bytes: Range<usize>,
}

#[derive(Default)]
pub(super) struct RangeGeometry {
    nodes: IdSet,
    text: IdSet,
    boxes: IdMap<BoxSlot>,
    fragments: RefCell<IdMap<Vec<TextPlacement>>>,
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
        self.text.contains(&id)
    }

    pub(super) fn clear_fragments(&mut self) {
        self.fragments.get_mut().clear();
        for slot in self.boxes.values() {
            slot.set(None);
        }
    }

    pub(super) fn register_text(
        &self,
        layout: &TextLayout,
        segments: Rc<Vec<Segment>>,
        bytes: Range<usize>,
    ) {
        if self.text.is_empty() {
            return;
        }
        let mut placements = self.fragments.borrow_mut();
        for (segment, span) in segments.iter().enumerate() {
            if !self.wants_text(span.node)
                || span.bytes[0] > bytes.end
                || *span.bytes.last().unwrap() < bytes.start
            {
                continue;
            }
            placements
                .entry(span.node)
                .or_default()
                .push(TextPlacement {
                    layout: layout.clone(),
                    segments: segments.clone(),
                    segment,
                    bytes: bytes.clone(),
                });
        }
    }

    fn text_rects(&self, id: u64, start: usize, end: usize) -> Vec<Bounds<Pixels>> {
        let fragments = self.fragments.borrow();
        let Some(placements) = fragments.get(&id) else {
            return Vec::new();
        };
        let mut rects: Vec<Bounds<Pixels>> = Vec::new();
        let collapsed = start == end;
        for p in placements {
            let segment = &p.segments[p.segment];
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
            let mut boxes = p
                .layout
                .rects_for_range(from - p.bytes.start..to - p.bytes.start);
            if collapsed {
                if !boxes.is_empty() {
                    return boxes;
                }
                continue;
            }
            for rect in boxes.drain(..) {
                if let Some(last) = rects.last_mut()
                    && last.top() == rect.top()
                    && last.size.height == rect.size.height
                    && rect.left() >= last.left()
                    && rect.left() <= last.right() + px(1.0)
                {
                    last.size.width = last.right().max(rect.right()) - last.left();
                } else {
                    rects.push(rect);
                }
            }
        }
        rects
    }
}

impl Root {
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
            let reply = json!({ "value": result, "rects": root.rects.borrow_mut().take_pending() });
            if let Err(error) = writeln!(root.sync_pipe.borrow_mut(), "{reply}") {
                eprintln!("[gpuijs] failed to answer Range inspection: {error}");
            }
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
