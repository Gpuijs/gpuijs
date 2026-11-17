// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, Edges, Hsla, Pixels,
    Point, Radians, ScaledPixels, Size, bounds_tree::BoundsTree, point,
};
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    slice,
};

#[allow(non_camel_case_types, unused)]
pub(crate) type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

pub(crate) type DrawOrder = u32;

#[derive(Default)]
pub(crate) struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    /// gpuijs patch: groups, in the order they start, each the draw orders `start..end` its
    /// painting took, so a renderer can draw a group offscreen and composite it once, as CSS
    /// `opacity` and transforms do. Groups nest; `open_groups` holds the open ones (indices into
    /// `groups`) with the layer stacks set aside while each paints.
    groups: Vec<Group>,
    open_groups: Vec<(usize, Vec<DrawOrder>, Marks)>,
    /// gpuijs patch: the layer stacks set aside while replaying dissolved groups (see `replay`).
    dissolved_layers: Vec<Vec<DrawOrder>>,
    /// gpuijs patch: CSS `backdrop-filter: blur()` areas, sorted by order once finished.
    pub(crate) backdrops: Vec<Backdrop>,
    pub(crate) shadows: Vec<Shadow>,
    pub(crate) quads: Vec<Quad>,
    pub(crate) paths: Vec<Path<ScaledPixels>>,
    pub(crate) underlines: Vec<Underline>,
    pub(crate) monochrome_sprites: Vec<MonochromeSprite>,
    pub(crate) polychrome_sprites: Vec<PolychromeSprite>,
    pub(crate) surfaces: Vec<PaintSurface>,
}

impl Scene {
    pub fn clear(&mut self) {
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.groups.clear();
        self.open_groups.clear();
        self.dissolved_layers.clear();
        self.backdrops.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
    }

    /// gpuijs patch: how many groups the frame composites offscreen (`GPUIJS_PROFILE`).
    pub(crate) fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(order);
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    /// gpuijs patch: starts a group. `bounds` must cover everything painted (the viewport): the
    /// group starts above all that was painted before, and what it paints sorts above the start.
    pub fn push_group(&mut self, bounds: Bounds<ScaledPixels>, effect: GroupEffect) {
        let start = self.primitive_bounds.insert(bounds);
        self.groups.push(Group {
            start,
            end: DrawOrder::MAX,
            bounds,
            effect,
        });
        // An enclosing layer would give everything one order below the group's; set it aside.
        let layers = std::mem::take(&mut self.layer_stack);
        let marks = self.marks();
        self.open_groups.push((self.groups.len() - 1, layers, marks));
        self.paint_operations
            .push(PaintOperation::StartGroup(bounds, effect));
    }

    /// gpuijs patch: how much of each kind of primitive there is, to find what a group painted.
    fn marks(&self) -> Marks {
        Marks {
            operations: self.paint_operations.len(),
            groups: self.groups.len(),
            backdrops: self.backdrops.len(),
            shadows: self.shadows.len(),
            quads: self.quads.len(),
            paths: self.paths.len(),
            underlines: self.underlines.len(),
            monochrome_sprites: self.monochrome_sprites.len(),
            polychrome_sprites: self.polychrome_sprites.len(),
            surfaces: self.surfaces.len(),
        }
    }

    /// gpuijs patch: a group with only an opacity, whose primitives don't overlap, looks the same
    /// with each primitive's alpha scaled instead: do that and drop the group, saving the renderer
    /// an offscreen pass over the window (MUI dims each sidebar item to 70%). Glyphs may touch
    /// one another; only their antialiased edges meet. Returns whether it did.
    fn dissolve_group(&mut self, index: usize, start: &Marks) -> bool {
        const MAX_PRIMITIVES: usize = 48;
        let effect = self.groups[index].effect;
        let now = self.marks();
        // Taken just after this group started: any group since nests inside it.
        if effect.transform != TransformationMatrix::unit()
            || effect.filter.is_some()
            || now.groups != start.groups
            || now.backdrops != start.backdrops
            || now.paths != start.paths
            || now.surfaces != start.surfaces
        {
            return false;
        }
        let clipped = |b: &Bounds<ScaledPixels>, m: &ContentMask<ScaledPixels>| b.intersect(&m.bounds);
        let mut boxes: Vec<(bool, Bounds<ScaledPixels>)> = Vec::new();
        let shadows = self.shadows[start.shadows..].iter().map(|s| {
            let reach = if s.inset != 0 { &s.clip_bounds } else { &s.bounds };
            (false, clipped(&reach.dilate(s.blur_radius * 3.), &s.content_mask))
        });
        let quads = self.quads[start.quads..].iter().map(|q| (false, clipped(&q.bounds, &q.content_mask)));
        let underlines = self.underlines[start.underlines..]
            .iter()
            .map(|u| (false, clipped(&u.bounds, &u.content_mask)));
        let glyphs = self.monochrome_sprites[start.monochrome_sprites..]
            .iter()
            .map(|g| (true, clipped(&g.bounds, &g.content_mask)));
        let images = self.polychrome_sprites[start.polychrome_sprites..]
            .iter()
            .map(|p| (false, clipped(&p.bounds, &p.content_mask)));
        for item in shadows.chain(quads).chain(underlines).chain(glyphs).chain(images) {
            if boxes.len() == MAX_PRIMITIVES {
                return false;
            }
            let overlaps = boxes.iter().any(|(glyph, b)| {
                !(*glyph && item.0) && !b.intersect(&item.1).is_empty()
            });
            if overlaps {
                return false;
            }
            boxes.push(item);
        }
        let o = effect.opacity;
        let fade = |primitive: &mut Primitive| match primitive {
            Primitive::Shadow(s) => s.color = s.color.opacity(o),
            Primitive::Quad(q) => {
                q.background = q.background.opacity(o);
                q.border_color = q.border_color.opacity(o);
            }
            Primitive::Underline(u) => u.color = u.color.opacity(o),
            Primitive::MonochromeSprite(g) => g.color = g.color.opacity(o),
            Primitive::PolychromeSprite(p) => p.opacity *= o,
            Primitive::Path(_) | Primitive::Surface(_) => {}
        };
        for s in &mut self.shadows[start.shadows..] {
            s.color = s.color.opacity(o);
        }
        for q in &mut self.quads[start.quads..] {
            q.background = q.background.opacity(o);
            q.border_color = q.border_color.opacity(o);
        }
        for u in &mut self.underlines[start.underlines..] {
            u.color = u.color.opacity(o);
        }
        for g in &mut self.monochrome_sprites[start.monochrome_sprites..] {
            g.color = g.color.opacity(o);
        }
        for p in &mut self.polychrome_sprites[start.polychrome_sprites..] {
            p.opacity *= o;
        }
        // Replaying these operations paints the result again; the group's start becomes a no-op.
        // shortcut: replaying only what's inside into a fresh group would fade it twice; only
        // cached views replay, which gpuijs doesn't use.
        self.paint_operations[start.operations] = PaintOperation::Dissolved(Some(self.groups[index].bounds));
        for operation in &mut self.paint_operations[start.operations + 1..] {
            if let PaintOperation::Primitive(primitive) = operation {
                fade(primitive);
            }
        }
        self.groups.truncate(index);
        true
    }

    /// gpuijs patch: ends the group `push_group` started, above everything it painted, so what
    /// is painted next sorts after the group.
    pub fn pop_group(&mut self) {
        if let Some((index, layers, marks)) = self.open_groups.pop() {
            if self.dissolve_group(index, &marks) {
                self.layer_stack = layers;
                // Its end too takes a place, as an undissolved group's does.
                self.paint_operations.push(PaintOperation::Dissolved(None));
                return;
            }
            let end = self.primitive_bounds.insert(self.groups[index].bounds);
            self.groups[index].end = end;
            // The enclosing layers resume above the group.
            self.layer_stack = layers.iter().map(|_| end).collect();
        }
        self.paint_operations.push(PaintOperation::EndGroup);
    }

    /// gpuijs patch: the groups drawing `order`, outermost first.
    pub(crate) fn groups_at(&self, order: DrawOrder) -> impl Iterator<Item = (usize, GroupEffect)> + '_ {
        let started = self.groups.partition_point(|g| g.start <= order);
        self.groups[..started]
            .iter()
            .enumerate()
            .filter(move |(_, g)| order < g.end)
            .map(|(i, g)| (i, g.effect))
    }

    /// gpuijs patch: blurs what is drawn under `backdrop.bounds` before it, as CSS
    /// `backdrop-filter: blur()` does under an element's background.
    pub(crate) fn insert_backdrop(&mut self, mut backdrop: Backdrop) {
        let clipped_bounds = backdrop.bounds.intersect(&backdrop.content_mask.bounds);
        if clipped_bounds.is_empty() {
            return;
        }
        backdrop.order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        self.backdrops.push(backdrop.clone());
        self.paint_operations.push(PaintOperation::Backdrop(backdrop));
    }

    /// gpuijs patch: a primitive left out as cut entirely by its clip, before it was made.
    pub(crate) fn culled(&mut self, bounds: Bounds<ScaledPixels>) {
        self.paint_operations.push(PaintOperation::Culled(bounds));
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        let clipped_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            self.paint_operations.push(PaintOperation::Culled(primitive.bounds().clone()));
            return;
        }

        let order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(shadow.clone());
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                self.quads.push(quad.clone());
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(underline.clone());
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(sprite.clone());
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(sprite.clone());
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
            }
        }
        self.paint_operations
            .push(PaintOperation::Primitive(primitive));
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => self.insert_primitive(primitive.clone()),
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
                PaintOperation::StartGroup(bounds, effect) => self.push_group(*bounds, *effect),
                PaintOperation::EndGroup => self.pop_group(),
                // gpuijs patch: drawn as the group drew them, and kept, so a replay has as many
                // operations as what it replays and ranges recorded inside it move along with it
                // (see `PaintIndex::rebase`).
                PaintOperation::Dissolved(Some(bounds)) => {
                    self.primitive_bounds.insert(*bounds);
                    let layers = std::mem::take(&mut self.layer_stack);
                    self.dissolved_layers.push(layers);
                    self.paint_operations.push(PaintOperation::Dissolved(Some(*bounds)));
                }
                PaintOperation::Dissolved(None) => {
                    self.layer_stack = self.dissolved_layers.pop().unwrap_or_default();
                    self.paint_operations.push(PaintOperation::Dissolved(None));
                }
                PaintOperation::Backdrop(backdrop) => self.insert_backdrop(backdrop.clone()),
                PaintOperation::Culled(bounds) => self.paint_operations.push(PaintOperation::Culled(*bounds)),
            }
        }
    }

    /// gpuijs patch: `replay`, every primitive moved by `offset`, from inside the clip `from` to
    /// inside `to` (see `moved_mask`). Only for operations `movable_extent` accepted.
    pub fn replay_moved(
        &mut self,
        range: Range<usize>,
        prev_scene: &Scene,
        offset: Point<ScaledPixels>,
        from: &ContentMask<ScaledPixels>,
        to: &ContentMask<ScaledPixels>,
    ) {
        let mv = |b: &Bounds<ScaledPixels>| Bounds { origin: b.origin + offset, size: b.size };
        let mask = |m: &ContentMask<ScaledPixels>| moved_mask(m, offset, from, to);
        let mut layers = Vec::new();
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    let mut p = primitive.clone();
                    match &mut p {
                        Primitive::Shadow(s) => {
                            s.bounds = mv(&s.bounds);
                            s.clip_bounds = mv(&s.clip_bounds);
                            s.content_mask = mask(&s.content_mask);
                        }
                        Primitive::Quad(q) => {
                            q.bounds = mv(&q.bounds);
                            q.content_mask = mask(&q.content_mask);
                        }
                        Primitive::Path(path) => {
                            path.bounds = mv(&path.bounds);
                            path.content_mask = mask(&path.content_mask);
                            for v in &mut path.vertices {
                                v.xy_position = v.xy_position + offset;
                                v.content_mask = mask(&v.content_mask);
                            }
                        }
                        Primitive::Underline(u) => {
                            u.bounds = mv(&u.bounds);
                            u.content_mask = mask(&u.content_mask);
                        }
                        Primitive::MonochromeSprite(g) => {
                            g.bounds = mv(&g.bounds);
                            g.content_mask = mask(&g.content_mask);
                        }
                        Primitive::PolychromeSprite(i) => {
                            i.bounds = mv(&i.bounds);
                            i.content_mask = mask(&i.content_mask);
                        }
                        Primitive::Surface(_) => {}
                    }
                    self.insert_primitive(p)
                }
                // Cut by the clip it moved into, as `Window::paint_layer` cuts it: one moved out
                // of sight is left out.
                PaintOperation::StartLayer(bounds) => {
                    let cut = mv(bounds).intersect(&to.bounds);
                    layers.push(!cut.is_empty());
                    if !cut.is_empty() {
                        self.push_layer(cut);
                    }
                }
                PaintOperation::EndLayer => {
                    if layers.pop().unwrap_or(true) {
                        self.pop_layer();
                    }
                }
                PaintOperation::Dissolved(Some(bounds)) => {
                    self.primitive_bounds.insert(mv(bounds));
                    let layers = std::mem::take(&mut self.layer_stack);
                    self.dissolved_layers.push(layers);
                    self.paint_operations.push(PaintOperation::Dissolved(Some(mv(bounds))));
                }
                PaintOperation::Dissolved(None) => {
                    self.layer_stack = self.dissolved_layers.pop().unwrap_or_default();
                    self.paint_operations.push(PaintOperation::Dissolved(None));
                }
                PaintOperation::Culled(bounds) => self.paint_operations.push(PaintOperation::Culled(mv(bounds))),
                // Refused by `movable_extent`.
                PaintOperation::StartGroup(..) | PaintOperation::EndGroup | PaintOperation::Backdrop(_) => {
                    unreachable!("moved replay of a group or backdrop")
                }
            }
        }
    }

    /// gpuijs patch: whether `replay_moved` draws what `range` painted inside the clip `from`
    /// exactly, moved by `offset`: no groups, backdrops, surfaces or transformed sprites, whose
    /// drawing depends on where they are in other ways; every clip inside `from` it was drawn in
    /// moves exactly (see `moved_clip_exact`); and all it left out as cut entirely stays cut
    /// (`culled_ok`).
    pub fn movable(
        &self,
        range: Range<usize>,
        from: &ContentMask<ScaledPixels>,
        offset: Point<ScaledPixels>,
        culled_ok: impl Fn(&Bounds<ScaledPixels>) -> bool,
    ) -> bool {
        self.paint_operations[range].iter().all(|operation| match operation {
            PaintOperation::Primitive(p) => match p {
                Primitive::Surface(_) => false,
                Primitive::MonochromeSprite(g) if g.transformation != TransformationMatrix::unit() => false,
                p => p.content_mask() == from || uncut_ahead(&p.content_mask().bounds, &from.bounds, &offset),
            },
            PaintOperation::Culled(bounds) => culled_ok(bounds),
            // A layer's bounds are cut by its clip too.
            PaintOperation::StartLayer(bounds) => uncut_ahead(bounds, &from.bounds, &offset),
            PaintOperation::StartGroup(..) | PaintOperation::EndGroup | PaintOperation::Backdrop(_) => false,
            _ => true,
        })
    }

    pub fn finish(&mut self) {
        self.backdrops.sort_by_key(|backdrop| backdrop.order);
        self.shadows.sort_by_key(|shadow| shadow.order);
        self.quads.sort_by_key(|quad| quad.order);
        self.drop_hidden_quads();
        self.paths.sort_by_key(|path| path.order);
        self.underlines.sort_by_key(|underline| underline.order);
        self.monochrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.polychrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.surfaces.sort_by_key(|surface| surface.order);
    }

    /// gpuijs patch: a quad under a later opaque quad covering all of it is never seen, and a
    /// page's nested full-size backgrounds (html, body, the app's root, its panels) each shaded
    /// every pixel. Not with groups or backdrops, which composite what lies under them.
    fn drop_hidden_quads(&mut self) {
        if !self.groups.is_empty() || !self.backdrops.is_empty() {
            return;
        }
        let visible = |q: &Quad| q.bounds.intersect(&q.content_mask.bounds);
        let opaque = |q: &Quad| {
            q.background.tag == crate::color::BackgroundTag::Solid
                && q.background.solid.is_opaque()
                && q.corner_radii == Corners::default()
                && (q.border_widths == Edges::default()
                    || (q.border_color.is_opaque() && q.border_style == BorderStyle::Solid))
        };
        // Small quads cover little: only ones the size of a panel are worth checking against.
        let covers: Vec<(DrawOrder, Bounds<ScaledPixels>)> = self
            .quads
            .iter()
            .filter(|q| opaque(q))
            .map(|q| (q.order, visible(q)))
            .filter(|(_, b)| b.size.width.0 * b.size.height.0 >= 65536.)
            .collect();
        if covers.is_empty() {
            return;
        }
        self.quads.retain(|q| {
            let b = visible(q);
            !covers.iter().any(|(order, c)| {
                *order > q.order
                    && c.origin.x <= b.origin.x
                    && c.origin.y <= b.origin.y
                    && c.right() >= b.right()
                    && c.bottom() >= b.bottom()
            })
        });
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub(crate) fn batches(&self) -> impl Iterator<Item = PrimitiveBatch<'_>> {
        BatchIterator {
            group_bounds: {
                // gpuijs patch: a backdrop is drawn between batches too.
                let mut b: Vec<DrawOrder> = self.groups.iter().flat_map(|g| [g.start, g.end]).collect();
                b.extend(self.backdrops.iter().map(|backdrop| backdrop.order));
                b.sort_unstable();
                b
            },
            shadows: &self.shadows,
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads: &self.quads,
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths: &self.paths,
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines: &self.underlines,
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites: &self.monochrome_sprites,
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            polychrome_sprites: &self.polychrome_sprites,
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces: &self.surfaces,
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    PolychromeSprite,
    Surface,
}

/// gpuijs patch: a group's draw orders and effect.
#[derive(Clone, Debug)]
struct Group {
    start: DrawOrder,
    /// `DrawOrder::MAX` while the group is open.
    end: DrawOrder,
    bounds: Bounds<ScaledPixels>,
    effect: GroupEffect,
}

/// gpuijs patch: the number of each kind of primitive at some point, see `Scene::marks`.
struct Marks {
    operations: usize,
    groups: usize,
    backdrops: usize,
    shadows: usize,
    quads: usize,
    paths: usize,
    underlines: usize,
    monochrome_sprites: usize,
    polychrome_sprites: usize,
    surfaces: usize,
}

/// gpuijs patch: how a group's offscreen pixels are composited onto what is below it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupEffect {
    /// Multiplies the whole group's alpha.
    pub opacity: f32,
    /// Where the group's pixels go, in window device pixels.
    pub transform: TransformationMatrix,
    /// CSS `filter`, its blur in device pixels, and the area it blurs.
    pub filter: Option<(crate::Filter, Bounds<ScaledPixels>)>,
}

/// gpuijs patch: an area whose backdrop is blurred: what was drawn there before `order` (within
/// the same group) is replaced by itself blurred, mixed in at `opacity`.
#[derive(Clone, Debug)]
pub(crate) struct Backdrop {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    /// The Gaussian's standard deviation, CSS `blur()`'s length.
    pub sigma: ScaledPixels,
    pub opacity: f32,
}

#[derive(Debug)]
pub(crate) enum PaintOperation {
    Primitive(Primitive),
    Backdrop(Backdrop),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    StartGroup(Bounds<ScaledPixels>, GroupEffect),
    EndGroup,
    /// gpuijs patch: a group that was dissolved into its primitives (`Scene::dissolve_group`):
    /// its start, with its bounds, and its end.
    Dissolved(Option<Bounds<ScaledPixels>>),
    /// gpuijs patch: a primitive its clip cut entirely, and so not drawn, with its bounds: where
    /// a moved replay must check what it might uncover (see `Scene::movable_extent`).
    Culled(Bounds<ScaledPixels>),
}

impl Primitive {
    /// gpuijs patch: its clip as what it cuts of it (see `Window::frame_digest`).
    pub(crate) fn clip_to_bounds(&mut self) {
        let bounds = *self.bounds();
        let cut = |m: &mut ContentMask<ScaledPixels>| m.bounds = m.bounds.intersect(&bounds);
        match self {
            Primitive::Shadow(s) => cut(&mut s.content_mask),
            Primitive::Quad(q) => cut(&mut q.content_mask),
            Primitive::Path(p) => {
                cut(&mut p.content_mask);
                p.vertices.iter_mut().for_each(|v| cut(&mut v.content_mask));
            }
            Primitive::Underline(u) => cut(&mut u.content_mask),
            Primitive::MonochromeSprite(g) => cut(&mut g.content_mask),
            Primitive::PolychromeSprite(i) => cut(&mut i.content_mask),
            Primitive::Surface(s) => cut(&mut s.content_mask),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
}

impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            // gpuijs patch: an inset shadow draws over its padding box, whatever its hole.
            Primitive::Shadow(shadow) if shadow.inset != 0 => &shadow.clip_bounds,
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    /// gpuijs patch: every group's start and end, sorted; no batch spans one.
    group_bounds: Vec<DrawOrder>,
    shadows: &'a [Shadow],
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads: &'a [Quad],
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths: &'a [Path<ScaledPixels>],
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines: &'a [Underline],
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites: &'a [MonochromeSprite],
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    polychrome_sprites: &'a [PolychromeSprite],
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces: &'a [PaintSurface],
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if let Some(order) = first.0 {
            // gpuijs patch: a batch never mixes a group's primitives with others.
            let next = self.group_bounds.partition_point(|&b| b <= order);
            let boundary = self.group_bounds.get(next).copied().unwrap_or(u32::MAX);
            let max = (second.0.unwrap_or(u32::MAX), second.1);
            (first.1, max.min((boundary, PrimitiveKind::Shadow)))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(
                    &self.shadows[shadows_start..shadows_end],
                ))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(&self.quads[quads_start..quads_end]))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(&self.paths[paths_start..paths_end]))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(
                    &self.underlines[underlines_start..underlines_end],
                ))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    sprites: &self.monochrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = self.polychrome_sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    sprites: &self.polychrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(
                    &self.surfaces[surfaces_start..surfaces_end],
                ))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveBatch<'a> {
    Shadows(&'a [Shadow]),
    Quads(&'a [Quad]),
    Paths(&'a [Path<ScaledPixels>]),
    Underlines(&'a [Underline]),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [MonochromeSprite],
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [PolychromeSprite],
    },
    Surfaces(&'a [PaintSurface]),
}

/// gpuijs patch: the draw order a batch starts at.
impl PrimitiveBatch<'_> {
    pub(crate) fn order(&self) -> DrawOrder {
        match self {
            PrimitiveBatch::Shadows(s) => s[0].order,
            PrimitiveBatch::Quads(q) => q[0].order,
            PrimitiveBatch::Paths(p) => p[0].order,
            PrimitiveBatch::Underlines(u) => u[0].order,
            PrimitiveBatch::MonochromeSprites { sprites, .. } => sprites[0].order,
            PrimitiveBatch::PolychromeSprites { sprites, .. } => sprites[0].order,
            PrimitiveBatch::Surfaces(s) => s[0].order,
        }
    }
}

#[derive(Default, Debug, Clone)]
#[repr(C)]
pub(crate) struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Clone)]
#[repr(C)]
pub(crate) struct Underline {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: u32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Clone)]
#[repr(C)]
pub(crate) struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    /// gpuijs patch: nonzero for an inset shadow, drawn inside `clip_bounds` (the padding box)
    /// wherever the blurred `bounds` (the hole) doesn't cover.
    pub inset: u32,
    pub clip_bounds: Bounds<ScaledPixels>,
    pub clip_radii: Corners<ScaledPixels>,
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
    /// gpuijs patch: a dotted border, dots as long as the border is wide.
    Dotted = 2,
    /// gpuijs patch: a double border: two lines, each a third of its width.
    Double = 3,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct MonochromeSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub grayscale: bool,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(target_os = "macos")]
    pub image_buffer: core_video::pixel_buffer::CVPixelBuffer,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PathId(pub(crate) usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    pub(crate) id: PathId,
    pub(crate) order: DrawOrder,
    pub(crate) bounds: Bounds<P>,
    pub(crate) content_mask: ContentMask<P>,
    pub(crate) vertices: Vec<PathVertex<P>>,
    pub(crate) color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices: self
                .vertices
                .iter()
                .map(|vertex| vertex.scale(factor))
                .collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
            content_mask: Default::default(),
        });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    pub(crate) fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub(crate) xy_position: Point<P>,
    pub(crate) st_position: Point<f32>,
    pub(crate) content_mask: ContentMask<P>,
}

impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            content_mask: self.content_mask.scale(factor),
        }
    }
}

/// gpuijs patch: whether `moved_mask` moves `mask`, a clip at most `from`, exactly by `offset`: it
/// is `from`, or `from` didn't cut it on the sides moving brings into view (an edge it touches
/// may have been cut there: what lay past it would stay hidden).
pub fn moved_clip_exact<P: Clone + Debug + Default + PartialEq + PartialOrd + std::ops::Add<Output = P> + std::ops::Sub<Output = P>>(
    mask: &ContentMask<P>,
    from: &ContentMask<P>,
    offset: &Point<P>,
) -> bool {
    mask == from || uncut_ahead(&mask.bounds, &from.bounds, offset)
}

/// gpuijs patch: whether `b`, cut to `f`, reaches none of the edges of `f` that moving by `offset`
/// uncovers what lies past: moving down, the top one.
fn uncut_ahead<P: Clone + Debug + Default + PartialEq + PartialOrd + std::ops::Add<Output = P> + std::ops::Sub<Output = P>>(
    b: &Bounds<P>,
    f: &Bounds<P>,
    offset: &Point<P>,
) -> bool {
    let zero = P::default();
    let side = |d: &P, (lo, flo): (P, P), (hi, fhi): (P, P)| if *d > zero { lo > flo } else if *d < zero { hi < fhi } else { true };
    side(&offset.x, (b.left(), f.left()), (b.right(), f.right())) && side(&offset.y, (b.top(), f.top()), (b.bottom(), f.bottom()))
}

/// gpuijs patch: the clip `mask` of something drawn inside the clip `from`, once moved by `offset`
/// to inside `to`: `to` where it was just `from`, else its own clips (inside `from`, which moved
/// along) cut to `to`.
pub fn moved_mask<P: Clone + Debug + Default + PartialEq + std::ops::Add<Output = P> + PartialOrd + std::ops::Sub<Output = P>>(
    mask: &ContentMask<P>,
    offset: Point<P>,
    from: &ContentMask<P>,
    to: &ContentMask<P>,
) -> ContentMask<P> {
    if mask == from {
        return to.clone();
    }
    let moved = Bounds { origin: mask.bounds.origin.clone() + offset, size: mask.bounds.size.clone() };
    ContentMask { bounds: moved.intersect(&to.bounds), corner_radii: mask.corner_radii.clone() }
}

#[cfg(test)]
mod movable_tests {
    use super::*;
    use crate::size;

    fn clip(x: f32, y: f32, w: f32, h: f32) -> ContentMask<ScaledPixels> {
        let bounds = Bounds::new(point(ScaledPixels(x), ScaledPixels(y)), size(ScaledPixels(w), ScaledPixels(h)));
        ContentMask { bounds, corner_radii: Corners::default() }
    }

    fn quad(bounds: ContentMask<ScaledPixels>, mask: ContentMask<ScaledPixels>) -> Quad {
        Quad { bounds: bounds.bounds, content_mask: mask, ..Default::default() }
    }

    #[test]
    fn a_box_taller_than_its_clip_moves_unless_it_uncovers_what_was_cut() {
        let scroller = clip(0., 100., 200., 300.);
        let mut scene = Scene::default();
        // A column cut by the scroller at both ends.
        let (down, up) = (point(ScaledPixels(0.), ScaledPixels(8.)), point(ScaledPixels(0.), ScaledPixels(-8.)));
        scene.insert_primitive(quad(clip(0., 0., 40., 1000.), scroller.clone()));
        assert!(scene.movable(0..1, &scroller, down, |_| true));
        // Inside it, a clip of its own the scroller cut at the top: moved down, it would show too
        // little; moved up, what was cut stays out of view.
        scene.insert_primitive(quad(clip(0., 90., 40., 20.), clip(0., 100., 40., 10.)));
        assert!(!scene.movable(0..2, &scroller, down, |_| true));
        assert!(scene.movable(0..2, &scroller, up, |_| true));
        // A clip of its own as wide as the scroller moves with it vertically.
        let mut scene = Scene::default();
        scene.insert_primitive(quad(clip(0., 150., 200., 20.), clip(0., 150., 200., 10.)));
        assert!(scene.movable(0..1, &scroller, down, |_| true));
        assert!(!scene.movable(0..1, &scroller, point(ScaledPixels(8.), ScaledPixels(0.)), |_| true));
        // Something cut entirely is left to `culled_ok`: it may come into view.
        scene.insert_primitive(quad(clip(0., 0., 40., 20.), scroller.clone()));
        assert!(matches!(scene.paint_operations[1], PaintOperation::Culled(_)));
        assert!(scene.movable(0..2, &scroller, down, |_| true));
        assert!(!scene.movable(0..2, &scroller, down, |_| false));
    }
}
