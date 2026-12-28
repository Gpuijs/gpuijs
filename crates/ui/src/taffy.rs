use crate::collections::{FxHashMap, FxHashSet};
use crate::{
    AbsoluteLength, App, Bounds, DefiniteLength, Edges, Length, Pixels, Point, Size, Style, Window,
    point, size,
};
use smallvec::SmallVec;
use stacksafe::{StackSafe, stacksafe};
use std::{fmt::Debug, mem, ops::Range};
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
    /// gpuijs patch: what the measured size depends on, if the element knows (see
    /// `request_measured_layout`), and whether `measure` ran this frame.
    key: Option<u64>,
    ran: bool,
}

pub struct TaffyLayoutEngine {
    taffy: TaffyTree<NodeContext>,
    absolute_layout_bounds: FxHashMap<LayoutId, Bounds<Pixels>>,
    computed_layouts: FxHashSet<LayoutId>,
    /// `Style::translate` per node, lengths already in pixels, and `Style::translate_px` (gpuijs patch).
    translations: FxHashMap<LayoutId, (Point<DefiniteLength>, Point<Pixels>)>,
    /// gpuijs patch: the tree is kept from frame to frame, so taffy's caches skip what didn't
    /// change: each node is the one requested at the same place when it was last requested (the
    /// element id path, and how many were requested there before it), given this frame's style and
    /// children. Those unchanged, holding nothing that changed, keep their cached layouts. A
    /// subtree nothing changed in is kept whole (`reuse`), its nodes left where they are. Nodes by
    /// place, how many were requested at each place when it last was, and the places requested
    /// this frame.
    nodes: FxHashMap<(u64, u32), NodeId>,
    counts: FxHashMap<u64, u32>,
    counted: FxHashSet<u64>,
    /// The places `reuse` can serve: their last request's node is in the tree.
    reusable: FxHashSet<u64>,
    /// This frame's nodes that changed or hold one that did, and those of them requested since the
    /// last layout, children first: which are laid out again is found then (`TaffyTree::settle`).
    changed: FxHashSet<NodeId>,
    unsettled: Vec<NodeId>,
    /// Measured leaves kept with their cached sizes: measured again at their size after layout if
    /// it didn't, since their elements keep what measuring found (text its lines).
    unmeasured: Vec<NodeId>,
    /// gpuijs patch: each node's place, and what may have left the tree this frame (see `clear`):
    /// children a renewed node no longer holds, the nodes requested or reused, the roots laid out
    /// this frame and last.
    keys: FxHashMap<NodeId, (u64, u32)>,
    orphans: Vec<NodeId>,
    touched: Vec<NodeId>,
    roots: FxHashSet<NodeId>,
    last_roots: FxHashSet<NodeId>,
}

const EXPECT_MESSAGE: &str = "we should avoid taffy layout errors by construction if possible";

/// gpuijs patch: how taffy measures the leaves of a layout, whose lengths are in device pixels.
fn measurer(
    scale_factor: f32,
    window: &mut Window,
    cx: &mut App,
) -> impl FnMut(
    TaffySize<Option<f32>>,
    TaffySize<TaffyAvailableSpace>,
    NodeId,
    Option<&mut NodeContext>,
    &taffy::Style,
) -> TaffySize<f32> {
    move |known_dimensions, available_space, _id, node_context, _style| {
        let Some(node_context) = node_context else {
            return TaffySize::default();
        };
        node_context.ran = true;
        let known_dimensions = Size {
            width: known_dimensions.width.map(|e| Pixels(e / scale_factor)),
            height: known_dimensions.height.map(|e| Pixels(e / scale_factor)),
        };
        let untransform = |ev: TaffyAvailableSpace| match ev {
            TaffyAvailableSpace::Definite(pixels) => {
                AvailableSpace::Definite(Pixels(pixels / scale_factor))
            }
            TaffyAvailableSpace::MinContent => AvailableSpace::MinContent,
            TaffyAvailableSpace::MaxContent => AvailableSpace::MaxContent,
        };
        let available_space = size(
            untransform(available_space.width),
            untransform(available_space.height),
        );
        let a: Size<Pixels> = (node_context.measure)(known_dimensions, available_space, window, cx);
        size(a.width.0 * scale_factor, a.height.0 * scale_factor).into()
    }
}

impl TaffyLayoutEngine {
    pub fn new() -> Self {
        let mut taffy = TaffyTree::new();
        taffy.enable_rounding();
        TaffyLayoutEngine {
            taffy,
            absolute_layout_bounds: FxHashMap::default(),
            computed_layouts: FxHashSet::default(),
            translations: FxHashMap::default(),
            nodes: FxHashMap::default(),
            counts: FxHashMap::default(),
            counted: FxHashSet::default(),
            reusable: FxHashSet::default(),
            changed: FxHashSet::default(),
            unsettled: Vec::new(),
            unmeasured: Vec::new(),
            keys: FxHashMap::default(),
            orphans: Vec::new(),
            touched: Vec::new(),
            roots: FxHashSet::default(),
            last_roots: FxHashSet::default(),
        }
    }

    /// Ends the frame: nodes no longer in the tree are dropped. Only what may have left it is
    /// looked at (see `orphans`): one is gone unless it is a root or its parent holds it, and its
    /// subtree goes with it, but for nodes held elsewhere now.
    pub fn clear(&mut self) {
        let mut candidates = mem::take(&mut self.orphans);
        candidates.append(&mut self.touched);
        candidates.extend(self.last_roots.drain());
        let gone: Vec<NodeId> = candidates
            .into_iter()
            .filter(|&n| {
                self.taffy.contains(n)
                    && !self.roots.contains(&n)
                    && !self.taffy.parent(n).is_some_and(|p| {
                        self.taffy.contains(p) && self.taffy.children_slice(p).contains(&n)
                    })
            })
            .collect();
        for node in gone {
            self.remove_tree(node);
        }
        for place in self.counted.drain() {
            let count = self.counts.get(&place).copied().unwrap_or(0);
            match count > 0 && self.nodes.contains_key(&(place, count - 1)) {
                true => self.reusable.insert(place),
                false => self.reusable.remove(&place),
            };
        }
        self.last_roots = mem::take(&mut self.roots);
        for node in self.changed.drain() {
            self.taffy.settled(node);
        }
        self.unsettled.clear();
        self.unmeasured.clear();
        self.absolute_layout_bounds.clear();
        self.computed_layouts.clear();
    }

    /// gpuijs patch: drops `node` and what it holds (but for nodes held elsewhere now).
    fn remove_tree(&mut self, node: NodeId) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if !self.taffy.contains(n) {
                continue;
            }
            for &child in self.taffy.children_slice(n) {
                if self.taffy.parent(child) == Some(n) && !self.roots.contains(&child) {
                    stack.push(child);
                }
            }
            if let Some(key) = self.keys.remove(&n)
                && self.nodes.get(&key) == Some(&n)
            {
                self.nodes.remove(&key);
                if self.counts.get(&key.0) == Some(&(key.1 + 1)) {
                    self.reusable.remove(&key.0);
                }
                if key.1 == 0 && !self.counted.contains(&key.0) {
                    self.counts.remove(&key.0);
                }
            }
            self.translations.remove(&LayoutId(n));
            self.taffy.remove_unreached(n);
        }
    }

    /// gpuijs patch: the node last requested at `place` (the last request there: a box's own,
    /// after its children's) and everything under it, kept as this frame's without being requested
    /// again: for a layout of the window where nothing under that box changed. Its nodes stay
    /// where they are.
    pub fn reuse(&mut self, place: u64) -> Option<LayoutId> {
        crate::profile::time("reuse", || {
            if self.counted.contains(&place) {
                return None;
            }
            let count = self.counts.get(&place)?.checked_sub(1)?;
            let root = *self.nodes.get(&(place, count))?;
            self.counted.insert(place);
            self.touched.push(root);
            Some(LayoutId(root))
        })
    }

    /// gpuijs patch: the places `reuse` can serve this frame.
    pub fn reusable_places(&self) -> &FxHashSet<u64> {
        &self.reusable
    }

    /// gpuijs patch: the node a reused subtree holds for `place` (see `reuse`).
    pub fn reused_node(&self, place: u64) -> Option<LayoutId> {
        let count = self.counts.get(&place)?.checked_sub(1)?;
        self.nodes.get(&(place, count)).map(|&node| LayoutId(node))
    }

    /// gpuijs patch: the node for a request at `place` (see `last_nodes`): last frame's, renewed,
    /// or a new one.
    fn node(
        &mut self,
        place: u64,
        style: taffy::Style,
        children: &[LayoutId],
        context: Option<NodeContext>,
    ) -> LayoutId {
        // The first request at a place this frame counts from 0 again.
        let count = match self.counted.insert(place) {
            true => 0,
            false => self.counts.get(&place).copied().unwrap_or(0),
        };
        self.counts.insert(place, count + 1);
        let key = (place, count);
        // This is safe because LayoutId is repr(transparent) to taffy::tree::NodeId.
        let children = LayoutId::to_taffy_slice(children);
        let node = match self.nodes.get(&key).copied() {
            Some(node) => {
                // What it held and no longer does may have left the tree (see `clear`).
                let old = self.taffy.children_slice(node);
                if old != children {
                    self.orphans
                        .extend(old.iter().filter(|c| !children.contains(c)));
                }
                let old_key = self.taffy.get_node_context(node).and_then(|c| c.key);
                let measured = context.as_ref().map(|c| c.key);
                let holds = children.iter().any(|c| self.changed.contains(c));
                let anew = measured.is_some_and(|key| key.is_none() || key != old_key);
                if self.taffy.renew(node, style, children, context, anew, holds) {
                    self.changed.insert(node);
                    self.unsettled.push(node);
                } else if measured.is_some() {
                    self.unmeasured.push(node);
                }
                node
            }
            None => {
                let node = match context {
                    Some(context) => self.taffy.new_leaf_with_context(style, context),
                    None if children.is_empty() => self.taffy.new_leaf(style),
                    None => self.taffy.new_with_children(style, children),
                }
                .expect(EXPECT_MESSAGE);
                self.changed.insert(node);
                self.unsettled.push(node);
                node
            }
        };
        self.keys.insert(node, key);
        self.nodes.insert(key, node);
        self.touched.push(node);
        node.into()
    }

    pub fn request_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        children: &[LayoutId],
        place: u64,
    ) -> LayoutId {
        let taffy_style = style.to_taffy(rem_size, scale_factor);
        let id = self.node(place, taffy_style, children, None);
        self.record_translate(id, &style, rem_size);
        id
    }

    // gpuijs patch: remembers a node's translate, with rems resolved now while the rem size is known.
    fn record_translate(&mut self, id: LayoutId, style: &Style, rem_size: Pixels) {
        if style.translate.is_some() || style.translate_px.is_some() {
            let px = |l: DefiniteLength| match l {
                DefiniteLength::Absolute(a) => {
                    DefiniteLength::Absolute(AbsoluteLength::Pixels(a.to_pixels(rem_size)))
                }
                fraction => fraction,
            };
            let zero = DefiniteLength::Absolute(AbsoluteLength::Pixels(Pixels::ZERO));
            let t = style.translate.unwrap_or(point(zero, zero));
            let extra = style.translate_px.unwrap_or_default();
            self.translations
                .insert(id, (point(px(t.x), px(t.y)), extra));
        } else {
            // Kept from frame to frame with its node.
            self.translations.remove(&id);
        }
    }

    /// `key` (gpuijs patch): a hash of all the measured size depends on, so an unchanged node keeps
    /// its cached sizes; with none it is measured again each frame.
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
        place: u64,
        key: Option<u64>,
    ) -> LayoutId {
        let taffy_style = style.to_taffy(rem_size, scale_factor);
        let context = NodeContext {
            measure: StackSafe::new(Box::new(measure)),
            key: key.map(|k| k ^ scale_factor.to_bits() as u64),
            ran: false,
        };
        let id = self.node(place, taffy_style, &[], Some(context));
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

        // gpuijs patch: a node kept from last frame (see `nodes`) may have been a child then.
        self.taffy.unparent(id.into());
        self.roots.insert(id.into());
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

        let unsettled = mem::take(&mut self.unsettled);
        self.taffy
            .settle(&unsettled, measurer(scale_factor, window, cx));
        self.taffy
            .compute_layout_with_measure(
                id.into(),
                available_space.into(),
                measurer(scale_factor, window, cx),
            )
            .expect(EXPECT_MESSAGE);

        // gpuijs patch: with `GPUIJS_CHECK_LAYOUT` set, the layout is done again from scratch
        // and any node that comes out elsewhere is reported (the second layout is kept).
        if std::env::var_os("GPUIJS_CHECK_LAYOUT").is_some() {
            let mut stack = vec![NodeId::from(id)];
            let mut before = Vec::new();
            while let Some(n) = stack.pop() {
                before.push((n, *self.taffy.layout(n).expect(EXPECT_MESSAGE)));
                stack.extend(self.taffy.children(n).expect(EXPECT_MESSAGE));
            }
            self.taffy.clear_caches();
            self.taffy
                .compute_layout_with_measure(
                    id.into(),
                    available_space.into(),
                    measurer(scale_factor, window, cx),
                )
                .expect(EXPECT_MESSAGE);
            let mut wrong = 0;
            for (n, old) in before {
                let new = *self.taffy.layout(n).expect(EXPECT_MESSAGE);
                if (old.location, old.size) != (new.location, new.size) {
                    if wrong < 5 {
                        eprintln!(
                            "[gpuijs] layout check: {n:?} {:?} {:?} was at {:?} {:?}, from scratch {:?} {:?}",
                            self.taffy.style(n).map(|s| (s.display, s.position)),
                            self.changed.contains(&n),
                            old.location,
                            old.size,
                            new.location,
                            new.size
                        );
                    }
                    wrong += 1;
                }
            }
            if wrong > 0 {
                eprintln!("[gpuijs] layout check: {wrong} nodes laid out differently");
            }
        }

        // gpuijs patch: measured leaves whose cached sizes taffy used, measured at their size.
        for node in mem::take(&mut self.unmeasured) {
            let laid_out = self.taffy.unrounded_layout(node).size;
            let Some(context) = self.taffy.get_node_context_mut(node).filter(|c| !c.ran) else {
                continue;
            };
            context.ran = true;
            let size = size(
                Pixels(laid_out.width / scale_factor),
                Pixels(laid_out.height / scale_factor),
            );
            (context.measure)(
                size.map(Some),
                size.map(AvailableSpace::Definite),
                window,
                cx,
            );
        }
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
        if let Some(t) = self.translations.get(&id) {
            let resolve = |l: DefiniteLength, size: Pixels| match l {
                DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => p,
                DefiniteLength::Fraction(f) => size * f,
                DefiniteLength::Calc(f, p) => size * f + p,
                DefiniteLength::Expr(e) => crate::px(e.eval(size.into())),
                DefiniteLength::Absolute(_) => Pixels::ZERO,
            };
            let (t, extra) = t;
            bounds.origin.x += resolve(t.x, bounds.size.width) + extra.x;
            bounds.origin.y += resolve(t.y, bounds.size.height) + extra.y;
        }
        self.absolute_layout_bounds.insert(id, bounds);

        bounds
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
                inner
                    .iter()
                    .map(|t| to_track(t, rem_size, scale_factor))
                    .collect(),
            ),
            crate::GridTrack::RepeatAuto(fit, inner) => taffy::style_helpers::repeat(
                match fit {
                    true => taffy::RepetitionCount::AutoFit,
                    false => taffy::RepetitionCount::AutoFill,
                },
                inner
                    .iter()
                    .map(|t| to_track(t, rem_size, scale_factor))
                    .collect(),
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

fn to_track(
    t: &crate::GridTrack,
    rem_size: Pixels,
    scale_factor: f32,
) -> taffy::TrackSizingFunction {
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
        T::MinMax(lo, hi) => taffy::MinMax {
            min: min(lo),
            max: max(hi),
        },
        t => taffy::MinMax {
            min: min(t),
            max: max(t),
        },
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
        }
    }
}

impl ToTaffy<taffy::style::Dimension> for Length {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::prelude::Dimension {
        match self {
            Length::Definite(length) => length.to_taffy(rem_size, scale_factor),
            Length::Auto => taffy::prelude::Dimension::auto(),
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
    /// use ui::AvailableSpace;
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
