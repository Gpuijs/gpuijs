use crate::{
    AbsoluteLength, App, Bounds, DefiniteLength, Edges, Length, Pixels, Point, Size, Style, Window,
    point, size,
};
use collections::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use stacksafe::{StackSafe, stacksafe};
use std::{fmt::Debug, ops::Range};
use taffy::{
    TaffyTree, TraversePartialTree as _,
    geometry::{Point as TaffyPoint, Rect as TaffyRect, Size as TaffySize},
    style::AvailableSpace as TaffyAvailableSpace,
    tree::NodeId,
};

type NodeMeasureFn = StackSafe<
    Box<
        dyn FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>,
    >,
>;

struct NodeContext {
    measure: NodeMeasureFn,
}
pub struct TaffyLayoutEngine {
    taffy: TaffyTree<NodeContext>,
    absolute_layout_bounds: FxHashMap<LayoutId, Bounds<Pixels>>,
    computed_layouts: FxHashSet<LayoutId>,
    /// `Style::translate` per node, lengths already in pixels, and `Style::translate_px` (gpuijs patch).
    translations: FxHashMap<LayoutId, (Point<DefiniteLength>, Point<Pixels>)>,
}

const EXPECT_MESSAGE: &str = "we should avoid taffy layout errors by construction if possible";

impl TaffyLayoutEngine {
    pub fn new() -> Self {
        let mut taffy = TaffyTree::new();
        taffy.enable_rounding();
        TaffyLayoutEngine {
            taffy,
            absolute_layout_bounds: FxHashMap::default(),
            computed_layouts: FxHashSet::default(),
            translations: FxHashMap::default(),
        }
    }

    pub fn clear(&mut self) {
        self.taffy.clear();
        self.absolute_layout_bounds.clear();
        self.computed_layouts.clear();
        self.translations.clear();
    }

    pub fn request_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        children: &[LayoutId],
    ) -> LayoutId {
        let taffy_style = style.to_taffy(rem_size, scale_factor);

        let id = if children.is_empty() {
            self.taffy
                .new_leaf(taffy_style)
                .expect(EXPECT_MESSAGE)
                .into()
        } else {
            self.taffy
                // This is safe because LayoutId is repr(transparent) to taffy::tree::NodeId.
                .new_with_children(taffy_style, LayoutId::to_taffy_slice(children))
                .expect(EXPECT_MESSAGE)
                .into()
        };
        self.record_translate(id, &style, rem_size);
        id
    }

    // gpuijs patch: remembers a node's translate, with rems resolved now while the rem size is known.
    fn record_translate(&mut self, id: LayoutId, style: &Style, rem_size: Pixels) {
        if style.translate.is_some() || style.translate_px.is_some() {
            let px = |l: DefiniteLength| match l {
                DefiniteLength::Absolute(a) => DefiniteLength::Absolute(AbsoluteLength::Pixels(a.to_pixels(rem_size))),
                fraction => fraction,
            };
            let zero = DefiniteLength::Absolute(AbsoluteLength::Pixels(Pixels::ZERO));
            let t = style.translate.unwrap_or(point(zero, zero));
            let extra = style.translate_px.unwrap_or_default();
            self.translations.insert(id, (point(px(t.x), px(t.y)), extra));
        }
    }

    pub fn request_measured_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        measure: impl FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>
        + 'static,
    ) -> LayoutId {
        let taffy_style = style.to_taffy(rem_size, scale_factor);

        let id: LayoutId = self
            .taffy
            .new_leaf_with_context(
                taffy_style,
                NodeContext {
                    measure: StackSafe::new(Box::new(measure)),
                },
            )
            .expect(EXPECT_MESSAGE)
            .into();
        self.record_translate(id, &style, rem_size);
        id
    }

    // Used to understand performance
    #[allow(dead_code)]
    fn count_all_children(&self, parent: LayoutId) -> anyhow::Result<u32> {
        let mut count = 0;

        for child in self.taffy.children(parent.0)? {
            // Count this child.
            count += 1;

            // Count all of this child's children.
            count += self.count_all_children(LayoutId(child))?
        }

        Ok(count)
    }

    // Used to understand performance
    #[allow(dead_code)]
    fn max_depth(&self, depth: u32, parent: LayoutId) -> anyhow::Result<u32> {
        println!(
            "{parent:?} at depth {depth} has {} children",
            self.taffy.child_count(parent.0)
        );

        let mut max_child_depth = 0;

        for child in self.taffy.children(parent.0)? {
            max_child_depth = std::cmp::max(max_child_depth, self.max_depth(0, LayoutId(child))?);
        }

        Ok(depth + 1 + max_child_depth)
    }

    // Used to understand performance
    #[allow(dead_code)]
    fn get_edges(&self, parent: LayoutId) -> anyhow::Result<Vec<(LayoutId, LayoutId)>> {
        let mut edges = Vec::new();

        for child in self.taffy.children(parent.0)? {
            edges.push((parent, LayoutId(child)));

            edges.extend(self.get_edges(LayoutId(child))?);
        }

        Ok(edges)
    }

    #[stacksafe]
    pub fn compute_layout(
        &mut self,
        id: LayoutId,
        available_space: Size<AvailableSpace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Leaving this here until we have a better instrumentation approach.
        // println!("Laying out {} children", self.count_all_children(id)?);
        // println!("Max layout depth: {}", self.max_depth(0, id)?);

        // Output the edges (branches) of the tree in Mermaid format for visualization.
        // println!("Edges:");
        // for (a, b) in self.get_edges(id)? {
        //     println!("N{} --> N{}", u64::from(a), u64::from(b));
        // }
        //

        if !self.computed_layouts.insert(id) {
            let mut stack = SmallVec::<[LayoutId; 64]>::new();
            stack.push(id);
            while let Some(id) = stack.pop() {
                self.absolute_layout_bounds.remove(&id);
                stack.extend(
                    self.taffy
                        .children(id.into())
                        .expect(EXPECT_MESSAGE)
                        .into_iter()
                        .map(Into::into),
                );
            }
        }

        let scale_factor = window.scale_factor();

        let transform = |v: AvailableSpace| match v {
            AvailableSpace::Definite(pixels) => {
                AvailableSpace::Definite(Pixels(pixels.0 * scale_factor))
            }
            AvailableSpace::MinContent => AvailableSpace::MinContent,
            AvailableSpace::MaxContent => AvailableSpace::MaxContent,
        };
        let available_space = size(
            transform(available_space.width),
            transform(available_space.height),
        );

        self.taffy
            .compute_layout_with_measure(
                id.into(),
                available_space.into(),
                |known_dimensions, available_space, _id, node_context, _style| {
                    let Some(node_context) = node_context else {
                        return taffy::geometry::Size::default();
                    };

                    let known_dimensions = Size {
                        width: known_dimensions.width.map(|e| Pixels(e / scale_factor)),
                        height: known_dimensions.height.map(|e| Pixels(e / scale_factor)),
                    };

                    let available_space: Size<AvailableSpace> = available_space.into();
                    let untransform = |ev: AvailableSpace| match ev {
                        AvailableSpace::Definite(pixels) => {
                            AvailableSpace::Definite(Pixels(pixels.0 / scale_factor))
                        }
                        AvailableSpace::MinContent => AvailableSpace::MinContent,
                        AvailableSpace::MaxContent => AvailableSpace::MaxContent,
                    };
                    let available_space = size(
                        untransform(available_space.width),
                        untransform(available_space.height),
                    );

                    let a: Size<Pixels> =
                        (node_context.measure)(known_dimensions, available_space, window, cx);
                    size(a.width.0 * scale_factor, a.height.0 * scale_factor).into()
                },
            )
            .expect(EXPECT_MESSAGE);
    }

    pub fn layout_bounds(&mut self, id: LayoutId, scale_factor: f32) -> Bounds<Pixels> {
        if let Some(layout) = self.absolute_layout_bounds.get(&id).cloned() {
            return layout;
        }

        let layout = self.taffy.layout(id.into()).expect(EXPECT_MESSAGE);
        let mut bounds = Bounds {
            origin: point(
                Pixels(layout.location.x / scale_factor),
                Pixels(layout.location.y / scale_factor),
            ),
            size: size(
                Pixels(layout.size.width / scale_factor),
                Pixels(layout.size.height / scale_factor),
            ),
        };

        if let Some(parent_id) = self.taffy.parent(id.0) {
            let parent_bounds = self.layout_bounds(parent_id.into(), scale_factor);
            bounds.origin += parent_bounds.origin;
        }
        // gpuijs patch: translate moves the box after layout; children follow through `parent_bounds`.
        bounds.origin += self.translation_offset(id, bounds.size);
        self.absolute_layout_bounds.insert(id, bounds);

        bounds
    }

    /// gpuijs patch: a node's `translate` offset resolved against `size`, or zero.
    fn translation_offset(&self, id: LayoutId, size: Size<Pixels>) -> Point<Pixels> {
        let Some(t) = self.translations.get(&id) else {
            return Point::default();
        };
        let resolve = |l: DefiniteLength, size: Pixels| match l {
            DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => p,
            DefiniteLength::Fraction(f) => size * f,
            DefiniteLength::Calc(f, p) => size * f + p,
            DefiniteLength::Expr(e) => crate::px(e.eval(size.into())),
            DefiniteLength::Absolute(_) => Pixels::ZERO,
        };
        let (t, extra) = t;
        point(
            resolve(t.x, size.width) + extra.x,
            resolve(t.y, size.height) + extra.y,
        )
    }

    /// gpuijs patch: the node's own resolved padding and border widths before Taffy's
    /// device-pixel rounding, in CSS pixels and top/right/bottom/left order. The snapped
    /// widths from `edges` are what painting-aligned measurement uses; scrollability must
    /// not be decided from them alone, because at a fractional scale each snapped width
    /// can round up and their sum can exceed the panel, leaving a phantom scroll limit
    /// for content that exactly fits (see `scroll_max` in elements/div.rs).
    pub fn unrounded_edges(&self, id: LayoutId, scale_factor: f32) -> Option<([f32; 4], [f32; 4])> {
        let layout = self.taffy.unrounded_layout(id.into());
        let edges = |r: TaffyRect<f32>| {
            [
                r.top / scale_factor,
                r.right / scale_factor,
                r.bottom / scale_factor,
                r.left / scale_factor,
            ]
        };
        Some((edges(layout.padding), edges(layout.border)))
    }

    /// gpuijs patch: the node's size before Taffy's device-pixel rounding, in CSS pixels.
    pub fn unrounded_size(&self, id: LayoutId, scale_factor: f32) -> Size<Pixels> {
        let layout = self.taffy.unrounded_layout(id.into());
        size(
            Pixels(layout.size.width / scale_factor),
            Pixels(layout.size.height / scale_factor),
        )
    }

    /// gpuijs patch: the node's unrounded bounds relative to its parent's border box, in
    /// CSS pixels, with its own `translate` applied (ancestor translates and positions
    /// cancel when a parent measures content extents from its content-box origin, which
    /// is the only use). Unlike `layout_bounds` this neither snaps to device pixels nor
    /// accumulates ancestor origins, so extents measured from it keep the solver's exact
    /// fit/overflow relation at any scale factor.
    pub fn child_unrounded_bounds(&self, id: LayoutId, scale_factor: f32) -> Bounds<Pixels> {
        let layout = self.taffy.unrounded_layout(id.into());
        let bounds_size = size(
            Pixels(layout.size.width / scale_factor),
            Pixels(layout.size.height / scale_factor),
        );
        Bounds {
            origin: point(
                Pixels(layout.location.x / scale_factor),
                Pixels(layout.location.y / scale_factor),
            ) + self.translation_offset(id, bounds_size),
            size: bounds_size,
        }
    }

    /// gpuijs patch: `overflow_size` before Taffy's device-pixel rounding.
    pub fn unrounded_overflow_size(&self, id: LayoutId, scale_factor: f32) -> Size<Pixels> {
        let layout = self.taffy.unrounded_layout(id.into());
        let overflow = self.taffy.style(id.into()).expect(EXPECT_MESSAGE).overflow;
        let extent = |size: f32, content: f32, o: taffy::Overflow| match o {
            taffy::Overflow::Visible => Pixels(size.max(content) / scale_factor),
            _ => Pixels(size / scale_factor),
        };
        size(
            extent(layout.size.width, layout.content_size.width, overflow.x),
            extent(layout.size.height, layout.content_size.height, overflow.y),
        )
    }

    /// gpuijs patch: the parent layout node's resolved padding and border widths,
    /// in CSS pixels and top/right/bottom/left order.
    pub fn parent_edges(&self, id: LayoutId, scale_factor: f32) -> Option<([f32; 4], [f32; 4])> {
        let parent = self.taffy.parent(id.into())?;
        self.edges(parent.into(), scale_factor)
    }

    /// gpuijs patch: the layout node's own resolved padding and border widths, in CSS
    /// pixels and top/right/bottom/left order. `parent_edges` of a child returns these
    /// for its parent; this is the same for the node itself, which a childless element
    /// has no child to ask through.
    pub fn edges(&self, id: LayoutId, scale_factor: f32) -> Option<([f32; 4], [f32; 4])> {
        let layout = self.taffy.layout(id.into()).expect(EXPECT_MESSAGE);
        let edges = |r: TaffyRect<f32>| {
            [
                r.top / scale_factor,
                r.right / scale_factor,
                r.bottom / scale_factor,
                r.left / scale_factor,
            ]
        };
        Some((edges(layout.padding), edges(layout.border)))
    }

    /// gpuijs patch: the parent node's content box in physical pixels, rounded where its two
    /// content edges land rather than by subtracting independently rounded border/padding widths.
    pub fn parent_device_content_size(&self, id: LayoutId) -> Option<(f32, f32)> {
        let parent = self.taffy.parent(id.into())?;
        Some(self.device_content_size(parent.into()))
    }

    pub fn device_content_size(&self, id: LayoutId) -> (f32, f32) {
        let mut at = id.into();
        let (mut x, mut y) = (0.0, 0.0);
        loop {
            let layout = self.taffy.unrounded_layout(at);
            x += layout.location.x;
            y += layout.location.y;
            match self.taffy.parent(at) {
                Some(next) => at = next,
                None => break,
            }
        }
        let layout = self.taffy.unrounded_layout(id.into());
        let edge = |outside: f32, inside: f32| (outside.round() - inside.round()).max(0.0);
        let width = edge(
            x + layout.size.width - layout.border.right - layout.padding.right,
            x + layout.border.left + layout.padding.left,
        );
        let height = edge(
            y + layout.size.height - layout.border.bottom - layout.padding.bottom,
            y + layout.border.top + layout.padding.top,
        );
        (width, height)
    }

    /// gpuijs patch: the node's size grown on each axis where it lets content overflow visibly
    /// (a table's columns past its width), so a scrolling ancestor can reach that content.
    pub fn overflow_size(&self, id: LayoutId, scale_factor: f32) -> Size<Pixels> {
        let layout = self.taffy.layout(id.into()).expect(EXPECT_MESSAGE);
        let overflow = self.taffy.style(id.into()).expect(EXPECT_MESSAGE).overflow;
        let extent = |size: f32, content: f32, o: taffy::Overflow| match o {
            taffy::Overflow::Visible => Pixels(size.max(content) / scale_factor),
            _ => Pixels(size / scale_factor),
        };
        size(
            extent(layout.size.width, layout.content_size.width, overflow.x),
            extent(layout.size.height, layout.content_size.height, overflow.y),
        )
    }
}

/// A unique identifier for a layout node, generated when requesting a layout from Taffy
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
#[repr(transparent)]
pub struct LayoutId(NodeId);

impl LayoutId {
    fn to_taffy_slice(node_ids: &[Self]) -> &[taffy::NodeId] {
        // SAFETY: LayoutId is repr(transparent) to taffy::tree::NodeId.
        unsafe { std::mem::transmute::<&[LayoutId], &[taffy::NodeId]>(node_ids) }
    }
}

impl std::hash::Hash for LayoutId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        u64::from(self.0).hash(state);
    }
}

impl From<NodeId> for LayoutId {
    fn from(node_id: NodeId) -> Self {
        Self(node_id)
    }
}

impl From<LayoutId> for NodeId {
    fn from(layout_id: LayoutId) -> NodeId {
        layout_id.0
    }
}

// gpuijs patch: full grid track lists.
fn to_grid_template<S: taffy::style::CheapCloneStr>(
    tracks: &[crate::GridTrack],
    rem_size: Pixels,
    scale_factor: f32,
) -> Vec<taffy::GridTemplateComponent<S>> {
    tracks
        .iter()
        .map(|t| match t {
            crate::GridTrack::Repeat(count, inner) => taffy::style_helpers::repeat(
                *count,
                inner.iter().map(|t| to_track(t, rem_size, scale_factor)).collect(),
            ),
            crate::GridTrack::RepeatAuto(fit, inner) => taffy::style_helpers::repeat(
                match fit {
                    true => taffy::RepetitionCount::AutoFit,
                    false => taffy::RepetitionCount::AutoFill,
                },
                inner.iter().map(|t| to_track(t, rem_size, scale_factor)).collect(),
            ),
            t => taffy::GridTemplateComponent::Single(to_track(t, rem_size, scale_factor)),
        })
        .collect()
}

fn to_grid_tracks(
    tracks: &Option<Vec<crate::GridTrack>>,
    rem_size: Pixels,
    scale_factor: f32,
) -> Vec<taffy::TrackSizingFunction> {
    tracks
        .iter()
        .flatten()
        .map(|t| to_track(t, rem_size, scale_factor))
        .collect()
}

fn to_track(t: &crate::GridTrack, rem_size: Pixels, scale_factor: f32) -> taffy::TrackSizingFunction {
    use crate::GridTrack as T;
    use taffy::{MaxTrackSizingFunction as Max, MinTrackSizingFunction as Min};
    let px = |l: &AbsoluteLength| l.to_taffy(rem_size, scale_factor);
    let min = |t: &T| match t {
        T::Length(l) => Min::length(px(l)),
        T::Percent(p) => Min::percent(*p),
        T::Calc(e) => Min::calc(e.scale_pixels(scale_factor).handle()),
        T::MinContent => Min::min_content(),
        T::MaxContent => Min::max_content(),
        _ => Min::auto(),
    };
    let max = |t: &T| match t {
        T::Length(l) => Max::length(px(l)),
        T::Percent(p) => Max::percent(*p),
        T::Calc(e) => Max::calc(e.scale_pixels(scale_factor).handle()),
        T::Fr(f) => Max::fr(*f),
        T::MinContent => Max::min_content(),
        T::MaxContent => Max::max_content(),
        T::FitContent(l) => Max::fit_content_px(px(l)),
        _ => Max::auto(),
    };
    match t {
        T::MinMax(lo, hi) => taffy::MinMax { min: min(lo), max: max(hi) },
        t => taffy::MinMax { min: min(t), max: max(t) },
    }
}

trait ToTaffy<Output> {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> Output;
}

impl ToTaffy<taffy::style::Style> for Style {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::Style {
        use taffy::style_helpers::{fr, length, minmax, repeat};

        fn to_grid_line(
            placement: &Range<crate::GridPlacement>,
        ) -> taffy::Line<taffy::GridPlacement> {
            taffy::Line {
                start: placement.start.into(),
                end: placement.end.into(),
            }
        }

        fn to_grid_repeat<T: taffy::style::CheapCloneStr>(
            unit: &Option<u16>,
        ) -> Vec<taffy::GridTemplateComponent<T>> {
            // grid-template-columns: repeat(<number>, minmax(0, 1fr));
            unit.map(|count| vec![repeat(count, vec![minmax(length(0.0_f32), fr(1.0_f32))])])
                .unwrap_or_default()
        }

        taffy::style::Style {
            display: self.display.into(),
            overflow: self.overflow.into(),
            scrollbar_width: self.scrollbar_width.to_taffy(rem_size, scale_factor),
            position: self.position.into(),
            inset: self.inset.to_taffy(rem_size, scale_factor),
            size: self.size.to_taffy(rem_size, scale_factor),
            min_size: self.min_size.to_taffy(rem_size, scale_factor),
            max_size: self.max_size.to_taffy(rem_size, scale_factor),
            aspect_ratio: self.aspect_ratio,
            contain_inline_size: self.contain_inline_size,
            grid_table_columns: self.grid_table_columns,
            item_is_replaced: self.item_is_replaced,
            box_sizing: match self.content_box {
                true => taffy::style::BoxSizing::ContentBox,
                false => taffy::style::BoxSizing::BorderBox,
            },
            margin: self.margin.to_taffy(rem_size, scale_factor),
            padding: self.padding.to_taffy(rem_size, scale_factor),
            border: self.border_widths.to_taffy(rem_size, scale_factor),
            align_items: self.align_items.map(|x| x.into()),
            align_self: self.align_self.map(|x| x.into()),
            align_content: self.align_content.map(|x| x.into()),
            justify_content: self.justify_content.map(|x| x.into()),
            gap: self.gap.to_taffy(rem_size, scale_factor),
            flex_direction: self.flex_direction.into(),
            flex_wrap: self.flex_wrap.into(),
            flex_basis: self.flex_basis.to_taffy(rem_size, scale_factor),
            flex_grow: self.flex_grow,
            flex_shrink: self.flex_shrink,
            grid_template_rows: match &self.grid_template_rows {
                Some(tracks) => to_grid_template(tracks, rem_size, scale_factor),
                None => to_grid_repeat(&self.grid_rows),
            },
            grid_template_columns: match &self.grid_template_columns {
                Some(tracks) => to_grid_template(tracks, rem_size, scale_factor),
                None => to_grid_repeat(&self.grid_cols),
            },
            grid_auto_rows: to_grid_tracks(&self.grid_auto_rows, rem_size, scale_factor),
            grid_auto_columns: to_grid_tracks(&self.grid_auto_columns, rem_size, scale_factor),
            justify_self: self.justify_self.map(|x| x.into()),
            justify_items: self.justify_items.map(|x| x.into()),
            grid_auto_flow: match self.grid_auto_flow {
                crate::GridAutoFlow::Row => taffy::style::GridAutoFlow::Row,
                crate::GridAutoFlow::Column => taffy::style::GridAutoFlow::Column,
                crate::GridAutoFlow::RowDense => taffy::style::GridAutoFlow::RowDense,
                crate::GridAutoFlow::ColumnDense => taffy::style::GridAutoFlow::ColumnDense,
            },
            grid_row: self
                .grid_location
                .as_ref()
                .map(|location| to_grid_line(&location.row))
                .unwrap_or_default(),
            grid_column: self
                .grid_location
                .as_ref()
                .map(|location| to_grid_line(&location.column))
                .unwrap_or_default(),
            ..Default::default()
        }
    }
}

impl ToTaffy<f32> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> f32 {
        match self {
            AbsoluteLength::Pixels(pixels) => {
                let pixels: f32 = pixels.into();
                pixels * scale_factor
            }
            AbsoluteLength::Rems(rems) => {
                let pixels: f32 = (*rems * rem_size).into();
                pixels * scale_factor
            }
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentageAuto> for Length {
    fn to_taffy(
        &self,
        rem_size: Pixels,
        scale_factor: f32,
    ) -> taffy::prelude::LengthPercentageAuto {
        match self {
            Length::Definite(length) => length.to_taffy(rem_size, scale_factor),
            Length::Auto => taffy::prelude::LengthPercentageAuto::auto(),
            Length::MinContent => taffy::prelude::LengthPercentageAuto::auto(),
            Length::MaxContent => taffy::prelude::LengthPercentageAuto::auto(),
        }
    }
}

impl ToTaffy<taffy::style::Dimension> for Length {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::prelude::Dimension {
        match self {
            Length::Definite(length) => length.to_taffy(rem_size, scale_factor),
            Length::Auto => taffy::prelude::Dimension::auto(),
            // Dimension has no intrinsic constructors upstream, but CompactLength carries them
            // for CSS grid/flex/block sizing.
            Length::MinContent => unsafe { taffy::prelude::Dimension::from_raw(taffy::style::CompactLength::min_content()) },
            Length::MaxContent => unsafe { taffy::prelude::Dimension::from_raw(taffy::style::CompactLength::max_content()) },
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentage> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentage {
        match self {
            DefiniteLength::Absolute(length) => match length {
                AbsoluteLength::Pixels(pixels) => {
                    let pixels: f32 = pixels.into();
                    taffy::style::LengthPercentage::length(pixels * scale_factor)
                }
                AbsoluteLength::Rems(rems) => {
                    let pixels: f32 = (*rems * rem_size).into();
                    taffy::style::LengthPercentage::length(pixels * scale_factor)
                }
            },
            DefiniteLength::Fraction(fraction) => {
                taffy::style::LengthPercentage::percent(*fraction)
            }
            DefiniteLength::Calc(fraction, pixels) => taffy::style::LengthPercentage::calc(
                calc_handle(*fraction, f32::from(*pixels) * scale_factor),
            ),
            DefiniteLength::Expr(e) => {
                taffy::style::LengthPercentage::calc(e.scale_pixels(scale_factor).handle())
            }
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentageAuto> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentageAuto {
        match self {
            DefiniteLength::Absolute(length) => match length {
                AbsoluteLength::Pixels(pixels) => {
                    let pixels: f32 = pixels.into();
                    taffy::style::LengthPercentageAuto::length(pixels * scale_factor)
                }
                AbsoluteLength::Rems(rems) => {
                    let pixels: f32 = (*rems * rem_size).into();
                    taffy::style::LengthPercentageAuto::length(pixels * scale_factor)
                }
            },
            DefiniteLength::Fraction(fraction) => {
                taffy::style::LengthPercentageAuto::percent(*fraction)
            }
            DefiniteLength::Calc(fraction, pixels) => taffy::style::LengthPercentageAuto::calc(
                calc_handle(*fraction, f32::from(*pixels) * scale_factor),
            ),
            DefiniteLength::Expr(e) => {
                taffy::style::LengthPercentageAuto::calc(e.scale_pixels(scale_factor).handle())
            }
        }
    }
}

impl ToTaffy<taffy::style::Dimension> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::Dimension {
        match self {
            DefiniteLength::Absolute(length) => match length {
                AbsoluteLength::Pixels(pixels) => {
                    let pixels: f32 = pixels.into();
                    taffy::style::Dimension::length(pixels * scale_factor)
                }
                AbsoluteLength::Rems(rems) => {
                    taffy::style::Dimension::length((*rems * rem_size * scale_factor).into())
                }
            },
            DefiniteLength::Fraction(fraction) => taffy::style::Dimension::percent(*fraction),
            DefiniteLength::Calc(fraction, pixels) => taffy::style::Dimension::calc(calc_handle(
                *fraction,
                f32::from(*pixels) * scale_factor,
            )),
            DefiniteLength::Expr(e) => {
                taffy::style::Dimension::calc(e.scale_pixels(scale_factor).handle())
            }
        }
    }
}

/// gpuijs patch: taffy's handle for `fraction * basis + length` (resolved by the vendored
/// `TaffyTree`).
fn calc_handle(fraction: f32, length: f32) -> *const () {
    crate::CalcExpr::new(&[0.0, fraction, length]).handle()
}

impl ToTaffy<taffy::style::LengthPercentage> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentage {
        match self {
            AbsoluteLength::Pixels(pixels) => {
                let pixels: f32 = pixels.into();
                taffy::style::LengthPercentage::length(pixels * scale_factor)
            }
            AbsoluteLength::Rems(rems) => {
                let pixels: f32 = (*rems * rem_size).into();
                taffy::style::LengthPercentage::length(pixels * scale_factor)
            }
        }
    }
}

impl<T, T2> From<TaffyPoint<T>> for Point<T2>
where
    T: Into<T2>,
    T2: Clone + Debug + Default + PartialEq,
{
    fn from(point: TaffyPoint<T>) -> Point<T2> {
        Point {
            x: point.x.into(),
            y: point.y.into(),
        }
    }
}

impl<T, T2> From<Point<T>> for TaffyPoint<T2>
where
    T: Into<T2> + Clone + Debug + Default + PartialEq,
{
    fn from(val: Point<T>) -> Self {
        TaffyPoint {
            x: val.x.into(),
            y: val.y.into(),
        }
    }
}

impl<T, U> ToTaffy<TaffySize<U>> for Size<T>
where
    T: ToTaffy<U> + Clone + Debug + Default + PartialEq,
{
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> TaffySize<U> {
        TaffySize {
            width: self.width.to_taffy(rem_size, scale_factor),
            height: self.height.to_taffy(rem_size, scale_factor),
        }
    }
}

impl<T, U> ToTaffy<TaffyRect<U>> for Edges<T>
where
    T: ToTaffy<U> + Clone + Debug + Default + PartialEq,
{
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> TaffyRect<U> {
        TaffyRect {
            top: self.top.to_taffy(rem_size, scale_factor),
            right: self.right.to_taffy(rem_size, scale_factor),
            bottom: self.bottom.to_taffy(rem_size, scale_factor),
            left: self.left.to_taffy(rem_size, scale_factor),
        }
    }
}

impl<T, U> From<TaffySize<T>> for Size<U>
where
    T: Into<U>,
    U: Clone + Debug + Default + PartialEq,
{
    fn from(taffy_size: TaffySize<T>) -> Self {
        Size {
            width: taffy_size.width.into(),
            height: taffy_size.height.into(),
        }
    }
}

impl<T, U> From<Size<T>> for TaffySize<U>
where
    T: Into<U> + Clone + Debug + Default + PartialEq,
{
    fn from(size: Size<T>) -> Self {
        TaffySize {
            width: size.width.into(),
            height: size.height.into(),
        }
    }
}

/// The space available for an element to be laid out in
#[derive(Copy, Clone, Default, Debug, Eq, PartialEq)]
pub enum AvailableSpace {
    /// The amount of space available is the specified number of pixels
    Definite(Pixels),
    /// The amount of space available is indefinite and the node should be laid out under a min-content constraint
    #[default]
    MinContent,
    /// The amount of space available is indefinite and the node should be laid out under a max-content constraint
    MaxContent,
}

impl AvailableSpace {
    /// Returns a `Size` with both width and height set to `AvailableSpace::MinContent`.
    ///
    /// This function is useful when you want to create a `Size` with the minimum content constraints
    /// for both dimensions.
    ///
    /// # Examples
    ///
    /// ```
    /// use gpui::AvailableSpace;
    /// let min_content_size = AvailableSpace::min_size();
    /// assert_eq!(min_content_size.width, AvailableSpace::MinContent);
    /// assert_eq!(min_content_size.height, AvailableSpace::MinContent);
    /// ```
    pub const fn min_size() -> Size<Self> {
        Size {
            width: Self::MinContent,
            height: Self::MinContent,
        }
    }
}

impl From<AvailableSpace> for TaffyAvailableSpace {
    fn from(space: AvailableSpace) -> TaffyAvailableSpace {
        match space {
            AvailableSpace::Definite(Pixels(value)) => TaffyAvailableSpace::Definite(value),
            AvailableSpace::MinContent => TaffyAvailableSpace::MinContent,
            AvailableSpace::MaxContent => TaffyAvailableSpace::MaxContent,
        }
    }
}

impl From<TaffyAvailableSpace> for AvailableSpace {
    fn from(space: TaffyAvailableSpace) -> AvailableSpace {
        match space {
            TaffyAvailableSpace::Definite(value) => AvailableSpace::Definite(Pixels(value)),
            TaffyAvailableSpace::MinContent => AvailableSpace::MinContent,
            TaffyAvailableSpace::MaxContent => AvailableSpace::MaxContent,
        }
    }
}

impl From<Pixels> for AvailableSpace {
    fn from(pixels: Pixels) -> Self {
        AvailableSpace::Definite(pixels)
    }
}

impl From<Size<Pixels>> for Size<AvailableSpace> {
    fn from(size: Size<Pixels>) -> Self {
        Size {
            width: AvailableSpace::Definite(size.width),
            height: AvailableSpace::Definite(size.height),
        }
    }
}
