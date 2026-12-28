use crate::util::ResultExt;
use crate::{
    App, Bounds, Element, ElementId, GlobalElementId, HighlightStyle, IntoElement, LayoutId,
    Pixels, Point, SharedString, Size, TextOverflow, TextRun, TextStyle, WhiteSpace, Window,
    WordBreak, WrappedLine,
};
use anyhow::Context as _;
use smallvec::SmallVec;
use std::{cell::RefCell, mem, ops::Range, rc::Rc};

impl Element for &'static str {
    type RequestLayoutState = TextLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let state = TextLayout::default();
        let layout_id = state.layout(SharedString::from(*self), None, window, cx);
        (layout_id, state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        text_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        text_layout.prepaint(bounds, self, window, cx)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        text_layout: &mut TextLayout,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        text_layout.paint(self, window, cx)
    }
}

impl IntoElement for &'static str {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl IntoElement for String {
    type Element = SharedString;

    fn into_element(self) -> Self::Element {
        self.into()
    }
}

impl Element for SharedString {
    type RequestLayoutState = TextLayout;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let state = TextLayout::default();
        let layout_id = state.layout(self.clone(), None, window, cx);
        (layout_id, state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        text_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        text_layout.prepaint(bounds, self.as_ref(), window, cx)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        text_layout: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        text_layout.paint(self.as_ref(), window, cx)
    }
}

impl IntoElement for SharedString {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Renders text with runs of different styles.
///
/// Callers are responsible for setting the correct style for each run.
/// For text with a uniform style, you can usually avoid calling this constructor
/// and just pass text directly.
pub struct StyledText {
    text: SharedString,
    runs: Option<Vec<TextRun>>,
    delayed_highlights: Option<Vec<(Range<usize>, HighlightStyle)>>,
    layout: TextLayout,
}

impl StyledText {
    /// Construct a new styled text element from the given string.
    pub fn new(text: impl Into<SharedString>) -> Self {
        StyledText {
            text: text.into(),
            runs: None,
            delayed_highlights: None,
            layout: TextLayout::default(),
        }
    }

    /// Get the layout for this element. This can be used to map indices to pixels and vice versa.
    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Set the styling attributes for the given text, as well as
    /// as any ranges of text that have had their style customized.
    pub fn with_highlights(
        mut self,
        highlights: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    ) -> Self {
        debug_assert!(
            self.runs.is_none(),
            "Can't use `with_highlights` and `with_default_highlights`"
        );
        self.delayed_highlights = Some(
            highlights
                .into_iter()
                .inspect(|(run, _)| {
                    debug_assert!(self.text.is_char_boundary(run.start));
                    debug_assert!(self.text.is_char_boundary(run.end));
                })
                .collect::<Vec<_>>(),
        );
        self
    }

    fn compute_runs(
        text: &str,
        default_style: &TextStyle,
        highlights: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    ) -> Vec<TextRun> {
        let mut runs = Vec::new();
        let mut ix = 0;
        for (range, highlight) in highlights {
            if ix < range.start {
                debug_assert!(text.is_char_boundary(range.start));
                runs.push(default_style.clone().to_run(range.start - ix));
            }
            debug_assert!(text.is_char_boundary(range.end));
            runs.push(
                default_style
                    .clone()
                    .highlight(highlight)
                    .to_run(range.len()),
            );
            ix = range.end;
        }
        if ix < text.len() {
            runs.push(default_style.to_run(text.len() - ix));
        }
        runs
    }
}

impl Element for StyledText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let runs = self.runs.take().or_else(|| {
            self.delayed_highlights.take().map(|delayed_highlights| {
                Self::compute_runs(&self.text, &window.text_style(), delayed_highlights)
            })
        });

        let layout_id = self.layout.layout(self.text.clone(), runs, window, cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.layout.prepaint(bounds, &self.text, window, cx)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.layout.paint(&self.text, window, cx)
    }
}

impl IntoElement for StyledText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// gpuijs patch: a hash of all a text's measured size depends on (see
/// `Window::request_measured_layout_keyed`): the text, its runs but their colors and decorations,
/// and the style the measuring reads.
fn measure_key(
    text: &str,
    runs: &[TextRun],
    style: &TextStyle,
    font_size: Pixels,
    line_height: Pixels,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::collections::FxHasher::default();
    text.hash(&mut h);
    for run in runs {
        (
            run.len,
            &run.font,
            run.letter_spacing.0.to_bits(),
            run.break_words,
        )
            .hash(&mut h);
    }
    style.font().hash(&mut h);
    (
        font_size.0.to_bits(),
        line_height.0.to_bits(),
        style.letter_spacing.0.to_bits(),
    )
        .hash(&mut h);
    (
        mem::discriminant(&style.white_space),
        mem::discriminant(&style.word_break),
    )
        .hash(&mut h);
    (style.line_clamp, style.balance).hash(&mut h);
    match &style.text_overflow {
        Some(TextOverflow::Truncate(suffix)) => (1u8, suffix.as_ref()).hash(&mut h),
        Some(other) => (2u8, mem::discriminant(other)).hash(&mut h),
        None => 0u8.hash(&mut h),
    }
    h.finish()
}

/// The Layout for TextElement. This can be used to map indices to pixels and vice versa.
#[derive(Default, Clone)]
pub struct TextLayout(Rc<RefCell<Option<TextLayoutInner>>>);

struct TextLayoutInner {
    len: usize,
    lines: SmallVec<[WrappedLine; 1]>,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    size: Option<Size<Pixels>>,
    bounds: Option<Bounds<Pixels>>,
    /// gpuijs patch: text that ends in an ellipsis when it doesn't fit, cut to its bounds at
    /// prepaint (see there).
    truncation: Option<Truncation>,
}

/// The whole text and what shaping it again takes, kept to cut it to the width it gets.
struct Truncation {
    text: SharedString,
    runs: Vec<TextRun>,
    font: crate::Font,
    font_size: Pixels,
    suffix: SharedString,
    line_clamp: Option<usize>,
    /// The whole text's width as measured, which decides whether it fits.
    whole: Pixels,
    /// The width the lines were last cut to; `None` while they are the whole text.
    at: Option<Pixels>,
}

impl TextLayout {
    fn layout(
        &self,
        text: SharedString,
        runs: Option<Vec<TextRun>>,
        window: &mut Window,
        _: &mut App,
    ) -> LayoutId {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = text_style
            .line_height
            .to_pixels(font_size.into(), window.rem_size());

        let runs = if let Some(runs) = runs {
            runs
        } else {
            vec![text_style.to_run(text.len())]
        };

        let key = measure_key(&text, &runs, &text_style, font_size, line_height);
        window.request_measured_layout_keyed(Default::default(), Some(key), {
            let element_state = self.clone();

            move |known_dimensions, available_space, window, _cx| {
                // gpuijs patch: intrinsic sizes are measured on the side, so the cached layout stays
                // one made at a real width (the one that gets painted), and a max-content query never
                // gets a stale wrapped size back. Min-content is the widest word, as in CSS.
                let intrinsic = text_style.white_space == WhiteSpace::Normal
                    && known_dimensions.width.is_none()
                    && !matches!(available_space.width, crate::AvailableSpace::Definite(_));
                let min_content =
                    intrinsic && matches!(available_space.width, crate::AvailableSpace::MinContent);
                let wrap_width = if min_content {
                    Some(crate::px(0.))
                } else if text_style.white_space == WhiteSpace::Normal {
                    known_dimensions.width.or(match available_space.width {
                        crate::AvailableSpace::Definite(x) => Some(x),
                        _ => None,
                    })
                } else {
                    None
                };

                // gpuijs patch: measured whole, as CSS sizes text with an ellipsis; layout measures
                // at widths that aren't the final one, so the cut happens at prepaint.
                let truncation = text_style.text_overflow.clone().and_then(|overflow| {
                    let TextOverflow::Truncate(suffix) = overflow else {
                        return None;
                    };
                    Some(Truncation {
                        text: text.clone(),
                        runs: runs.clone(),
                        font: text_style.font(),
                        font_size,
                        suffix,
                        line_clamp: text_style.line_clamp,
                        whole: Pixels::ZERO,
                        at: None,
                    })
                });

                if !intrinsic
                    && let Some(text_layout) = element_state.0.borrow().as_ref()
                    && text_layout.size.is_some()
                    && (wrap_width.is_none() || wrap_width == text_layout.wrap_width)
                {
                    return text_layout.size.unwrap();
                }

                let text = text.clone();
                let len = text.len();

                // gpuijs patch: `overflow-wrap: break-word` breaks words only to fit a real width;
                // min-content is still the widest word, as in CSS.
                let whole_words;
                let runs = match min_content && text_style.word_break == WordBreak::BreakWord {
                    true => {
                        whole_words = runs
                            .iter()
                            .map(|r| TextRun {
                                break_words: false,
                                ..r.clone()
                            })
                            .collect::<Vec<_>>();
                        &whole_words
                    }
                    false => &runs,
                };

                let shape = |wrap: Option<Pixels>| {
                    window
                        .text_system()
                        .shape_text(
                            text.clone(),
                            font_size,
                            runs,
                            wrap,                  // Wrap if we know the width.
                            text_style.line_clamp, // Limit the number of lines if line_clamp is set.
                        )
                        .log_err()
                };
                let mut lines = shape(wrap_width);
                // gpuijs patch: `text-wrap: balance` wraps at the narrowest width that keeps the
                // number of rows, so they come out about even.
                let rows = |lines: &[WrappedLine]| {
                    lines
                        .iter()
                        .map(|l| l.wrap_boundaries().len() + 1)
                        .sum::<usize>()
                };
                if text_style.balance
                    && !min_content
                    && let (Some(width), Some(wrapped)) = (wrap_width, lines.as_deref())
                    && rows(wrapped) > 1
                {
                    let target = rows(wrapped);
                    let (mut lo, mut hi) = (width / target as f32, width);
                    let mut best = None;
                    for _ in 0..10 {
                        let mid = (lo + hi) / 2.;
                        match shape(Some(mid)) {
                            Some(l) if rows(&l) <= target => {
                                hi = mid;
                                best = Some(l);
                            }
                            _ => lo = mid,
                        }
                    }
                    if best.is_some() {
                        lines = best;
                    }
                }
                let Some(lines) = lines else {
                    element_state.0.borrow_mut().replace(TextLayoutInner {
                        lines: Default::default(),
                        len: 0,
                        line_height,
                        wrap_width,
                        size: Some(Size::default()),
                        bounds: None,
                        truncation: None,
                    });
                    return Size::default();
                };

                let mut size: Size<Pixels> = Size::default();
                for line in &lines {
                    let line_size = line.size(line_height);
                    size.height += line_size.height;
                    let width = if min_content {
                        line.widest_row()
                    } else {
                        line_size.width
                    };
                    size.width = size.width.max(width).ceil();
                }
                // An unwrapped max-content layout is kept only until a real width comes along.
                let have_layout = element_state.0.borrow().is_some();
                if min_content || (intrinsic && have_layout) {
                    return size;
                }

                let mut truncation = truncation;
                if let Some(t) = truncation.as_mut() {
                    t.whole = size.width;
                }
                element_state.0.borrow_mut().replace(TextLayoutInner {
                    lines,
                    len,
                    line_height,
                    wrap_width,
                    size: Some(size),
                    bounds: None,
                    truncation,
                });

                size
            }
        })
    }

    fn prepaint(&self, bounds: Bounds<Pixels>, text: &str, window: &mut Window, cx: &mut App) {
        let mut element_state = self.0.borrow_mut();
        let element_state = element_state
            .as_mut()
            .with_context(|| format!("measurement has not been performed on {text}"))
            .unwrap();
        element_state.bounds = Some(bounds);
        // gpuijs patch: cut to the width it got, once per width (`line-clamp` lines of it).
        let Some(t) = element_state.truncation.as_mut() else {
            return;
        };
        // Measured whole, a line that fits is left so: the cutter measures in the base font, not
        // the runs', and can come out a hair wider.
        let fits = t.line_clamp.is_none() && t.whole <= bounds.size.width;
        let target = (!fits).then(|| bounds.size.width * t.line_clamp.unwrap_or(1) as f32);
        if t.at == target {
            return;
        }
        t.at = target;
        let mut runs = t.runs.clone();
        // gpuijs patch: `line-clamp` with wrapping cuts its last row, where the lines break.
        let last_row = match (t.line_clamp, element_state.wrap_width) {
            (Some(n), Some(wrap)) if target.is_some() => window
                .text_system()
                .shape_text(t.text.clone(), t.font_size, &t.runs, Some(wrap), None)
                .ok()
                .and_then(|lines| nth_row_start(&lines, n)),
            _ => None,
        };
        let cut = match (target, last_row) {
            (_, Some(start)) => {
                let mut tail_runs = runs_from(&t.runs, start);
                let tail: SharedString = t.text[start..].replace('\n', " ").into();
                let tail = cx
                    .text_system()
                    .line_wrapper(t.font.clone(), t.font_size)
                    .truncate_line(tail, bounds.size.width, &t.suffix, &mut tail_runs);
                runs = runs_until(&t.runs, start);
                runs.extend(tail_runs);
                format!("{}{}", &t.text[..start], tail).into()
            }
            (Some(width), None) => cx
                .text_system()
                .line_wrapper(t.font.clone(), t.font_size)
                .truncate_line(t.text.clone(), width, &t.suffix, &mut runs),
            (None, None) => t.text.clone(),
        };
        let lines = window.text_system().shape_text(
            cut.clone(),
            t.font_size,
            &runs,
            element_state.wrap_width,
            t.line_clamp,
        );
        if let Some(lines) = lines.log_err() {
            element_state.len = cut.len();
            element_state.lines = lines;
        }
    }

    fn paint(&self, text: &str, window: &mut Window, cx: &mut App) {
        let element_state = self.0.borrow();
        let element_state = element_state
            .as_ref()
            .with_context(|| format!("measurement has not been performed on {text}"))
            .unwrap();
        let bounds = element_state
            .bounds
            .with_context(|| format!("prepaint has not been performed on {text}"))
            .unwrap();

        let line_height = element_state.line_height;
        let mut line_origin = bounds.origin;
        let text_style = window.text_style();
        for line in &element_state.lines {
            line.paint_background(
                line_origin,
                line_height,
                text_style.text_align,
                Some(bounds),
                window,
                cx,
            )
            .log_err();
            line.paint(
                line_origin,
                line_height,
                text_style.text_align,
                Some(bounds),
                window,
                cx,
            )
            .log_err();
            line_origin.y += line.size(line_height).height;
        }
    }

    /// gpuijs patch: the character boundary closest to the pixel position, where a caret goes.
    pub fn closest_index_for_position(&self, position: Point<Pixels>) -> Result<usize, usize> {
        self.index_at(position, true)
    }

    /// gpuijs patch: whether the text was laid out and placed in the last frame, so the
    /// position methods (which panic otherwise) can be called.
    pub fn is_placed(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|s| s.bounds.is_some())
    }

    fn index_at(&self, position: Point<Pixels>, closest: bool) -> Result<usize, usize> {
        let element_state = self.0.borrow();
        let element_state = element_state
            .as_ref()
            .expect("measurement has not been performed");
        let bounds = element_state
            .bounds
            .expect("prepaint has not been performed");

        if position.y < bounds.top() {
            return Err(0);
        }

        let line_height = element_state.line_height;
        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0;
        for line in &element_state.lines {
            let line_bottom = line_origin.y + line.size(line_height).height;
            if position.y > line_bottom {
                line_origin.y = line_bottom;
                line_start_ix += line.len() + 1;
            } else {
                let position_within_line = position - line_origin;
                let index = match closest {
                    true => line.closest_index_for_position(position_within_line, line_height),
                    false => line.index_for_position(position_within_line, line_height),
                };
                match index {
                    Ok(index_within_line) => return Ok(line_start_ix + index_within_line),
                    Err(index_within_line) => return Err(line_start_ix + index_within_line),
                }
            }
        }

        Err(line_start_ix.saturating_sub(1))
    }

    /// Get the pixel position for the given byte index.
    pub fn position_for_index(&self, index: usize) -> Option<Point<Pixels>> {
        let element_state = self.0.borrow();
        let element_state = element_state
            .as_ref()
            .expect("measurement has not been performed");
        let bounds = element_state
            .bounds
            .expect("prepaint has not been performed");
        let line_height = element_state.line_height;

        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0;

        for line in &element_state.lines {
            let line_end_ix = line_start_ix + line.len();
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_origin.y += line.size(line_height).height;
                line_start_ix = line_end_ix + 1;
                continue;
            } else {
                let ix_within_line = index - line_start_ix;
                return Some(line_origin + line.position_for_index(ix_within_line, line_height)?);
            }
        }

        None
    }

    /// gpuijs patch: whether it has been laid out and prepainted, so positions can be asked of it.
    pub fn is_prepainted(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|s| s.bounds.is_some())
    }

    /// The bounds of this layout.
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().as_ref().unwrap().bounds.unwrap()
    }

    /// The line height for this layout.
    pub fn line_height(&self) -> Pixels {
        self.0.borrow().as_ref().unwrap().line_height
    }

    /// The UTF-8 length of the underlying text.
    pub fn len(&self) -> usize {
        self.0.borrow().as_ref().unwrap().len
    }

    /// The text for this layout.
    pub fn text(&self) -> String {
        self.0
            .borrow()
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .map(|s| s.text.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// gpuijs patch: the byte offset where the `n`th row (1-based) of wrapped `lines` starts, if
/// there are more rows than `n`.
fn nth_row_start(lines: &[crate::WrappedLine], n: usize) -> Option<usize> {
    let (mut rows, mut offset, mut found) = (0, 0, None);
    for line in lines {
        let starts = std::iter::once(0).chain(
            line.wrap_boundaries
                .iter()
                .map(|b| line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index),
        );
        for start in starts {
            rows += 1;
            if rows == n {
                found = Some(offset + start);
            }
        }
        offset += line.len() + 1;
    }
    found.filter(|_| rows > n)
}

/// gpuijs patch: the runs covering bytes `start..` of their text.
fn runs_from(runs: &[TextRun], start: usize) -> Vec<TextRun> {
    let mut skip = start;
    runs.iter()
        .filter_map(|r| {
            let cut = skip.min(r.len);
            skip -= cut;
            (r.len > cut).then(|| TextRun {
                len: r.len - cut,
                ..r.clone()
            })
        })
        .collect()
}

/// gpuijs patch: the runs covering bytes `..end` of their text.
fn runs_until(runs: &[TextRun], end: usize) -> Vec<TextRun> {
    let mut left = end;
    runs.iter()
        .filter_map(|r| {
            let len = left.min(r.len);
            left -= len;
            (len > 0).then(|| TextRun { len, ..r.clone() })
        })
        .collect()
}
