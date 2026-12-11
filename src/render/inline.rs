//! Inline formatting, text runs, and paragraph layout.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AbsoluteLength, AnyElement, DefiniteLength, FontFeatures, HighlightStyle, IntoElement, Length,
    ParentElement, Refineable, SharedString, StyleRefinement, Styled, StyledText, TextStyleRefinement, div, px,
};

use crate::css::cascade::Computed;
use crate::css::props::{Disp, REM, Ws};
use crate::editing;
use crate::editing::Segment;
use crate::tree::{IdMap, Tree};

use super::Root;
use super::layout::{Runs, box_edges};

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
pub(super) fn editable_at(tree: &Tree, id: u64) -> bool {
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
    mapped: Option<Rc<Vec<Segment>>>,
}

impl WordSegment {
    fn word(&self, outside: bool) -> Self {
        Self {
            text: String::new(),
            style: self.style.clone(),
            shift: if outside { 0.0 } else { self.shift },
            boxes: if outside { Vec::new() } else { self.boxes.clone() },
            ws: self.ws,
            line_break: false,
            mapped: None,
        }
    }

    fn append(&mut self, text: &str, source: Option<(u64, usize, &str)>) {
        let origin = self.text.len();
        self.text.push_str(text);
        if let Some((node, start, original)) = source {
            let mut bytes = Vec::new();
            if original == text {
                for (offset, c) in original.char_indices() {
                    bytes.extend(std::iter::repeat_n(origin + offset, c.len_utf16()));
                }
            } else {
                bytes.resize(original.encode_utf16().count(), origin);
            }
            bytes.push(self.text.len());
            Rc::make_mut(self.mapped.get_or_insert_with(Rc::default)).push(Segment { node, start, bytes });
        }
    }
}

type WordInput = (WordSegment, Option<u64>);

/// `segments` split into word boxes with the space after each word; `None` ends a line.
/// Whitespace follows each segment's `white-space`: collapsed runs become one space (and a
/// newline is just whitespace) under `Collapse`; newlines are hard breaks with other runs
/// still collapsed under `Lines` (the space before a newline is trimmed, as paragraphs do);
/// and under `Preserve` (`pre`/`pre-wrap`) newlines break too, while leading, trailing and
/// consecutive spaces and tabs are kept verbatim — as indentation boxes at a line's start
/// and appended to the word before them mid-line. A space past a span's end (different
/// `boxes`) is its own box outside that span, whatever the mode. A `<br>` always breaks.
fn split_words(segments: Vec<WordInput>) -> Vec<Option<WordSegment>> {
    let mut words: Vec<Option<WordSegment>> = Vec::new();
    for (seg, node) in segments {
        if seg.line_break {
            words.push(None);
            continue;
        }
        let mut rest = seg.text.as_str();
        let mut offset = 0;
        while !rest.is_empty() {
            let c = rest.chars().next().unwrap();
            if seg.ws != Ws::Collapse && (c == '\n' || c == '\r') {
                if seg.ws == Ws::Lines
                    && let Some(Some(last)) = words.last_mut()
                {
                    let len = last.text.trim_end_matches([' ', '\t']).len();
                    last.text.truncate(len);
                    if let Some(mapped) = &mut last.mapped {
                        for span in Rc::make_mut(mapped) {
                            for byte in &mut span.bytes {
                                *byte = (*byte).min(len);
                            }
                        }
                    }
                }
                if seg.ws == Ws::Lines && matches!(words.last(), Some(Some(w)) if w.text.is_empty()) {
                    words.pop();
                }
                words.push(None);
                rest = &rest[c.len_utf8()..];
                offset += 1;
                if c == '\r' && rest.starts_with('\n') {
                    rest = &rest[1..];
                    offset += 1;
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
                let source = node.map(|node| {
                    let start = offset;
                    offset += run.encode_utf16().count();
                    (node, start, run)
                });
                let at_line_start = matches!(words.last(), None | Some(None));
                match seg.ws {
                    Ws::Preserve if at_line_start => {
                        let mut word = seg.word(false);
                        word.append(run, source);
                        words.push(Some(word));
                    }
                    // Within the same spans, the spaces end the word before; past a span's
                    // end, they are outside the span's box.
                    Ws::Preserve if matches!(words.last(), Some(Some(w)) if w.boxes == seg.boxes) => {
                        if let Some(Some(w)) = words.last_mut() {
                            w.append(run, source);
                        }
                    }
                    Ws::Preserve => {
                        let mut word = seg.word(true);
                        word.append(run, source);
                        words.push(Some(word));
                    }
                    // Collapse and Lines: one space for the run, none at all at a line's
                    // start or right after a collapsed space in the word before.
                    _ if !at_line_start && matches!(words.last(), Some(Some(w)) if !w.text.ends_with(' ')) => {
                        if matches!(words.last(), Some(Some(w)) if w.boxes == seg.boxes) {
                            if let Some(Some(w)) = words.last_mut() {
                                w.append(" ", source);
                            }
                        } else {
                            let mut word = seg.word(true);
                            word.append(" ", source);
                            words.push(Some(word));
                        }
                    }
                    _ => {
                        if source.is_some() && let Some(Some(word)) = words.last_mut() {
                            word.append("", source);
                        }
                    }
                }
                rest = &rest[end..];
                continue;
            }
            let end = rest
                .char_indices()
                .find(|&(_, ch)| ch.is_whitespace())
                .map_or(rest.len(), |(i, _)| i);
            let run = &rest[..end];
            let source = node.map(|node| {
                let start = offset;
                offset += run.encode_utf16().count();
                (node, start, run)
            });
            let mut word = seg.word(false);
            word.append(run, source);
            words.push(Some(word));
            rest = &rest[end..];
        }
    }
    words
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
    #[cfg(test)]
    fn push(&mut self, text: &str, ws: Ws, style: HighlightStyle) {
        self.push_node(None, text, ws, style);
    }

    pub(super) fn push_node(&mut self, node: Option<u64>, text: &str, ws: Ws, style: HighlightStyle) {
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
            segments.push(Segment { node, start: 0, bytes });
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
            segments.push(Segment { node, start: 0, bytes: vec![self.text.len()] });
        }
        self.text.push('\n');
        self.broke = true;
    }

    pub(super) fn finish(mut self) -> Option<StyledText> {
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

    fn append_items(mut self, root: &Root, items: &mut Vec<AnyElement>, wrap: bool, trailing_space: bool) {
        let segments = self.segments.take().map(Rc::new);
        if wrap && !self.kept && !self.broke {
            // Let words and neighboring inline boxes wrap together instead of giving a
            // whole text run a separate flex item and wrapping the text inside that item.
            let text = if trailing_space {
                self.text.as_str()
            } else {
                self.text.trim_end_matches(' ')
            };
            let mut start = 0;
            for word in text.split_inclusive(' ') {
                let text = StyledText::new(word.to_owned());
                let end = start + word.len();
                items.push(root.range_geometry.register_text(text, segments.as_ref(), start..end));
                start = end;
            }
        } else {
            let len = self.text.len();
            if let Some(text) = self.finish() {
                items.push(root.range_geometry.register_text(text, segments.as_ref(), 0..len));
            }
            if trailing_space {
                items.push(StyledText::new(" ").into_any_element());
            }
        }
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

/// Whether `font-variant-caps` asks for small capitals, and whether capitals themselves
/// shrink too (`all-small-caps`, the `c2sc` feature). Fonts commonly lack `smcp`; the
/// word-box path synthesizes those caps instead of leaving lowercase text unchanged.
fn small_caps_mode(t: &TextStyleRefinement) -> Option<bool> {
    let features = t.font_features.as_ref()?;
    let enabled = |tag| features.tag_value_list().iter().any(|(name, value)| name == tag && *value != 0);
    enabled("smcp").then(|| enabled("c2sc"))
}

/// `(is_small, text)` pieces: lowercase letters become capitals at a reduced size; with
/// `all-small-caps` capitals shrink too. Spaces and punctuation stay at the full size.
fn small_caps_pieces(text: &str, all: bool) -> Vec<(bool, String)> {
    let mut pieces: Vec<(bool, String)> = Vec::new();
    for c in text.chars() {
        let small = if all { c.is_alphabetic() } else { c.is_lowercase() };
        let upper: String = if small { c.to_uppercase().collect() } else { c.to_string() };
        if let Some((last_small, last)) = pieces.last_mut()
            && *last_small == small
        {
            last.push_str(&upper);
        } else {
            pieces.push((small, upper));
        }
    }
    pieces
}

/// Features with small-caps substitutions disabled, so a font that does provide them does
/// not apply them a second time after the synthesis above.
fn without_small_caps(features: Option<&FontFeatures>) -> FontFeatures {
    let mut list = features.map_or_else(Vec::new, |f| f.tag_value_list().to_vec());
    for tag in ["smcp", "c2sc"] {
        if let Some((_, value)) = list.iter_mut().find(|(name, _)| name == tag) {
            *value = 0;
        } else {
            list.push((tag.into(), 0));
        }
    }
    FontFeatures(std::sync::Arc::new(list))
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

pub(super) fn highlight(t: &TextStyleRefinement) -> HighlightStyle {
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

impl Root {
    pub(super) fn is_inline(&self, id: u64) -> bool {
        self.tree.get(id).is_text()
            || self.styles.get(&id).is_some_and(|c| {
                c.disp.is_inline_level()
                    // A float's containing block is its nearest block-level ancestor, and
                    // its percentage width resolves there -- not against a shrink-to-fit
                    // line box. An inline box containing a float therefore lays out as a
                    // block (stretching to that ancestor), or the float's `width: 100%`
                    // is cyclic against its own content and collapses.
                    && !self.contains_float(id)
                    // A block inside a non-atomic inline box interrupts the line, and its
                    // percentage width resolves against the enclosing block, not the line.
                    && (c.disp != Disp::Inline || !self.contains_flow_block(id))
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

    fn contains_flow_block(&self, id: u64) -> bool {
        self.kids(id).into_iter().any(|child| {
            self.styles.get(&child).is_some_and(|c| {
                self.flows(child)
                    && match c.disp {
                        Disp::Block | Disp::Flex | Disp::Grid => true,
                        Disp::Inline => self.contains_flow_block(child),
                        _ => false,
                    }
            })
        })
    }

    /// Plain text and spans become one wrapped paragraph; anything boxier is laid out in a wrapping row.
    pub(super) fn line(&self, ids: &[u64]) -> Option<AnyElement> {
        if ids.is_empty() {
            return None;
        }
        if ids.iter().all(|&id| self.is_phrasing(id)) {
            // One span of its own size is drawn at that size below, wrapping as text does.
            let inherited_caps = ids.iter().any(|&id| {
                std::iter::successors(self.tree.get(id).parent, |&n| self.tree.get(n).parent).any(|n| {
                    self.styles.get(&n).is_some_and(|c| c.base.text.as_ref().and_then(small_caps_mode).is_some())
                })
            });
            let mixed = inherited_caps
                || match ids {
                    [only]
                        if self.styles.get(only).is_some_and(|c| {
                            c.table.valign.is_none() && !inline_box(&c.base) && c.base.text.as_ref().and_then(small_caps_mode).is_none()
                        }) =>
                    {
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
                self.runs(id, HighlightStyle::default(), &mut p, host.is_some());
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
            let segments = p.segments.take().map(Rc::new);
            // `::selection`'s text color: the selected ranges take it over their runs' color.
            if let Some(host) = host
                && let Some(color) = self.styles.get(&host).and_then(|c| c.selection).and_then(|s| s.0)
                && let Some(segments) = &segments
            {
                let ranges = self.edit.marks(host, segments).ranges;
                p.recolor(&ranges, color);
            }
            let len = p.text.len();
            let p = p.finish()?;
            let layout = host.map(|_| p.layout().clone());
            let p = self.range_geometry.register_text(p, segments.as_ref(), 0..len);
            let p = match (host, layout, segments) {
                (Some(host), Some(layout), Some(segments)) => self.editable_text(host, ids[0], p, layout, segments),
                _ => p,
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
        let parent = self.tree.get(ids[0]).parent;
        let row = div().flex().flex_row();
        let row = if self.wrap_inline(parent) {
            row.flex_wrap()
        } else {
            row.flex_nowrap()
        };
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

    fn wrap_inline(&self, parent: Option<u64>) -> bool {
        std::iter::successors(parent, |&id| self.tree.get(id).parent)
            .find_map(|id| self.styles.get(&id)?.base.text.as_ref()?.white_space)
            != Some(gpui::WhiteSpace::Nowrap)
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
    pub(super) fn items(&self, ids: &[u64], spaces: bool, list: Option<(u64, &Runs)>) -> Vec<AnyElement> {
        let space = || StyledText::new(" ").into_any_element();
        let wrap = spaces && self.wrap_inline(ids.first().and_then(|id| self.tree.get(*id).parent));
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
                    self.paragraph_text(id, t, HighlightStyle::default(), &mut text, false);
                    trailing_space = t.ends_with(char::is_whitespace);
                }
                None if self.tree.get(id).tag == "br" => text.line_break(None),
                None => {
                    let keep_space = spaces && !text.text.is_empty() && trailing_space;
                    std::mem::take(&mut text).append_items(self, &mut items, wrap, keep_space);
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
        text.append_items(self, &mut items, wrap, false);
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

    fn paragraph_text(&self, id: u64, text: &str, style: HighlightStyle, p: &mut Paragraph, editable: bool) {
        let track = editable || self.range_geometry.wants_text(id);
        if track {
            p.segments.get_or_insert_with(Vec::new);
        }
        p.push_node(track.then_some(id), &self.cased(id, text), self.ws(id), style);
    }

    fn runs(&self, id: u64, style: HighlightStyle, p: &mut Paragraph, editable: bool) {
        let node = self.tree.get(id);
        if let Some(text) = &node.text {
            self.paragraph_text(id, text, style, p, editable);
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
            self.runs(child, style, p, editable);
        }
    }

    /// A list item's marker text: `list-style-type` set here or inherited (`disc` initially),
    /// numbered by the list items before it, from the list's `start`; and whether it is inside.
    pub(super) fn marker(&self, id: u64) -> Option<(String, bool)> {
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

    /// Text refinements inherited by `id` from its element ancestors, nearest root first.
    /// Word boxes otherwise see only the inline elements passed to them; a block's own
    /// `font-variant-caps` still shapes the text directly inside it.
    fn inherited_text(&self, id: u64) -> TextStyleRefinement {
        let mut ancestors: Vec<u64> = std::iter::successors(self.tree.get(id).parent, |&n| self.tree.get(n).parent).collect();
        ancestors.reverse();
        let mut out = TextStyleRefinement::default();
        for n in ancestors {
            if let Some(t) = self.styles.get(&n).and_then(|c| c.base.text.as_ref()) {
                out.refine(t);
            }
        }
        out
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
            || (!editable_at(&self.tree, id) && c.base.text.as_ref().and_then(small_caps_mode).is_some())
            || self.kids(id).into_iter().any(|k| self.needs_words(k))
    }

    /// Phrasing that one gpui text can't draw (see `needs_words`): each word is its own box in a
    /// wrapping row, on a shared baseline, so lines still break between words. A span's box
    /// paints behind its words, its start and end edges on its first and last.
    fn word_boxes(&self, ids: &[u64]) -> AnyElement {
        use crate::css::props::VAlign;
        fn walk(r: &Root, id: u64, parent: &WordSegment, out: &mut Vec<WordInput>) {
            let node = r.tree.get(id);
            let here = |text: String, ws: Ws, line_break: bool| WordSegment {
                text,
                style: parent.style.clone(),
                shift: parent.shift,
                boxes: parent.boxes.clone(),
                ws,
                line_break,
                mapped: None,
            };
            if let Some(text) = &node.text {
                let span = here(r.cased(id, text).into_owned(), r.ws(id), false);
                return out.push((span, r.range_geometry.wants_text(id).then_some(id)));
            }
            let Some(c) = r.styles.get(&id) else { return };
            if c.disp == Disp::None {
                return;
            }
            if node.tag == "br" {
                return out.push((here("\n".into(), Ws::Preserve, true), None));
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
        let inherited = ids.first().map_or_else(TextStyleRefinement::default, |&id| self.inherited_text(id));
        let root = WordSegment {
            text: String::new(),
            style: inherited,
            shift: 0.0,
            boxes: Vec::new(),
            ws: Ws::Collapse,
            line_break: false,
            mapped: None,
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
            let len = w.text.len();
            let caps = small_caps_mode(&w.style);
            let mut style = w.style.clone();
            if caps.is_some() {
                style.font_features = Some(without_small_caps(style.font_features.as_ref()));
            }
            let text = StyledText::new(w.text.clone());
            let text = self.range_geometry.register_text(text, w.mapped.as_ref(), 0..len);
            let mut el = div().flex_none().relative();
            if let Some(all) = caps {
                let font_size = style.font_size.map_or(REM, |l| f32::from(l.to_pixels(px(REM))));
                for (small, piece) in small_caps_pieces(&w.text, all) {
                    let mut piece_style = style.clone();
                    if small {
                        piece_style.font_size = Some(AbsoluteLength::Pixels(px(font_size * 0.8)));
                    }
                    let mut child = div().child(StyledText::new(piece));
                    child.style().text = Some(piece_style);
                    el = el.child(child);
                }
                el = el.flex().flex_row().items_baseline();
            } else {
                el = el.child(text);
            }
            let s = el.style();
            s.text = Some(style);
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

#[cfg(test)]
mod tests {
    use gpui::rems;

    use super::*;

    #[test]
    fn small_caps_split_preserves_capitals_and_shrinks_lowercase_pieces() {
        assert_eq!(
            small_caps_pieces("Small Caps", false),
            vec![
                (false, "S".into()),
                (true, "MALL".into()),
                (false, " C".into()),
                (true, "APS".into()),
            ]
        );
        assert_eq!(small_caps_pieces("Ab", true), vec![(true, "AB".into())]);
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
        let env = crate::css::Env { width: 800.0, height: 600.0, dark: false, scale: 1.0 };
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
        let env = crate::css::Env { width: 800.0, height: 600.0, dark: false, scale: 1.0 };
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
        let seg = |text: &str, ws: Ws, boxes: &[u64]| (WordSegment {
            text: text.into(),
            style: Default::default(),
            shift: 0.0,
            boxes: boxes.to_vec(),
            ws,
            line_break: false,
            mapped: None,
        }, None);
        let texts = |segs: Vec<WordInput>| split_words(segs).into_iter().map(|w| w.map(|s| s.text)).collect::<Vec<_>>();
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
        let br = (WordSegment { text: "\n".into(), style: Default::default(), shift: 0.0, boxes: Vec::new(), ws: Ws::Collapse, line_break: true, mapped: None }, None);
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
        assert_eq!(segments[0], Segment { node: 1, start: 0, bytes: vec![0, 1, 2, 2, 3] });
        assert_eq!(segments[1], Segment { node: 2, start: 0, bytes: vec![3, 5] });
        assert_eq!(segments[2], Segment { node: 3, start: 0, bytes: vec![5] });
        assert_eq!(segments[3], Segment { node: 4, start: 0, bytes: vec![6, 7] });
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
        assert_eq!(segments[0], Segment { node: 1, start: 0, bytes: vec![0, 2, 2, 2, 2] });
        assert_eq!(segments[1], Segment { node: 9, start: 0, bytes: vec![2] });
        assert_eq!(segments[2], Segment { node: 2, start: 0, bytes: vec![3, 3, 7, 9] });
        assert_eq!(p.highlights, vec![(0..2, HighlightStyle::color(red))], "the highlight ends at the break");
        for s in &segments {
            assert!(s.bytes.windows(2).all(|w| w[0] <= w[1]), "segment bytes stay in order");
            assert!(s.bytes.iter().all(|&b| p.text.is_char_boundary(b)), "every mapped byte is a boundary");
        }
        // The same trim on an embedded newline (`pre-line`): the node's own bytes cap at it too.
        let mut p = Paragraph { segments: Some(Vec::new()), ..Default::default() };
        p.push_node(Some(1), "á  \n😀", Ws::Lines, HighlightStyle::default());
        assert_eq!(p.text, "á\n😀");
        assert_eq!(p.segments.clone().unwrap(), vec![Segment { node: 1, start: 0, bytes: vec![0, 2, 2, 2, 3, 3, 7] }]);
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
}
