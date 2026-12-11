use crate::{
    AnyElement, AnyImageCache, App, Asset, AssetLogger, Bounds, Corners, DefiniteLength, Element, ElementId,
    Entity, GlobalElementId, Hitbox, Image, ImageCache, InspectorElementId, InteractiveElement,
    Interactivity, IntoElement, LayoutId, Length, ObjectFit, Pixels, Point, RenderImage, Resource,
    SMOOTH_SVG_SCALE_FACTOR, SharedString, SharedUri, Size, StyleRefinement, Styled, SvgSize, Task,
    Window, point, px, swap_rgba_pa_to_bgra,
};
use anyhow::{Context as _, Result};

use futures::{AsyncReadExt, Future};
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageBuffer, ImageError, ImageFormat, Rgba,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
};
use smallvec::SmallVec;
use std::{
    fs,
    io::{self, Cursor},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;
use util::ResultExt;

use super::{Stateful, StatefulInteractiveElement};

/// The delay before showing the loading state.
pub const LOADING_DELAY: Duration = Duration::from_millis(200);

/// A type alias to the resource loader that the `img()` element uses.
///
/// Note: that this is only for Resources, like URLs or file paths.
/// Custom loaders, or external images will not use this asset loader
pub type ImgResourceLoader = AssetLogger<ImageAssetLoader>;

/// A source of image content.
#[derive(Clone)]
pub enum ImageSource {
    /// The image content will be loaded from some resource location
    Resource(Resource),
    /// Cached image data
    Render(Arc<RenderImage>),
    /// Cached image data
    Image(Arc<Image>),
    /// A custom loading function to use
    Custom(Arc<dyn Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>>>),
}

fn is_uri(uri: &str) -> bool {
    http_client::Uri::from_str(uri).is_ok()
}

impl From<SharedUri> for ImageSource {
    fn from(value: SharedUri) -> Self {
        Self::Resource(Resource::Uri(value))
    }
}

impl<'a> From<&'a str> for ImageSource {
    fn from(s: &'a str) -> Self {
        if is_uri(s) {
            Self::Resource(Resource::Uri(s.to_string().into()))
        } else {
            Self::Resource(Resource::Embedded(s.to_string().into()))
        }
    }
}

impl From<String> for ImageSource {
    fn from(s: String) -> Self {
        if is_uri(&s) {
            Self::Resource(Resource::Uri(s.into()))
        } else {
            Self::Resource(Resource::Embedded(s.into()))
        }
    }
}

impl From<SharedString> for ImageSource {
    fn from(s: SharedString) -> Self {
        s.as_ref().into()
    }
}

impl From<&Path> for ImageSource {
    fn from(value: &Path) -> Self {
        Self::Resource(value.to_path_buf().into())
    }
}

impl From<Arc<Path>> for ImageSource {
    fn from(value: Arc<Path>) -> Self {
        Self::Resource(value.into())
    }
}

impl From<PathBuf> for ImageSource {
    fn from(value: PathBuf) -> Self {
        Self::Resource(value.into())
    }
}

impl From<Arc<RenderImage>> for ImageSource {
    fn from(value: Arc<RenderImage>) -> Self {
        Self::Render(value)
    }
}

impl From<Arc<Image>> for ImageSource {
    fn from(value: Arc<Image>) -> Self {
        Self::Image(value)
    }
}

impl<F> From<F> for ImageSource
where
    F: Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> + 'static,
{
    fn from(value: F) -> Self {
        Self::Custom(Arc::new(value))
    }
}

/// gpuijs patch: one axis of an explicitly sized CSS background image. `Fraction` is of the
/// element's background positioning area; `Auto` is the natural size, or the aspect-ratioed
/// other axis when exactly one axis is explicit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageObjectSize {
    /// No explicit size.
    Auto,
    /// An absolute CSS size.
    Px(Pixels),
    /// A percentage of the element box on this axis.
    Fraction(f32),
}

/// The style of an image element.
pub struct ImageStyle {
    grayscale: bool,
    object_fit: ObjectFit,
    /// gpuijs patch: CSS `object-position`, where the fitted image sits as fractions of the room
    /// left around it (0.5 centers it).
    object_position: Point<f32>,
    /// gpuijs patch: CSS `background-repeat` per axis — the image tiles instead of fitting.
    tile: [bool; 2],
    /// gpuijs patch: CSS `background-size` explicitly resolved against the element box.
    object_size: [ImageObjectSize; 2],
    loading: Option<Box<dyn Fn() -> AnyElement>>,
    fallback: Option<Box<dyn Fn() -> AnyElement>>,
}

impl Default for ImageStyle {
    fn default() -> Self {
        Self {
            grayscale: false,
            object_fit: ObjectFit::Contain,
            object_position: point(0.5, 0.5),
            tile: [false, false],
            object_size: [ImageObjectSize::Auto, ImageObjectSize::Auto],
            loading: None,
            fallback: None,
        }
    }
}

/// Style an image element.
pub trait StyledImage: Sized {
    /// Get a mutable [ImageStyle] from the element.
    fn image_style(&mut self) -> &mut ImageStyle;

    /// Set the image to be displayed in grayscale.
    fn grayscale(mut self, grayscale: bool) -> Self {
        self.image_style().grayscale = grayscale;
        self
    }

    /// Set the object fit for the image.
    fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        self.image_style().object_fit = object_fit;
        self
    }

    /// gpuijs patch: where the fitted image sits, as fractions of the room left around it.
    fn object_position(mut self, position: Point<f32>) -> Self {
        self.image_style().object_position = position;
        self
    }

    /// gpuijs patch: CSS `background-repeat` — tile the image per axis at its natural size
    /// instead of fitting it into the box once.
    fn tiled(mut self, tile: [bool; 2]) -> Self {
        self.image_style().tile = tile;
        self
    }

    /// gpuijs patch: CSS `background-size` for a background image layer.
    fn object_size(mut self, size: [ImageObjectSize; 2]) -> Self {
        self.image_style().object_size = size;
        self
    }

    /// Set the object fit for the image.
    fn with_fallback(mut self, fallback: impl Fn() -> AnyElement + 'static) -> Self {
        self.image_style().fallback = Some(Box::new(fallback));
        self
    }

    /// Set the object fit for the image.
    fn with_loading(mut self, loading: impl Fn() -> AnyElement + 'static) -> Self {
        self.image_style().loading = Some(Box::new(loading));
        self
    }
}

impl StyledImage for Img {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.style
    }
}

impl StyledImage for Stateful<Img> {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.element.style
    }
}

type ImagePrepaint = Box<dyn Fn(Bounds<Pixels>, LayoutId, &Window)>;

/// An image element.
pub struct Img {
    interactivity: Interactivity,
    source: ImageSource,
    style: ImageStyle,
    image_cache: Option<AnyImageCache>,
    prepaint_callback: Option<ImagePrepaint>,
}

/// Create a new image element.
#[track_caller]
pub fn img(source: impl Into<ImageSource>) -> Img {
    Img {
        interactivity: Interactivity::new(),
        source: source.into(),
        style: ImageStyle::default(),
        image_cache: None,
        prepaint_callback: None,
    }
}

impl Img {
    /// Observe the image's border box and layout node during prepaint, inside its transform.
    pub fn on_prepaint(mut self, callback: impl Fn(Bounds<Pixels>, LayoutId, &Window) + 'static) -> Self {
        self.prepaint_callback = Some(Box::new(callback));
        self
    }

    /// A list of all format extensions currently supported by this img element
    pub fn extensions() -> &'static [&'static str] {
        // This is the list in [image::ImageFormat::from_extension] + `svg`
        &[
            "avif", "jpg", "jpeg", "png", "gif", "webp", "tif", "tiff", "tga", "dds", "bmp", "ico",
            "hdr", "exr", "pbm", "pam", "ppm", "pgm", "ff", "farbfeld", "qoi", "svg",
        ]
    }

    /// Sets the image cache for the current node.
    ///
    /// If the `image_cache` is not explicitly provided, the function will determine the image cache by:
    ///
    /// 1. Checking if any ancestor node of the current node contains an `ImageCacheElement`, If such a node exists, the image cache specified by that ancestor will be used.
    /// 2. If no ancestor node contains an `ImageCacheElement`, the global image cache will be used as a fallback.
    ///
    /// This mechanism provides a flexible way to manage image caching, allowing precise control when needed,
    /// while ensuring a default behavior when no cache is explicitly specified.
    #[inline]
    pub fn image_cache<I: ImageCache>(self, image_cache: &Entity<I>) -> Self {
        Self {
            image_cache: Some(image_cache.clone().into()),
            ..self
        }
    }
}

impl Deref for Stateful<Img> {
    type Target = Img;

    fn deref(&self) -> &Self::Target {
        &self.element
    }
}

impl DerefMut for Stateful<Img> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.element
    }
}

/// The image state between frames
struct ImgState {
    frame_index: usize,
    last_frame_time: Option<Instant>,
    started_loading: Option<(Instant, Task<()>)>,
}

/// The image layout state between frames
pub struct ImgLayoutState {
    layout_id: LayoutId,
    frame_index: usize,
    replacement: Option<AnyElement>,
}

fn object_size(style: [ImageObjectSize; 2], bounds: Size<Pixels>, natural: Size<Pixels>) -> Option<Size<Pixels>> {
    if style == [ImageObjectSize::Auto, ImageObjectSize::Auto] {
        return None;
    }
    let axis = |s: ImageObjectSize, room: Pixels| match s {
        ImageObjectSize::Auto => None,
        ImageObjectSize::Px(v) => Some(v),
        ImageObjectSize::Fraction(f) => Some(room * f),
    };
    let mut width = axis(style[0], bounds.width);
    let mut height = axis(style[1], bounds.height);
    if width.is_none() && height.is_some() && natural.height > px(0.) {
        width = Some(height.unwrap() * (natural.width / natural.height));
    }
    if height.is_none() && width.is_some() && natural.width > px(0.) {
        height = Some(width.unwrap() * (natural.height / natural.width));
    }
    Some(Size {
        width: width.unwrap_or(natural.width),
        height: height.unwrap_or(natural.height),
    })
}

impl Element for Img {
    type RequestLayoutState = ImgLayoutState;
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.interactivity.source_location()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|state| {
                state.unwrap_or(ImgState {
                    frame_index: 0,
                    last_frame_time: None,
                    started_loading: None,
                })
            });

            let frame_index = state.as_ref().map(|state| state.frame_index).unwrap_or(0);
            let mut replacement = None;

            let layout_id = self.interactivity.request_layout(
                global_id,
                inspector_id,
                window,
                cx,
                |mut style, window, cx| {
                    let mut replacement_id = None;
                    let mut intrinsic_size = None;
                    let width_auto = style.size.width == Length::Auto;
                    let height_auto = style.size.height == Length::Auto;
                    // A fallback ratio must not transfer a max width into the height
                    // when both image dimensions are definite.
                    if style.aspect_ratio_from_image && !width_auto && !height_auto {
                        style.aspect_ratio = None;
                    }

                    match self.source.use_data(
                        self.image_cache
                            .clone()
                            .or_else(|| window.image_cache_stack.last().cloned()),
                        window,
                        cx,
                    ) {
                        Some(Ok(data)) => {
                            if let Some(state) = &mut state {
                                let frame_count = data.frame_count();
                                if frame_count > 1 {
                                    let current_time = Instant::now();
                                    if let Some(last_frame_time) = state.last_frame_time {
                                        let elapsed = current_time - last_frame_time;
                                        let frame_duration =
                                            Duration::from(data.delay(state.frame_index));

                                        if elapsed >= frame_duration {
                                            state.frame_index =
                                                (state.frame_index + 1) % frame_count;
                                            state.last_frame_time =
                                                Some(current_time - (elapsed - frame_duration));
                                        }
                                    } else {
                                        state.last_frame_time = Some(current_time);
                                    }
                                }
                                state.started_loading = None;
                            }

                            let image_size = data.render_size(frame_index);
                            intrinsic_size = Some(image_size);
                            let natural_ratio = image_size.width / image_size.height;
                            let ratio = if style.aspect_ratio_from_image {
                                natural_ratio
                            } else {
                                style.aspect_ratio.unwrap_or(natural_ratio)
                            };
                            if width_auto || height_auto {
                                style.aspect_ratio = Some(ratio);
                            }

                            if width_auto {
                                style.size.width = match style.size.height {
                                    Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                                        let height_px = abs_length.to_pixels(window.rem_size());
                                        Length::Definite((height_px * ratio).into())
                                    }
                                    // A percentage height resolves later; leaving width auto lets
                                    // the aspect ratio transfer it instead of leaking the natural
                                    // width into the parent's intrinsic size.
                                    _ if !height_auto => Length::Auto,
                                    _ => Length::Definite(image_size.width.into()),
                                };
                            }

                            if height_auto {
                                style.size.height = match style.size.width {
                                    Length::Definite(DefiniteLength::Absolute(abs_length))
                                        if width_auto =>
                                    {
                                        let width_px = abs_length.to_pixels(window.rem_size());
                                        Length::Definite((width_px / ratio).into())
                                    }
                                    // With `width: 100%; height: auto`, the natural height must
                                    // not become a definite size either: together with the aspect
                                    // ratio it would give the image its natural width during
                                    // intrinsic sizing and keep flexible containers from shrinking.
                                    _ if !width_auto => Length::Auto,
                                    _ => Length::Definite(image_size.height.into()),
                                };
                            }

                            if global_id.is_some() && data.frame_count() > 1 {
                                window.request_animation_frame();
                            }
                        }
                        Some(_err) => {
                            if let Some(fallback) = self.style.fallback.as_ref() {
                                let mut element = fallback();
                                replacement_id = Some(element.request_layout(window, cx));
                                replacement = Some(element);
                            }
                            if let Some(state) = &mut state {
                                state.started_loading = None;
                            }
                        }
                        None => {
                            if let Some(state) = &mut state {
                                if let Some((started_loading, _)) = state.started_loading {
                                    if started_loading.elapsed() > LOADING_DELAY
                                        && let Some(loading) = self.style.loading.as_ref()
                                    {
                                        let mut element = loading();
                                        replacement_id = Some(element.request_layout(window, cx));
                                        replacement = Some(element);
                                    }
                                } else {
                                    let current_view = window.current_view();
                                    let task = window.spawn(cx, async move |cx| {
                                        cx.background_executor().timer(LOADING_DELAY).await;
                                        cx.update(move |_, cx| {
                                            cx.notify(current_view);
                                        })
                                        .ok();
                                    });
                                    state.started_loading = Some((Instant::now(), task));
                                }
                            }
                        }
                    }

                    if let Some(replacement_id) = replacement_id {
                        window.request_layout(style, [replacement_id], cx)
                    } else if let Some(intrinsic_size) = intrinsic_size {
                        // Taffy only asks the measure callback when the style leaves a dimension
                        // indefinite. Supplying the natural size there gives percentage-sized
                        // images a real max-content flex basis without letting that percentage
                        // pin their min-content size.
                        window.request_measured_layout(style, move |_, _, _, _| intrinsic_size)
                    } else {
                        window.request_layout(style, [], cx)
                    }
                },
            );

            ((layout_id, ImgLayoutState { layout_id, frame_index, replacement }), state)
        })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(
            global_id,
            inspector_id,
            bounds,
            bounds.size,
            window,
            cx,
            |_, _, hitbox, window, cx| {
                if let Some(callback) = &self.prepaint_callback {
                    callback(bounds, request_layout.layout_id, window);
                }
                if let Some(replacement) = &mut request_layout.replacement {
                    replacement.prepaint(window, cx);
                }

                hitbox
            },
        )
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let source = self.source.clone();
        self.interactivity.paint(
            global_id,
            inspector_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |style, window, cx| {
                if let Some(Ok(data)) = source.use_data(
                    self.image_cache
                        .clone()
                        .or_else(|| window.image_cache_stack.last().cloned()),
                    window,
                    cx,
                ) {
                    // gpuijs patch: a tiled image covers the box with natural-size copies, the
                    // grid anchored where `object-position` puts the first tile (`background-position`
                    // does the same in CSS). Tiles clip square to the box; rounded corners clip
                    // only the un-tiled path (a shortcut — tiled backgrounds on rounded boxes
                    // keep square corners).
                    if self.style.tile != [false, false] {
                        // Natural size in the same units the fit path uses (device pixels as
                        // logical ones, as `ObjectFit::get_bounds` converts).
                        let natural = data
                            .size(layout_state.frame_index)
                            .map(|dimension| Pixels::from(u32::from(dimension)));
                        let tile_size = object_size(self.style.object_size, bounds.size, natural).unwrap_or(natural);
                        let at = self.style.object_position;
                        let anchor = point(
                            bounds.origin.x + (bounds.size.width - tile_size.width) * at.x,
                            bounds.origin.y + (bounds.size.height - tile_size.height) * at.y,
                        );
                        // Tiles repeat in both directions from the anchor; on a no-repeat axis
                        // there is just the anchor's own row or column.
                        let start = |anchor: Pixels, tile: Pixels, edge: Pixels, repeat: bool| {
                            if repeat && tile > px(0.) {
                                anchor - ((anchor - edge) / tile).ceil() * tile
                            } else {
                                anchor
                            }
                        };
                        let end = |anchor: Pixels, tile: Pixels, edge: Pixels, repeat: bool| {
                            if repeat { edge } else { anchor + tile }
                        };
                        let mut y = start(anchor.y, tile_size.height, bounds.origin.y, self.style.tile[1]);
                        let stop_y = end(anchor.y, tile_size.height, bounds.origin.y + bounds.size.height, self.style.tile[1]);
                        while y < stop_y {
                            let mut x = start(anchor.x, tile_size.width, bounds.origin.x, self.style.tile[0]);
                            let stop_x = end(anchor.x, tile_size.width, bounds.origin.x + bounds.size.width, self.style.tile[0]);
                            while x < stop_x {
                                let placed = Bounds { origin: point(x, y), size: tile_size };
                                let visible = placed.intersect(&bounds);
                                if visible.size.width > px(0.) && visible.size.height > px(0.) {
                                    window
                                        .paint_image_within(
                                            placed,
                                            visible,
                                            Corners::default(),
                                            data.clone(),
                                            layout_state.frame_index,
                                            self.style.grayscale,
                                        )
                                        .log_err();
                                }
                                if tile_size.width <= px(0.) {
                                    break;
                                }
                                x += tile_size.width;
                            }
                            if tile_size.height <= px(0.) {
                                break;
                            }
                            y += tile_size.height;
                        }
                        return;
                    }
                    // gpuijs patch: placed by `object_position`, and what falls outside the box
                    // (`cover`, `none`) cropped away, as CSS clips replaced content to its box.
                    let natural = data.size(layout_state.frame_index);
                    let natural_px = natural.map(|dimension| Pixels::from(u32::from(dimension)));
                    let fit = object_size(self.style.object_size, bounds.size, natural_px)
                        .map(|size| Bounds { origin: bounds.origin, size })
                        .unwrap_or_else(|| self.style.object_fit.get_bounds(bounds, natural));
                    let at = self.style.object_position;
                    let placed = Bounds {
                        origin: point(
                            bounds.origin.x + (bounds.size.width - fit.size.width) * at.x,
                            bounds.origin.y + (bounds.size.height - fit.size.height) * at.y,
                        ),
                        size: fit.size,
                    };
                    let visible = placed.intersect(&bounds);
                    let corner_radii = style
                        .corner_radii
                        .to_pixels(window.rem_size())
                        .clamp_radii_for_quad_size(visible.size);
                    window
                        .paint_image_within(
                            placed,
                            visible,
                            corner_radii,
                            data,
                            layout_state.frame_index,
                            self.style.grayscale,
                        )
                        .log_err();
                } else if let Some(replacement) = &mut layout_state.replacement {
                    replacement.paint(window, cx);
                }
            },
        )
    }
}

impl Styled for Img {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Img {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl IntoElement for Img {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl StatefulInteractiveElement for Img {}

impl ImageSource {
    pub(crate) fn use_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.use_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.use_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    pub(crate) fn get_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.get_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.get_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    /// Remove this image source from the asset system
    pub fn remove_asset(&self, cx: &mut App) {
        match self {
            ImageSource::Resource(resource) => {
                cx.remove_asset::<ImgResourceLoader>(resource);
            }
            ImageSource::Custom(_) | ImageSource::Render(_) => {}
            ImageSource::Image(data) => cx.remove_asset::<AssetLogger<ImageDecoder>>(data),
        }
    }
}

#[derive(Clone)]
enum ImageDecoder {}

impl Asset for ImageDecoder {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { source.to_image_data(renderer).map_err(Into::into) }
    }
}

/// An image loader for the GPUI asset system
#[derive(Clone)]
pub enum ImageAssetLoader {}

impl Asset for ImageAssetLoader {
    type Source = Resource;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let client = cx.http_client();
        // TODO: Can we make SVGs always rescale?
        // let scale_factor = cx.scale_factor();
        let svg_renderer = cx.svg_renderer();
        let asset_source = cx.asset_source().clone();
        async move {
            let bytes = match source.clone() {
                Resource::Path(uri) => fs::read(uri.as_ref())?,
                Resource::Uri(uri) => {
                    let mut response = client
                        .get(uri.as_ref(), ().into(), true)
                        .await
                        .with_context(|| format!("loading image asset from {uri:?}"))?;
                    let mut body = Vec::new();
                    response.body_mut().read_to_end(&mut body).await?;
                    if !response.status().is_success() {
                        let mut body = String::from_utf8_lossy(&body).into_owned();
                        let first_line = body.lines().next().unwrap_or("").trim_end();
                        body.truncate(first_line.len());
                        return Err(ImageCacheError::BadStatus {
                            uri,
                            status: response.status(),
                            body,
                        });
                    }
                    body
                }
                Resource::Embedded(path) => {
                    let data = asset_source.load(&path).ok().flatten();
                    if let Some(data) = data {
                        data.to_vec()
                    } else {
                        return Err(ImageCacheError::Asset(
                            format!("Embedded resource not found: {}", path).into(),
                        ));
                    }
                }
            };

            let data = if let Ok(format) = image::guess_format(&bytes) {
                let data = match format {
                    ImageFormat::Gif => {
                        let decoder = GifDecoder::new(Cursor::new(&bytes))?;
                        let mut frames = SmallVec::new();

                        for frame in decoder.into_frames() {
                            let mut frame = frame?;
                            // Convert from RGBA to BGRA.
                            for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                                pixel.swap(0, 2);
                            }
                            frames.push(frame);
                        }

                        frames
                    }
                    ImageFormat::WebP => {
                        let mut decoder = WebPDecoder::new(Cursor::new(&bytes))?;

                        if decoder.has_animation() {
                            let _ = decoder.set_background_color(Rgba([0, 0, 0, 0]));
                            let mut frames = SmallVec::new();

                            for frame in decoder.into_frames() {
                                let mut frame = frame?;
                                // Convert from RGBA to BGRA.
                                for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                                    pixel.swap(0, 2);
                                }
                                frames.push(frame);
                            }

                            frames
                        } else {
                            let mut data = DynamicImage::from_decoder(decoder)?.into_rgba8();

                            // Convert from RGBA to BGRA.
                            for pixel in data.chunks_exact_mut(4) {
                                pixel.swap(0, 2);
                            }

                            SmallVec::from_elem(Frame::new(data), 1)
                        }
                    }
                    _ => {
                        let mut data =
                            image::load_from_memory_with_format(&bytes, format)?.into_rgba8();

                        // Convert from RGBA to BGRA.
                        for pixel in data.chunks_exact_mut(4) {
                            pixel.swap(0, 2);
                        }

                        SmallVec::from_elem(Frame::new(data), 1)
                    }
                };

                RenderImage::new(data)
            } else {
                let pixmap =
                    // TODO: Can we make svgs always rescale?
                    svg_renderer.render_pixmap(&bytes, SvgSize::ScaleFactor(SMOOTH_SVG_SCALE_FACTOR))?;

                let mut buffer =
                    ImageBuffer::from_raw(pixmap.width(), pixmap.height(), pixmap.take()).unwrap();

                for pixel in buffer.chunks_exact_mut(4) {
                    swap_rgba_pa_to_bgra(pixel);
                }

                let mut image = RenderImage::new(SmallVec::from_elem(Frame::new(buffer), 1));
                image.scale_factor = SMOOTH_SVG_SCALE_FACTOR;
                image
            };

            Ok(Arc::new(data))
        }
    }
}

/// An error that can occur when interacting with the image cache.
#[derive(Debug, Error, Clone)]
pub enum ImageCacheError {
    /// Some other kind of error occurred
    #[error("error: {0}")]
    Other(#[from] Arc<anyhow::Error>),
    /// An error that occurred while reading the image from disk.
    #[error("IO error: {0}")]
    Io(Arc<std::io::Error>),
    /// An error that occurred while processing an image.
    #[error("unexpected http status for {uri}: {status}, body: {body}")]
    BadStatus {
        /// The URI of the image.
        uri: SharedUri,
        /// The HTTP status code.
        status: http_client::StatusCode,
        /// The HTTP response body.
        body: String,
    },
    /// An error that occurred while processing an asset.
    #[error("asset error: {0}")]
    Asset(SharedString),
    /// An error that occurred while processing an image.
    #[error("image error: {0}")]
    Image(Arc<ImageError>),
    /// An error that occurred while processing an SVG.
    #[error("svg error: {0}")]
    Usvg(Arc<usvg::Error>),
}

impl From<anyhow::Error> for ImageCacheError {
    fn from(value: anyhow::Error) -> Self {
        Self::Other(Arc::new(value))
    }
}

impl From<io::Error> for ImageCacheError {
    fn from(value: io::Error) -> Self {
        Self::Io(Arc::new(value))
    }
}

impl From<usvg::Error> for ImageCacheError {
    fn from(value: usvg::Error) -> Self {
        Self::Usvg(Arc::new(value))
    }
}

impl From<image::ImageError> for ImageCacheError {
    fn from(value: image::ImageError) -> Self {
        Self::Image(Arc::new(value))
    }
}
