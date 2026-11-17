use super::metal_atlas::MetalAtlas;
use crate::{
    AtlasTextureId, Background, Bounds, ContentMask, DevicePixels, GroupEffect, MonochromeSprite,
    PaintSurface, Path, Point, PolychromeSprite, PrimitiveBatch, Quad, ScaledPixels, Scene, Shadow,
    Size, Surface, TransformationMatrix, Underline, point, size,
};
use anyhow::{Context as _, Result};
use block::ConcreteBlock;
use cocoa::{
    base::{NO, YES},
    foundation::{NSSize, NSUInteger},
    quartzcore::AutoresizingMask,
};

use core_foundation::base::TCFType;
use core_video::{
    metal_texture::CVMetalTextureGetTexture, metal_texture_cache::CVMetalTextureCache,
    pixel_buffer::kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use foreign_types::{ForeignType, ForeignTypeRef};
use metal::{
    CAMetalLayer, CommandQueue, MTLPixelFormat, MTLResourceOptions, NSRange,
    RenderPassColorAttachmentDescriptorRef,
};
use objc::{self, msg_send, sel, sel_impl};
use parking_lot::Mutex;

use std::{cell::Cell, ffi::c_void, mem, ptr, sync::Arc};

// Exported to metal
pub(crate) type PointF = crate::Point<f32>;

#[cfg(not(feature = "runtime_shaders"))]
const SHADERS_METALLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders.metallib"));
#[cfg(feature = "runtime_shaders")]
const SHADERS_SOURCE_FILE: &str = include_str!(concat!(env!("OUT_DIR"), "/stitched_shaders.metal"));
// Use 4x MSAA, all devices support it.
// https://developer.apple.com/documentation/metal/mtldevice/1433355-supportstexturesamplecount
const PATH_SAMPLE_COUNT: u32 = 4;

pub type Context = Arc<Mutex<InstanceBufferPool>>;
pub type Renderer = MetalRenderer;

pub unsafe fn new_renderer(
    context: self::Context,
    _native_window: *mut c_void,
    _native_view: *mut c_void,
    _bounds: crate::Size<f32>,
    _transparent: bool,
) -> Renderer {
    MetalRenderer::new(context)
}

pub(crate) struct InstanceBufferPool {
    buffer_size: usize,
    buffers: Vec<metal::Buffer>,
}

impl Default for InstanceBufferPool {
    fn default() -> Self {
        Self {
            buffer_size: 2 * 1024 * 1024,
            buffers: Vec::new(),
        }
    }
}

pub(crate) struct InstanceBuffer {
    metal_buffer: metal::Buffer,
    size: usize,
}

impl InstanceBufferPool {
    pub(crate) fn reset(&mut self, buffer_size: usize) {
        self.buffer_size = buffer_size;
        self.buffers.clear();
    }

    pub(crate) fn acquire(&mut self, device: &metal::Device) -> InstanceBuffer {
        let buffer = self.buffers.pop().unwrap_or_else(|| {
            device.new_buffer(
                self.buffer_size as u64,
                MTLResourceOptions::StorageModeManaged,
            )
        });
        InstanceBuffer {
            metal_buffer: buffer,
            size: self.buffer_size,
        }
    }

    pub(crate) fn release(&mut self, buffer: InstanceBuffer) {
        if buffer.size == self.buffer_size {
            self.buffers.push(buffer.metal_buffer)
        }
    }
}

pub(crate) struct MetalRenderer {
    device: metal::Device,
    layer: metal::MetalLayer,
    presents_with_transaction: bool,
    command_queue: CommandQueue,
    paths_rasterization_pipeline_state: metal::RenderPipelineState,
    path_sprites_pipeline_state: metal::RenderPipelineState,
    /// gpuijs patch: composites an opacity group's offscreen pixels onto the drawable.
    group_sprites_pipeline_state: metal::RenderPipelineState,
    shadows_pipeline_state: metal::RenderPipelineState,
    quads_pipeline_state: metal::RenderPipelineState,
    /// gpuijs patch: quads replacing what is under them, to clear the area a frame draws.
    clear_pipeline_state: metal::RenderPipelineState,
    underlines_pipeline_state: metal::RenderPipelineState,
    monochrome_sprites_pipeline_state: metal::RenderPipelineState,
    polychrome_sprites_pipeline_state: metal::RenderPipelineState,
    surfaces_pipeline_state: metal::RenderPipelineState,
    unit_vertices: metal::Buffer,
    #[allow(clippy::arc_with_non_send_sync)]
    instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    sprite_atlas: Arc<MetalAtlas>,
    core_video_texture_cache: core_video::metal_texture_cache::CVMetalTextureCache,
    path_intermediate_texture: Option<metal::Texture>,
    path_intermediate_msaa_texture: Option<metal::Texture>,
    path_sample_count: u32,
    /// gpuijs patch: where groups draw before they are composited, one per nesting level.
    group_textures: Vec<metal::Texture>,
    /// gpuijs patch: `backdrop-filter: blur()` passes (see `draw_backdrop`).
    backdrop_downsample_pipeline_state: metal::RenderPipelineState,
    backdrop_blur_pipeline_state: metal::RenderPipelineState,
    backdrop_composite_pipeline_state: metal::RenderPipelineState,
    /// gpuijs patch: two half-viewport textures the blur passes ping-pong between.
    backdrop_textures: Vec<metal::Texture>,
    /// gpuijs patch: what the window shows, kept between frames: a frame draws only where it
    /// differs from the last (see `damage`), then is copied to the drawable.
    backing: Option<metal::Texture>,
    /// gpuijs patch: the last frame's primitives, for `damage`.
    last_frame: Option<Shapes>,
}

#[repr(C)]
pub struct PathRasterizationVertex {
    pub xy_position: Point<ScaledPixels>,
    pub st_position: Point<f32>,
    pub color: Background,
    pub bounds: Bounds<ScaledPixels>,
}

impl MetalRenderer {
    pub fn new(instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>) -> Self {
        // Prefer low‐power integrated GPUs on Intel Mac. On Apple
        // Silicon, there is only ever one GPU, so this is equivalent to
        // `metal::Device::system_default()`.
        let mut devices = metal::Device::all();
        devices.sort_by_key(|device| (device.is_removable(), device.is_low_power()));
        let Some(device) = devices.pop() else {
            log::error!("unable to access a compatible graphics device");
            std::process::exit(1);
        };

        let layer = metal::MetalLayer::new();
        layer.set_device(&device);
        layer.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
        layer.set_opaque(false);
        layer.set_maximum_drawable_count(3);
        // gpuijs patch: a present doesn't wait for the display's refresh. With display sync on,
        // a frame drawn every refresh (any running animation) keeps all three drawables in use, so
        // each present blocks the UI thread until the next refresh frees one (~10 ms of every
        // 16), input waits behind it, and a frame reaches the GPU a refresh after it was drawn.
        // Windowed, the window server still composites at the refresh, so nothing tears.
        layer.set_display_sync_enabled(false);
        unsafe {
            let _: () = msg_send![&*layer, setAllowsNextDrawableTimeout: NO];
            let _: () = msg_send![&*layer, setNeedsDisplayOnBoundsChange: YES];
            let _: () = msg_send![
                &*layer,
                setAutoresizingMask: AutoresizingMask::WIDTH_SIZABLE
                    | AutoresizingMask::HEIGHT_SIZABLE
            ];
        }
        #[cfg(feature = "runtime_shaders")]
        let library = device
            .new_library_with_source(&SHADERS_SOURCE_FILE, &metal::CompileOptions::new())
            .expect("error building metal library");
        #[cfg(not(feature = "runtime_shaders"))]
        let library = device
            .new_library_with_data(SHADERS_METALLIB)
            .expect("error building metal library");

        fn to_float2_bits(point: PointF) -> u64 {
            let mut output = point.y.to_bits() as u64;
            output <<= 32;
            output |= point.x.to_bits() as u64;
            output
        }

        let unit_vertices = [
            to_float2_bits(point(0., 0.)),
            to_float2_bits(point(1., 0.)),
            to_float2_bits(point(0., 1.)),
            to_float2_bits(point(0., 1.)),
            to_float2_bits(point(1., 0.)),
            to_float2_bits(point(1., 1.)),
        ];
        let unit_vertices = device.new_buffer_with_data(
            unit_vertices.as_ptr() as *const c_void,
            mem::size_of_val(&unit_vertices) as u64,
            MTLResourceOptions::StorageModeManaged,
        );

        let paths_rasterization_pipeline_state = build_path_rasterization_pipeline_state(
            &device,
            &library,
            "paths_rasterization",
            "path_rasterization_vertex",
            "path_rasterization_fragment",
            MTLPixelFormat::BGRA8Unorm,
            PATH_SAMPLE_COUNT,
        );
        let path_sprites_pipeline_state = build_path_sprite_pipeline_state(
            &device,
            &library,
            "path_sprites",
            "path_sprite_vertex",
            "path_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let group_sprites_pipeline_state = build_path_sprite_pipeline_state(
            &device,
            &library,
            "group_sprites",
            "group_sprite_vertex",
            "group_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let backdrop_pipeline_state = |label, fragment_fn_name, blend_color| {
            build_backdrop_pipeline_state(&device, &library, label, fragment_fn_name, blend_color)
        };
        let backdrop_downsample_pipeline_state =
            backdrop_pipeline_state("backdrop_downsample", "backdrop_downsample_fragment", false);
        let backdrop_blur_pipeline_state =
            backdrop_pipeline_state("backdrop_blur", "backdrop_blur_fragment", false);
        let backdrop_composite_pipeline_state =
            backdrop_pipeline_state("backdrop_composite", "backdrop_composite_fragment", true);
        let shadows_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "shadows",
            "shadow_vertex",
            "shadow_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let quads_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "quads",
            "quad_vertex",
            "quad_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let clear_pipeline_state = build_clear_pipeline_state(&device, &library);
        let underlines_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "underlines",
            "underline_vertex",
            "underline_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let monochrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "monochrome_sprites",
            "monochrome_sprite_vertex",
            "monochrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let polychrome_sprites_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "polychrome_sprites",
            "polychrome_sprite_vertex",
            "polychrome_sprite_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );
        let surfaces_pipeline_state = build_pipeline_state(
            &device,
            &library,
            "surfaces",
            "surface_vertex",
            "surface_fragment",
            MTLPixelFormat::BGRA8Unorm,
        );

        let command_queue = device.new_command_queue();
        let sprite_atlas = Arc::new(MetalAtlas::new(device.clone()));
        let core_video_texture_cache =
            CVMetalTextureCache::new(None, device.clone(), None).unwrap();

        Self {
            device,
            layer,
            presents_with_transaction: false,
            command_queue,
            paths_rasterization_pipeline_state,
            path_sprites_pipeline_state,
            group_sprites_pipeline_state,
            shadows_pipeline_state,
            quads_pipeline_state,
            clear_pipeline_state,
            underlines_pipeline_state,
            monochrome_sprites_pipeline_state,
            polychrome_sprites_pipeline_state,
            surfaces_pipeline_state,
            unit_vertices,
            instance_buffer_pool,
            sprite_atlas,
            core_video_texture_cache,
            path_intermediate_texture: None,
            path_intermediate_msaa_texture: None,
            path_sample_count: PATH_SAMPLE_COUNT,
            group_textures: Vec::new(),
            backdrop_downsample_pipeline_state,
            backdrop_blur_pipeline_state,
            backdrop_composite_pipeline_state,
            backdrop_textures: Vec::new(),
            backing: None,
            last_frame: None,
        }
    }

    pub fn layer(&self) -> &metal::MetalLayerRef {
        &self.layer
    }

    pub fn layer_ptr(&self) -> *mut CAMetalLayer {
        self.layer.as_ptr()
    }

    pub fn sprite_atlas(&self) -> &Arc<MetalAtlas> {
        &self.sprite_atlas
    }

    pub fn set_presents_with_transaction(&mut self, presents_with_transaction: bool) {
        self.presents_with_transaction = presents_with_transaction;
        self.layer
            .set_presents_with_transaction(presents_with_transaction);
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        let size = NSSize {
            width: size.width.0 as f64,
            height: size.height.0 as f64,
        };
        unsafe {
            let _: () = msg_send![
                self.layer(),
                setDrawableSize: size
            ];
        }
        let device_pixels_size = Size {
            width: DevicePixels(size.width as i32),
            height: DevicePixels(size.height as i32),
        };
        self.update_path_intermediate_textures(device_pixels_size);
    }

    fn update_path_intermediate_textures(&mut self, size: Size<DevicePixels>) {
        // We are uncertain when this happens, but sometimes size can be 0 here. Most likely before
        // the layout pass on window creation. Zero-sized texture creation causes SIGABRT.
        // https://github.com/zed-industries/zed/issues/36229
        if size.width.0 <= 0 || size.height.0 <= 0 {
            self.path_intermediate_texture = None;
            self.path_intermediate_msaa_texture = None;
            self.group_textures.clear();
            self.backdrop_textures.clear();
            return;
        }

        let texture_descriptor = metal::TextureDescriptor::new();
        texture_descriptor.set_width(size.width.0 as u64);
        texture_descriptor.set_height(size.height.0 as u64);
        texture_descriptor.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        texture_descriptor
            .set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
        self.path_intermediate_texture = Some(self.device.new_texture(&texture_descriptor));
        self.backing = Some(self.device.new_texture(&texture_descriptor));
        self.last_frame = None;
        self.group_textures = (0..MAX_GROUP_DEPTH)
            .map(|_| self.device.new_texture(&texture_descriptor))
            .collect();
        // gpuijs patch: the blur starts at half size; only the GPU touches these.
        let backdrop_descriptor = metal::TextureDescriptor::new();
        backdrop_descriptor.set_width((size.width.0 as u64).div_ceil(2));
        backdrop_descriptor.set_height((size.height.0 as u64).div_ceil(2));
        backdrop_descriptor.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        backdrop_descriptor
            .set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
        backdrop_descriptor.set_storage_mode(metal::MTLStorageMode::Private);
        self.backdrop_textures = (0..2)
            .map(|_| self.device.new_texture(&backdrop_descriptor))
            .collect();

        if self.path_sample_count > 1 {
            let mut msaa_descriptor = texture_descriptor;
            msaa_descriptor.set_texture_type(metal::MTLTextureType::D2Multisample);
            msaa_descriptor.set_storage_mode(metal::MTLStorageMode::Private);
            msaa_descriptor.set_sample_count(self.path_sample_count as _);
            self.path_intermediate_msaa_texture = Some(self.device.new_texture(&msaa_descriptor));
        } else {
            self.path_intermediate_msaa_texture = None;
        }
    }

    pub fn update_transparency(&self, _transparent: bool) {
        // todo(mac)?
    }

    pub fn destroy(&self) {
        // nothing to do
    }

    pub fn draw(&mut self, scene: &Scene) {
        let layer = self.layer.clone();
        let viewport_size = layer.drawable_size();
        let viewport_size: Size<DevicePixels> = size(
            (viewport_size.width.ceil() as i32).into(),
            (viewport_size.height.ceil() as i32).into(),
        );
        // gpuijs patch: frames are drawn into `backing`, then copied to the drawable.
        if layer.framebuffer_only() {
            layer.set_framebuffer_only(false);
        }
        let damage = self.damage(scene, viewport_size);
        // gpuijs patch: what the frame draws, with `GPUIJS_PROFILE` set.
        if crate::profile::enabled() {
            let area = |b: &Bounds<ScaledPixels>| b.size.width.0.max(0.) * b.size.height.0.max(0.);
            let screen = (viewport_size.width.0 * viewport_size.height.0) as f32;
            let overdraw: f32 = scene.quads.iter().map(|q| area(&q.bounds.intersect(&q.content_mask.bounds))).sum::<f32>() / screen;
            eprintln!("[gpuijs profile] quads cover {overdraw:.1}x the window");
            let drawn = damage.map_or(1., |d| (d.size.width.0 * d.size.height.0) as f32 / screen);
            eprintln!("[gpuijs profile] drawn: {:.0}% of the window", drawn * 100.);
            eprintln!(
                "[gpuijs profile] scene: {} quads, {} shadows, {} paths, {} underlines, {} mono sprites, {} poly sprites, {} surfaces, {} groups, {} backdrops",
                scene.quads.len(),
                scene.shadows.len(),
                scene.paths.len(),
                scene.underlines.len(),
                scene.monochrome_sprites.len(),
                scene.polychrome_sprites.len(),
                scene.surfaces.len(),
                scene.group_count(),
                scene.backdrops.len(),
            );
        }
        let drawable = if let Some(drawable) =
            crate::profile::time("drawable wait", || layer.next_drawable())
        {
            drawable
        } else {
            log::error!(
                "failed to retrieve next drawable, drawable size: {:?}",
                viewport_size
            );
            return;
        };

        loop {
            let mut instance_buffer = self.instance_buffer_pool.lock().acquire(&self.device);

            // gpuijs patch: numbered for `profile::frame_completed_at`.
            let frame = crate::profile::frame_submitted();
            let command_buffer = crate::profile::time("encode", || {
                let backing = self.backing.clone().context("no backing texture")?;
                self.draw_primitives(scene, &mut instance_buffer, &backing, Some(drawable), viewport_size, damage)
            });

            match command_buffer {
                Ok(command_buffer) => {
                    let instance_buffer_pool = self.instance_buffer_pool.clone();
                    let instance_buffer = Cell::new(Some(instance_buffer));
                    let block =
                        ConcreteBlock::new(move |command_buffer: &metal::CommandBufferRef| {
                            // gpuijs patch: the GPU's time on the frame, with `GPUIJS_PROFILE` set.
                            if crate::profile::enabled() {
                                let (start, end): (f64, f64) = unsafe {
                                    (
                                        msg_send![command_buffer, GPUStartTime],
                                        msg_send![command_buffer, GPUEndTime],
                                    )
                                };
                                crate::profile::gpu_frame(end - start);
                            }
                            crate::profile::frame_completed(frame);
                            if let Some(instance_buffer) = instance_buffer.take() {
                                instance_buffer_pool.lock().release(instance_buffer);
                            }
                        });
                    let block = block.copy();
                    command_buffer.add_completed_handler(&block);

                    if self.presents_with_transaction {
                        command_buffer.commit();
                        command_buffer.wait_until_scheduled();
                        drawable.present();
                    } else {
                        command_buffer.present_drawable(drawable);
                        command_buffer.commit();
                    }
                    if damage.is_some() && std::env::var_os("GPUIJS_CHECK_DAMAGE").is_some() {
                        self.check_damage(scene, viewport_size);
                    }
                    return;
                }
                Err(err) => {
                    log::error!(
                        "failed to render: {}. retrying with larger instance buffer size",
                        err
                    );
                    let mut instance_buffer_pool = self.instance_buffer_pool.lock();
                    let buffer_size = instance_buffer_pool.buffer_size;
                    if buffer_size >= 256 * 1024 * 1024 {
                        log::error!("instance buffer size grew too large: {}", buffer_size);
                        // gpuijs patch: `backing` wasn't drawn: the next frame draws it whole.
                        self.last_frame = None;
                        break;
                    }
                    instance_buffer_pool.reset(buffer_size * 2);
                    log::info!(
                        "increased instance buffer size to {}",
                        instance_buffer_pool.buffer_size
                    );
                }
            }
        }
    }

    fn draw_primitives(
        &mut self,
        scene: &Scene,
        instance_buffer: &mut InstanceBuffer,
        backing: &metal::TextureRef,
        drawable: Option<&metal::MetalDrawableRef>,
        viewport_size: Size<DevicePixels>,
        damage: Option<Bounds<DevicePixels>>,
    ) -> Result<metal::CommandBuffer> {
        let command_queue = self.command_queue.clone();
        let command_buffer = command_queue.new_command_buffer();
        let alpha = if self.layer.is_opaque() { 1. } else { 0. };
        let mut instance_offset = 0;

        let mut command_encoder = new_command_encoder(
            command_buffer,
            backing,
            viewport_size,
            |color_attachment| match damage {
                Some(_) => color_attachment.set_load_action(metal::MTLLoadAction::Load),
                None => {
                    color_attachment.set_load_action(metal::MTLLoadAction::Clear);
                    color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., alpha));
                }
            },
        );
        // gpuijs patch: only the damage is drawn, cleared first as `Clear` would; the rest keeps
        // the last frame's pixels.
        if let Some(d) = damage {
            command_encoder.set_scissor_rect(metal::MTLScissorRect {
                x: d.origin.x.0 as u64,
                y: d.origin.y.0 as u64,
                width: d.size.width.0 as u64,
                height: d.size.height.0 as u64,
            });
            let area = d.map(|p| ScaledPixels(p.0 as f32));
            let clear = Quad {
                bounds: area,
                content_mask: ContentMask { bounds: area, ..Default::default() },
                background: crate::black().opacity(alpha as f32).into(),
                ..Default::default()
            };
            if !self.draw_quads_with(&self.clear_pipeline_state, &[clear], instance_buffer, &mut instance_offset, viewport_size, command_encoder) {
                command_encoder.end_encoding();
                anyhow::bail!("scene too large");
            }
        }

        // gpuijs patch: a group's batches draw into the offscreen texture of its nesting level,
        // which is composited into the enclosing group's texture (or the drawable) with the
        // group's effect when the group's batches end. Groups nested deeper draw unaffected.
        let group_textures = self.group_textures.clone();
        let level = |depth: usize| -> &metal::TextureRef {
            match depth.checked_sub(1) {
                Some(d) => &group_textures[d],
                None => backing,
            }
        };
        let mut groups: Vec<(usize, GroupEffect)> = Vec::new();
        let mut target: &metal::TextureRef = backing;

        // gpuijs patch: backdrops are drawn between batches, in draw order: each blurs what
        // its group has drawn so far.
        enum Step<'a> {
            Backdrop(&'a crate::scene::Backdrop),
            Batch(PrimitiveBatch<'a>),
        }
        let mut backdrops = scene.backdrops.iter().peekable();
        let mut batches = scene.batches().peekable();
        loop {
            let step = match (backdrops.peek(), batches.peek()) {
                (Some(backdrop), Some(batch)) if backdrop.order <= batch.order() => {
                    Step::Backdrop(backdrops.next().unwrap_or_else(|| unreachable!()))
                }
                (_, Some(_)) => Step::Batch(batches.next().unwrap_or_else(|| unreachable!())),
                (Some(_), None) => {
                    Step::Backdrop(backdrops.next().unwrap_or_else(|| unreachable!()))
                }
                (None, None) => break,
            };
            let order = match &step {
                Step::Backdrop(backdrop) => backdrop.order,
                Step::Batch(batch) => batch.order(),
            };
            let mut next: Vec<(usize, GroupEffect)> = scene.groups_at(order).collect();
            next.truncate(group_textures.len());
            if next.iter().map(|g| g.0).ne(groups.iter().map(|g| g.0)) {
                command_encoder.end_encoding();
                let common = groups
                    .iter()
                    .zip(&next)
                    .take_while(|(a, b)| a.0 == b.0)
                    .count();
                while groups.len() > common {
                    let (_, effect) = groups.pop().unwrap_or_else(|| unreachable!());
                    let depth = groups.len();
                    self.composite_group(
                        effect,
                        level(depth + 1),
                        viewport_size,
                        command_buffer,
                        level(depth),
                    );
                }
                // Every level opened here starts out empty.
                let opened = next.len() > groups.len();
                for depth in groups.len() + 1..next.len() {
                    new_command_encoder(command_buffer, level(depth), viewport_size, clear)
                        .end_encoding();
                }
                groups = next;
                target = level(groups.len());
                command_encoder =
                    new_command_encoder(command_buffer, target, viewport_size, |attachment| {
                        match opened {
                            true => clear(attachment),
                            false => attachment.set_load_action(metal::MTLLoadAction::Load),
                        }
                    });
            }
            let batch = match step {
                Step::Batch(batch) => batch,
                Step::Backdrop(backdrop) => {
                    command_encoder.end_encoding();
                    self.draw_backdrop(backdrop, target, viewport_size, command_buffer);
                    command_encoder =
                        new_command_encoder(command_buffer, target, viewport_size, |attachment| {
                            attachment.set_load_action(metal::MTLLoadAction::Load);
                        });
                    continue;
                }
            };
            let ok = match batch {
                PrimitiveBatch::Shadows(shadows) => self.draw_shadows(
                    shadows,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
                PrimitiveBatch::Quads(quads) => self.draw_quads(
                    quads,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
                PrimitiveBatch::Paths(paths) => {
                    command_encoder.end_encoding();

                    let did_draw = self.draw_paths_to_intermediate(
                        paths,
                        instance_buffer,
                        &mut instance_offset,
                        viewport_size,
                        command_buffer,
                    );

                    command_encoder = new_command_encoder(
                        command_buffer,
                        target,
                        viewport_size,
                        |color_attachment| {
                            color_attachment.set_load_action(metal::MTLLoadAction::Load);
                        },
                    );

                    if did_draw {
                        self.draw_paths_from_intermediate(
                            paths,
                            instance_buffer,
                            &mut instance_offset,
                            viewport_size,
                            command_encoder,
                        )
                    } else {
                        false
                    }
                }
                PrimitiveBatch::Underlines(underlines) => self.draw_underlines(
                    underlines,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
                PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    sprites,
                } => self.draw_monochrome_sprites(
                    texture_id,
                    sprites,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
                PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    sprites,
                } => self.draw_polychrome_sprites(
                    texture_id,
                    sprites,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
                PrimitiveBatch::Surfaces(surfaces) => self.draw_surfaces(
                    surfaces,
                    instance_buffer,
                    &mut instance_offset,
                    viewport_size,
                    command_encoder,
                ),
            };
            if !ok {
                command_encoder.end_encoding();
                anyhow::bail!(
                    "scene too large: {} paths, {} shadows, {} quads, {} underlines, {} mono, {} poly, {} surfaces",
                    scene.paths.len(),
                    scene.shadows.len(),
                    scene.quads.len(),
                    scene.underlines.len(),
                    scene.monochrome_sprites.len(),
                    scene.polychrome_sprites.len(),
                    scene.surfaces.len(),
                );
            }
        }

        command_encoder.end_encoding();
        while let Some((_, effect)) = groups.pop() {
            let depth = groups.len();
            self.composite_group(
                effect,
                level(depth + 1),
                viewport_size,
                command_buffer,
                level(depth),
            );
        }

        if let Some(drawable) = drawable {
            let blit = command_buffer.new_blit_command_encoder();
            let origin = metal::MTLOrigin { x: 0, y: 0, z: 0 };
            blit.copy_from_texture(backing, 0, 0, origin, whole_size(viewport_size), drawable.texture(), 0, 0, origin);
            blit.end_encoding();
        }

        instance_buffer.metal_buffer.did_modify_range(NSRange {
            location: 0,
            length: instance_offset as NSUInteger,
        });
        Ok(command_buffer.to_owned())
    }

    /// gpuijs patch: CSS `backdrop-filter: blur()`: replaces `backdrop`'s area of `target` with
    /// itself blurred, mixed in at the backdrop's opacity. Its cost barely grows with the radius:
    /// the area is halved until a few texels of blur remain (each halving one bilinear tap per
    /// pixel), blurred there in two 1-D passes, and stretched back over the box.
    fn draw_backdrop(
        &self,
        backdrop: &crate::scene::Backdrop,
        target: &metal::TextureRef,
        viewport_size: Size<DevicePixels>,
        command_buffer: &metal::CommandBufferRef,
    ) {
        let [scratch_a, scratch_b] = self.backdrop_textures.as_slice() else {
            return;
        };
        let (width, height) = (viewport_size.width.0 as f32, viewport_size.height.0 as f32);
        let area = backdrop.bounds.intersect(&backdrop.content_mask.bounds);
        let (x0, y0) = (
            area.origin.x.0.floor().max(0.),
            area.origin.y.0.floor().max(0.),
        );
        let x1 = (area.origin.x.0 + area.size.width.0).ceil().min(width);
        let y1 = (area.origin.y.0 + area.size.height.0).ceil().min(height);
        let sigma = backdrop.sigma.0;
        if x1 <= x0 || y1 <= y0 || sigma <= 0. {
            return;
        }
        let levels = backdrop_levels(sigma);
        let scratch_size = [scratch_a.width() as f32, scratch_a.height() as f32];
        // A pass drawing `dst` (origin, size) of a `target_size` target from `src` of a source.
        let pass =
            |dst: [f32; 4], target_size, src: [f32; 4], src_texture_size, scale| BackdropPass {
                dst_origin: [dst[0], dst[1]],
                dst_size: [dst[2], dst[3]],
                target_size,
                src_origin: [src[0], src[1]],
                src_size: [src[2], src[3]],
                src_texture_size,
                scale: [scale, scale],
                ..BackdropPass::default()
            };
        let run = |pipeline: &metal::RenderPipelineStateRef,
                   pass: &BackdropPass,
                   source: &metal::TextureRef,
                   dest: &metal::TextureRef,
                   composite: bool| {
            let dest_size = size(
                DevicePixels(dest.width() as i32),
                DevicePixels(dest.height() as i32),
            );
            let encoder = new_command_encoder(command_buffer, dest, dest_size, |attachment| {
                attachment.set_load_action(match composite {
                    true => metal::MTLLoadAction::Load,
                    // Passes read only the rectangles they wrote.
                    false => metal::MTLLoadAction::DontCare,
                });
            });
            encoder.set_render_pipeline_state(pipeline);
            encoder.set_vertex_buffer(0, Some(&self.unit_vertices), 0);
            let bytes = mem::size_of::<BackdropPass>() as u64;
            let pass = pass as *const BackdropPass as *const c_void;
            encoder.set_vertex_bytes(1, bytes, pass);
            encoder.set_fragment_bytes(1, bytes, pass);
            encoder.set_fragment_texture(0, Some(source));
            if composite {
                let opacity = backdrop.opacity;
                encoder.set_blend_color(opacity, opacity, opacity, opacity);
            }
            encoder.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 6);
            encoder.end_encoding();
        };

        // Halve the area `levels` times, ping-ponging between the scratch textures.
        let scratch: [&metal::TextureRef; 2] = [scratch_a, scratch_b];
        let mut source: &metal::TextureRef = target;
        let mut src = [x0, y0, x1 - x0, y1 - y0];
        let mut src_texture_size = [width, height];
        for level in 0..levels {
            let dest = scratch[level % 2];
            let dst = [0., 0., (src[2] / 2.).ceil(), (src[3] / 2.).ceil()];
            let p = pass(dst, scratch_size, src, src_texture_size, 2.);
            run(
                &self.backdrop_downsample_pipeline_state,
                &p,
                source,
                dest,
                false,
            );
            source = dest;
            src = dst;
            src_texture_size = scratch_size;
        }
        // The rest of the blur, along x into the other texture and along y back.
        let (low, other) = (scratch[(levels - 1) % 2], scratch[levels % 2]);
        let mut p = pass(src, scratch_size, src, scratch_size, 1.);
        p.sigma = backdrop_sigma(sigma, levels);
        p.direction = [1., 0.];
        run(&self.backdrop_blur_pipeline_state, &p, low, other, false);
        p.direction = [0., 1.];
        run(&self.backdrop_blur_pipeline_state, &p, other, low, false);

        // Back over the box at full size, inside its corners: the area's top-left pixel corner
        // is the first low texel's.
        let factor = (1usize << levels) as f32;
        let mut p = pass(
            [x0, y0, x1 - x0, y1 - y0],
            [width, height],
            src,
            scratch_size,
            1. / factor,
        );
        p.bounds_origin = [backdrop.bounds.origin.x.0, backdrop.bounds.origin.y.0];
        p.bounds_size = [backdrop.bounds.size.width.0, backdrop.bounds.size.height.0];
        let r = &backdrop.corner_radii;
        p.radii_top = [r.top_left.0, r.top_right.0];
        p.radii_bottom = [r.bottom_right.0, r.bottom_left.0];
        run(
            &self.backdrop_composite_pipeline_state,
            &p,
            low,
            target,
            true,
        );
    }

    /// gpuijs patch: blends a finished group's `pixels` onto `target` at its opacity, through its
    /// transform.
    fn composite_group(
        &self,
        effect: GroupEffect,
        pixels: &metal::TextureRef,
        viewport_size: Size<DevicePixels>,
        command_buffer: &metal::CommandBufferRef,
        target: &metal::TextureRef,
    ) {
        let (filter, area) = effect.filter.unwrap_or((crate::Filter::IDENTITY, Bounds::default()));
        // CSS `filter: blur()`: the group's pixels around the box blurred in place, as a backdrop
        // under its box is.
        if filter.blur > crate::Pixels::ZERO {
            let viewport = Bounds::new(
                Point::default(),
                viewport_size.map(|d| ScaledPixels(d.0 as f32)),
            );
            let blur = crate::scene::Backdrop {
                order: 0,
                bounds: area,
                content_mask: ContentMask { bounds: viewport, ..Default::default() },
                corner_radii: crate::Corners::default(),
                sigma: ScaledPixels(filter.blur.0),
                opacity: 1.,
            };
            self.draw_backdrop(&blur, pixels, viewport_size, command_buffer);
        }
        let [r, g, b, a] = filter.matrix;
        let composite = GroupComposite {
            rows: [r, g, b, a].map(|row| [row[0], row[1], row[2], row[3]]),
            offset: [r[4], g[4], b[4], a[4]],
            opacity: effect.opacity,
            pad: [0.; 3],
        };
        let command_encoder =
            new_command_encoder(command_buffer, target, viewport_size, |attachment| {
                attachment.set_load_action(metal::MTLLoadAction::Load);
            });
        command_encoder.set_render_pipeline_state(&self.group_sprites_pipeline_state);
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::Sprites as u64,
            mem::size_of_val(&effect.transform) as u64,
            &effect.transform as *const TransformationMatrix as *const _,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_fragment_texture(SpriteInputIndex::AtlasTexture as u64, Some(pixels));
        command_encoder.set_fragment_bytes(
            SpriteInputIndex::AtlasTextureSize as u64,
            mem::size_of::<GroupComposite>() as u64,
            &composite as *const GroupComposite as *const _,
        );
        command_encoder.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 6);
        command_encoder.end_encoding();
    }

    fn draw_paths_to_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_buffer: &metal::CommandBufferRef,
    ) -> bool {
        if paths.is_empty() {
            return true;
        }
        let Some(intermediate_texture) = &self.path_intermediate_texture else {
            return false;
        };

        let render_pass_descriptor = metal::RenderPassDescriptor::new();
        let color_attachment = render_pass_descriptor
            .color_attachments()
            .object_at(0)
            .unwrap();
        color_attachment.set_load_action(metal::MTLLoadAction::Clear);
        color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));

        if let Some(msaa_texture) = &self.path_intermediate_msaa_texture {
            color_attachment.set_texture(Some(msaa_texture));
            color_attachment.set_resolve_texture(Some(intermediate_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::MultisampleResolve);
        } else {
            color_attachment.set_texture(Some(intermediate_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::Store);
        }

        let command_encoder = command_buffer.new_render_command_encoder(render_pass_descriptor);
        command_encoder.set_render_pipeline_state(&self.paths_rasterization_pipeline_state);

        align_offset(instance_offset);
        let mut vertices = Vec::new();
        for path in paths {
            vertices.extend(path.vertices.iter().map(|v| PathRasterizationVertex {
                xy_position: v.xy_position,
                st_position: v.st_position,
                color: path.color,
                bounds: path.bounds.intersect(&path.content_mask.bounds),
            }));
        }
        let vertices_bytes_len = mem::size_of_val(vertices.as_slice());
        let next_offset = *instance_offset + vertices_bytes_len;
        if next_offset > instance_buffer.size {
            command_encoder.end_encoding();
            return false;
        }
        command_encoder.set_vertex_buffer(
            PathRasterizationInputIndex::Vertices as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_vertex_bytes(
            PathRasterizationInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_fragment_buffer(
            PathRasterizationInputIndex::Vertices as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                vertices.as_ptr() as *const u8,
                buffer_contents,
                vertices_bytes_len,
            );
        }
        command_encoder.draw_primitives(
            metal::MTLPrimitiveType::Triangle,
            0,
            vertices.len() as u64,
        );
        *instance_offset = next_offset;

        command_encoder.end_encoding();
        true
    }

    fn draw_shadows(
        &self,
        shadows: &[Shadow],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if shadows.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        command_encoder.set_render_pipeline_state(&self.shadows_pipeline_state);
        command_encoder.set_vertex_buffer(
            ShadowInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_buffer(
            ShadowInputIndex::Shadows as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_fragment_buffer(
            ShadowInputIndex::Shadows as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );

        command_encoder.set_vertex_bytes(
            ShadowInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );

        let shadow_bytes_len = mem::size_of_val(shadows);
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };

        let next_offset = *instance_offset + shadow_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        unsafe {
            ptr::copy_nonoverlapping(
                shadows.as_ptr() as *const u8,
                buffer_contents,
                shadow_bytes_len,
            );
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            shadows.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_quads(
        &self,
        quads: &[Quad],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        self.draw_quads_with(&self.quads_pipeline_state, quads, instance_buffer, instance_offset, viewport_size, command_encoder)
    }

    fn draw_quads_with(
        &self,
        pipeline: &metal::RenderPipelineStateRef,
        quads: &[Quad],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if quads.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        command_encoder.set_render_pipeline_state(pipeline);
        command_encoder.set_vertex_buffer(
            QuadInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_buffer(
            QuadInputIndex::Quads as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_fragment_buffer(
            QuadInputIndex::Quads as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );

        command_encoder.set_vertex_bytes(
            QuadInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );

        let quad_bytes_len = mem::size_of_val(quads);
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };

        let next_offset = *instance_offset + quad_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        unsafe {
            ptr::copy_nonoverlapping(quads.as_ptr() as *const u8, buffer_contents, quad_bytes_len);
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            quads.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_paths_from_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        let Some(first_path) = paths.first() else {
            return true;
        };

        let Some(ref intermediate_texture) = self.path_intermediate_texture else {
            return false;
        };

        command_encoder.set_render_pipeline_state(&self.path_sprites_pipeline_state);
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );

        command_encoder.set_fragment_texture(
            SpriteInputIndex::AtlasTexture as u64,
            Some(intermediate_texture),
        );

        // When copying paths from the intermediate texture to the drawable,
        // each pixel must only be copied once, in case of transparent paths.
        //
        // If all paths have the same draw order, then their bounds are all
        // disjoint, so we can copy each path's bounds individually. If this
        // batch combines different draw orders, we perform a single copy
        // for a minimal spanning rect.
        let sprites;
        if paths.last().unwrap().order == first_path.order {
            sprites = paths
                .iter()
                .map(|path| PathSprite {
                    bounds: path.clipped_bounds(),
                })
                .collect();
        } else {
            let mut bounds = first_path.clipped_bounds();
            for path in paths.iter().skip(1) {
                bounds = bounds.union(&path.clipped_bounds());
            }
            sprites = vec![PathSprite { bounds }];
        }

        align_offset(instance_offset);
        let sprite_bytes_len = mem::size_of_val(sprites.as_slice());
        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Sprites as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                sprites.as_ptr() as *const u8,
                buffer_contents,
                sprite_bytes_len,
            );
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            sprites.len() as u64,
        );
        *instance_offset = next_offset;

        true
    }

    fn draw_underlines(
        &self,
        underlines: &[Underline],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if underlines.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        command_encoder.set_render_pipeline_state(&self.underlines_pipeline_state);
        command_encoder.set_vertex_buffer(
            UnderlineInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_buffer(
            UnderlineInputIndex::Underlines as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_fragment_buffer(
            UnderlineInputIndex::Underlines as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );

        command_encoder.set_vertex_bytes(
            UnderlineInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );

        let underline_bytes_len = mem::size_of_val(underlines);
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };

        let next_offset = *instance_offset + underline_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        unsafe {
            ptr::copy_nonoverlapping(
                underlines.as_ptr() as *const u8,
                buffer_contents,
                underline_bytes_len,
            );
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            underlines.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_monochrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: &[MonochromeSprite],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if sprites.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let sprite_bytes_len = mem::size_of_val(sprites);
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };

        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let texture = self.sprite_atlas.metal_texture(texture_id);
        let texture_size = size(
            DevicePixels(texture.width() as i32),
            DevicePixels(texture.height() as i32),
        );
        command_encoder.set_render_pipeline_state(&self.monochrome_sprites_pipeline_state);
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Sprites as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::AtlasTextureSize as u64,
            mem::size_of_val(&texture_size) as u64,
            &texture_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_fragment_buffer(
            SpriteInputIndex::Sprites as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_fragment_texture(SpriteInputIndex::AtlasTexture as u64, Some(&texture));

        unsafe {
            ptr::copy_nonoverlapping(
                sprites.as_ptr() as *const u8,
                buffer_contents,
                sprite_bytes_len,
            );
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            sprites.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_polychrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: &[PolychromeSprite],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if sprites.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let texture = self.sprite_atlas.metal_texture(texture_id);
        let texture_size = size(
            DevicePixels(texture.width() as i32),
            DevicePixels(texture.height() as i32),
        );
        command_encoder.set_render_pipeline_state(&self.polychrome_sprites_pipeline_state);
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_buffer(
            SpriteInputIndex::Sprites as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_vertex_bytes(
            SpriteInputIndex::AtlasTextureSize as u64,
            mem::size_of_val(&texture_size) as u64,
            &texture_size as *const Size<DevicePixels> as *const _,
        );
        command_encoder.set_fragment_buffer(
            SpriteInputIndex::Sprites as u64,
            Some(&instance_buffer.metal_buffer),
            *instance_offset as u64,
        );
        command_encoder.set_fragment_texture(SpriteInputIndex::AtlasTexture as u64, Some(&texture));

        let sprite_bytes_len = mem::size_of_val(sprites);
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };

        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        unsafe {
            ptr::copy_nonoverlapping(
                sprites.as_ptr() as *const u8,
                buffer_contents,
                sprite_bytes_len,
            );
        }

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::Triangle,
            0,
            6,
            sprites.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_surfaces(
        &mut self,
        surfaces: &[PaintSurface],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        viewport_size: Size<DevicePixels>,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        command_encoder.set_render_pipeline_state(&self.surfaces_pipeline_state);
        command_encoder.set_vertex_buffer(
            SurfaceInputIndex::Vertices as u64,
            Some(&self.unit_vertices),
            0,
        );
        command_encoder.set_vertex_bytes(
            SurfaceInputIndex::ViewportSize as u64,
            mem::size_of_val(&viewport_size) as u64,
            &viewport_size as *const Size<DevicePixels> as *const _,
        );

        for surface in surfaces {
            let texture_size = size(
                DevicePixels::from(surface.image_buffer.get_width() as i32),
                DevicePixels::from(surface.image_buffer.get_height() as i32),
            );

            assert_eq!(
                surface.image_buffer.get_pixel_format(),
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            );

            let y_texture = self
                .core_video_texture_cache
                .create_texture_from_image(
                    surface.image_buffer.as_concrete_TypeRef(),
                    None,
                    MTLPixelFormat::R8Unorm,
                    surface.image_buffer.get_width_of_plane(0),
                    surface.image_buffer.get_height_of_plane(0),
                    0,
                )
                .unwrap();
            let cb_cr_texture = self
                .core_video_texture_cache
                .create_texture_from_image(
                    surface.image_buffer.as_concrete_TypeRef(),
                    None,
                    MTLPixelFormat::RG8Unorm,
                    surface.image_buffer.get_width_of_plane(1),
                    surface.image_buffer.get_height_of_plane(1),
                    1,
                )
                .unwrap();

            align_offset(instance_offset);
            let next_offset = *instance_offset + mem::size_of::<Surface>();
            if next_offset > instance_buffer.size {
                return false;
            }

            command_encoder.set_vertex_buffer(
                SurfaceInputIndex::Surfaces as u64,
                Some(&instance_buffer.metal_buffer),
                *instance_offset as u64,
            );
            command_encoder.set_vertex_bytes(
                SurfaceInputIndex::TextureSize as u64,
                mem::size_of_val(&texture_size) as u64,
                &texture_size as *const Size<DevicePixels> as *const _,
            );
            // let y_texture = y_texture.get_texture().unwrap().
            command_encoder.set_fragment_texture(SurfaceInputIndex::YTexture as u64, unsafe {
                let texture = CVMetalTextureGetTexture(y_texture.as_concrete_TypeRef());
                Some(metal::TextureRef::from_ptr(texture as *mut _))
            });
            command_encoder.set_fragment_texture(SurfaceInputIndex::CbCrTexture as u64, unsafe {
                let texture = CVMetalTextureGetTexture(cb_cr_texture.as_concrete_TypeRef());
                Some(metal::TextureRef::from_ptr(texture as *mut _))
            });

            unsafe {
                let buffer_contents = (instance_buffer.metal_buffer.contents() as *mut u8)
                    .add(*instance_offset)
                    as *mut SurfaceBounds;
                ptr::write(
                    buffer_contents,
                    SurfaceBounds {
                        bounds: surface.bounds,
                        content_mask: surface.content_mask.clone(),
                    },
                );
            }

            command_encoder.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 6);
            *instance_offset = next_offset;
        }
        true
    }
}

/// gpuijs patch: how a group's pixels are recolored and faded onto what is below it;
/// `GroupComposite` in shaders.metal.
#[repr(C)]
struct GroupComposite {
    /// Each output channel from the unpremultiplied input's r, g, b, a, then `offset` added.
    rows: [[f32; 4]; 4],
    offset: [f32; 4],
    opacity: f32,
    pad: [f32; 3],
}

/// gpuijs patch: one `backdrop-filter: blur()` pass's parameters; `BackdropPass` in shaders.metal.
#[repr(C)]
#[derive(Default)]
struct BackdropPass {
    dst_origin: [f32; 2],
    dst_size: [f32; 2],
    target_size: [f32; 2],
    src_origin: [f32; 2],
    src_size: [f32; 2],
    src_texture_size: [f32; 2],
    scale: [f32; 2],
    direction: [f32; 2],
    bounds_origin: [f32; 2],
    bounds_size: [f32; 2],
    radii_top: [f32; 2],
    radii_bottom: [f32; 2],
    sigma: f32,
    padding: f32,
}

/// gpuijs patch: how many times a blur of standard deviation `sigma` (device pixels) halves its
/// area first: until about 3 texels of blur are left, enough for a smooth Gaussian. At least
/// once (the scratch textures are half size), at most 6 times.
fn backdrop_levels(sigma: f32) -> usize {
    (sigma / 3.).log2().floor().clamp(1., 6.) as usize
}

/// gpuijs patch: the blur left to do after `levels` halvings, in texels of that size. The 2x2
/// averages together are a box `n = 2^levels` pixels wide, whose variance (n² - 1) / 12 comes
/// off the total.
fn backdrop_sigma(sigma: f32, levels: usize) -> f32 {
    let n = (1usize << levels) as f32;
    ((sigma * sigma - (n * n - 1.) / 12.).max(0.) / (n * n))
        .sqrt()
        .max(0.5)
}

/// gpuijs patch: how deeply groups nest before inner ones draw without their effects.
const MAX_GROUP_DEPTH: usize = 3;

/// gpuijs patch: a group's texture starts out transparent.
fn clear(attachment: &RenderPassColorAttachmentDescriptorRef) {
    attachment.set_load_action(metal::MTLLoadAction::Clear);
    attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));
}

fn new_command_encoder<'a>(
    command_buffer: &'a metal::CommandBufferRef,
    target: &'a metal::TextureRef,
    viewport_size: Size<DevicePixels>,
    configure_color_attachment: impl Fn(&RenderPassColorAttachmentDescriptorRef),
) -> &'a metal::RenderCommandEncoderRef {
    let render_pass_descriptor = metal::RenderPassDescriptor::new();
    let color_attachment = render_pass_descriptor
        .color_attachments()
        .object_at(0)
        .unwrap();
    color_attachment.set_texture(Some(target));
    color_attachment.set_store_action(metal::MTLStoreAction::Store);
    configure_color_attachment(color_attachment);

    let command_encoder = command_buffer.new_render_command_encoder(render_pass_descriptor);
    command_encoder.set_viewport(metal::MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: i32::from(viewport_size.width) as f64,
        height: i32::from(viewport_size.height) as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    command_encoder
}

fn build_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(vertex_fn_name, None)
        .expect("error locating vertex function");
    let fragment_fn = library
        .get_function(fragment_fn_name, None)
        .expect("error locating fragment function");

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::SourceAlpha);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    // gpuijs patch: alpha composites "over" (was additive), so an opacity group's offscreen
    // alpha is its coverage; an opaque drawable stays opaque either way.
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

/// gpuijs patch: quads written over what is there, alpha too (see `clear_pipeline_state`).
fn build_clear_pipeline_state(device: &metal::DeviceRef, library: &metal::LibraryRef) -> metal::RenderPipelineState {
    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label("clear");
    let vertex_fn = library.get_function("quad_vertex", None).expect("error locating vertex function");
    let fragment_fn = library.get_function("quad_fragment", None).expect("error locating fragment function");
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
    color_attachment.set_blending_enabled(false);
    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

/// gpuijs patch: a `backdrop-filter` pass. Passes write their pixels as they are; the composite
/// mixes them in by the blend color (the backdrop's opacity).
fn build_backdrop_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    label: &str,
    fragment_fn_name: &str,
    blend_color: bool,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function("backdrop_vertex", None)
        .expect("error locating vertex function");
    let fragment_fn = library
        .get_function(fragment_fn_name, None)
        .expect("error locating fragment function");
    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
    color_attachment.set_blending_enabled(blend_color);
    if blend_color {
        color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
        color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
        color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::BlendColor);
        color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::BlendAlpha);
        color_attachment
            .set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusBlendColor);
        color_attachment
            .set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusBlendAlpha);
    }
    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

fn build_path_sprite_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(vertex_fn_name, None)
        .expect("error locating vertex function");
    let fragment_fn = library
        .get_function(fragment_fn_name, None)
        .expect("error locating fragment function");

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    // gpuijs patch: alpha composites "over" (was additive), so an opacity group's offscreen
    // alpha is its coverage; an opaque drawable stays opaque either way.
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

fn build_path_rasterization_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    label: &str,
    vertex_fn_name: &str,
    fragment_fn_name: &str,
    pixel_format: metal::MTLPixelFormat,
    path_sample_count: u32,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(vertex_fn_name, None)
        .expect("error locating vertex function");
    let fragment_fn = library
        .get_function(fragment_fn_name, None)
        .expect("error locating fragment function");

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    if path_sample_count > 1 {
        descriptor.set_raster_sample_count(path_sample_count as _);
        descriptor.set_alpha_to_coverage_enabled(false);
    }
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

// Align to multiples of 256 make Metal happy.
fn align_offset(offset: &mut usize) {
    *offset = (*offset).div_ceil(256) * 256;
}

#[repr(C)]
enum ShadowInputIndex {
    Vertices = 0,
    Shadows = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum QuadInputIndex {
    Vertices = 0,
    Quads = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum UnderlineInputIndex {
    Vertices = 0,
    Underlines = 1,
    ViewportSize = 2,
}

#[repr(C)]
enum SpriteInputIndex {
    Vertices = 0,
    Sprites = 1,
    ViewportSize = 2,
    AtlasTextureSize = 3,
    AtlasTexture = 4,
}

#[repr(C)]
enum SurfaceInputIndex {
    Vertices = 0,
    Surfaces = 1,
    ViewportSize = 2,
    TextureSize = 3,
    YTexture = 4,
    CbCrTexture = 5,
}

#[repr(C)]
enum PathRasterizationInputIndex {
    Vertices = 0,
    ViewportSize = 1,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct PathSprite {
    pub bounds: Bounds<ScaledPixels>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct SurfaceBounds {
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
}

/// gpuijs patch: a frame's primitives, for `MetalRenderer::damage`.
struct Shapes {
    size: Size<DevicePixels>,
    atlas_freed: u64,
    list: Vec<Shape>,
}

/// A primitive: what it draws (all but its draw order, hashed), when it is drawn, and the area it
/// paints. Lists are sorted by look, then when drawn.
type Shape = (u64, Drawn, Bounds<ScaledPixels>);

/// When a primitive is drawn: by order, then kind (as `Scene::batches` draws them). Primitives
/// that overlap never share an order, but a text line's glyphs (drawn in one layer).
type Drawn = (u32, u8);

/// A 64-bit hash of `bytes` (a multiple of 4 long), word by word (FxHash's step, then a finalizer).
fn hash_words(mut h: u64, bytes: &[u8]) -> u64 {
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        let word = u64::from_ne_bytes(c.try_into().unwrap_or_default());
        h = (h.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    for c in chunks.remainder().chunks(4) {
        let mut word = [0u8; 4];
        word[..c.len()].copy_from_slice(c);
        h = (h.rotate_left(5) ^ u32::from_ne_bytes(word) as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    // splitmix64's finalizer
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
    h ^ (h >> 31)
}

/// What a primitive draws: its bytes past its `order` (the first 4), which have no padding.
fn look_of<T>(kind: u8, primitive: &T) -> u64 {
    hash_words(kind as u64, &bytes_of(primitive)[4..])
}

fn bytes_of<T>(value: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, mem::size_of::<T>()) }
}

/// Tiles the order check (see `damage_since`) runs in, in device pixels.
const DAMAGE_TILE: f32 = 256.;

impl MetalRenderer {
    /// gpuijs patch: the area this frame must draw, in device pixels, `None` for all of it: where a
    /// primitive the last frame drew is gone, a new one is drawn, or two that overlap are drawn in
    /// the other order. Elsewhere the last frame's pixels are this frame's. Frames with groups,
    /// backdrops, paths or video are drawn whole.
    fn damage(&mut self, scene: &Scene, viewport: Size<DevicePixels>) -> Option<Bounds<DevicePixels>> {
        let atlas_freed = self.sprite_atlas.freed();
        let last = self.last_frame.take().filter(|l| l.size == viewport && l.atlas_freed == atlas_freed);
        if std::env::var_os("GPUIJS_NO_DAMAGE").is_some() {
            return None;
        }
        let list = shapes(scene)?;
        let damage = last.and_then(|last| damage_since(&last.list, &list, viewport));
        self.last_frame = Some(Shapes { size: viewport, atlas_freed, list });
        damage
    }
}

/// What each primitive of `scene` draws (see `Shape`); `None` with groups, backdrops, paths or
/// video, which aren't followed.
fn shapes(scene: &Scene) -> Option<Vec<Shape>> {
    if scene.group_count() > 0 || !scene.backdrops.is_empty() || !scene.paths.is_empty() || !scene.surfaces.is_empty() {
        return None;
    }
    let cut = |b: Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>| b.intersect(&mask.bounds);
    let mut list: Vec<Shape> = Vec::with_capacity(scene.len());
    list.extend(scene.shadows.iter().map(|s| {
        // Its blur reaches 3 sigma out; an inset one paints its clip.
        let reach = s.bounds.dilate(ScaledPixels(s.blur_radius.0 * 3. + 1.)).union(&s.clip_bounds);
        (look_of(0, s), (s.order, 0), cut(reach, &s.content_mask))
    }));
    list.extend(scene.quads.iter().map(|q| (look_of(1, q), (q.order, 1), cut(q.bounds, &q.content_mask))));
    list.extend(scene.underlines.iter().map(|u| {
        let reach = u.bounds.dilate(ScaledPixels(u.thickness.0 + 1.));
        (look_of(3, u), (u.order, 3), cut(reach, &u.content_mask))
    }));
    list.extend(scene.monochrome_sprites.iter().map(|g| {
        let area = match g.transformation == TransformationMatrix::unit() {
            true => cut(g.bounds, &g.content_mask),
            false => g.content_mask.bounds,
        };
        (look_of(4, g), (g.order, 4), area)
    }));
    list.extend(scene.polychrome_sprites.iter().map(|i| {
        // Its `grayscale` bool is followed by padding: its fields one by one.
        let mut h = hash_words(5, &[i.grayscale as u8, 0, 0, 0]);
        for part in [bytes_of(&i.opacity), bytes_of(&i.bounds), bytes_of(&i.content_mask), bytes_of(&i.corner_radii), bytes_of(&i.tile)] {
            h = hash_words(h, part);
        }
        (h, (i.order, 5), cut(i.bounds, &i.content_mask))
    }));
    list.sort_unstable_by_key(|&(look, drawn, _)| (look, drawn));
    Some(list)
}

/// The area a frame drawing `list` must draw over one that drew `last` (see `MetalRenderer::damage`).
fn damage_since(last: &[Shape], list: &[Shape], viewport: Size<DevicePixels>) -> Option<Bounds<DevicePixels>> {
    let mut damage: Option<Bounds<ScaledPixels>> = None;
    let mut add = |area: Bounds<ScaledPixels>| {
        if area.size.width.0 > 0. && area.size.height.0 > 0. {
            damage = Some(damage.map_or(area, |d| d.union(&area)));
        }
    };
    let (columns, rows) = (
        ((viewport.width.0 as f32 / DAMAGE_TILE).ceil() as usize).max(1),
        ((viewport.height.0 as f32 / DAMAGE_TILE).ceil() as usize).max(1),
    );
    // Kept primitives by the tiles they touch: (tile, when drawn now, when drawn last, area).
    let mut tiled: Vec<(u32, Drawn, Drawn, Bounds<ScaledPixels>)> = Vec::with_capacity(list.len() * 2);
    // The k-th primitive drawing a look (in draw order) is the last frame's k-th.
    let (mut i, mut j) = (0, 0);
    while i < last.len() || j < list.len() {
        match (last.get(i), list.get(j)) {
            (Some(before), Some(now)) if before.0 == now.0 => {
                let area = now.2;
                if area.size.width.0 > 0. && area.size.height.0 > 0. {
                    let tile = |v: f32, n: usize| ((v / DAMAGE_TILE).max(0.) as usize).min(n - 1);
                    let (x0, x1) = (tile(area.origin.x.0, columns), tile(area.origin.x.0 + area.size.width.0, columns));
                    let (y0, y1) = (tile(area.origin.y.0, rows), tile(area.origin.y.0 + area.size.height.0, rows));
                    for y in y0..=y1 {
                        for x in x0..=x1 {
                            tiled.push(((y * columns + x) as u32, now.1, before.1, area));
                        }
                    }
                }
                (i, j) = (i + 1, j + 1);
            }
            (Some(before), Some(now)) if before.0 < now.0 => {
                add(before.2);
                i += 1;
            }
            (_, Some(now)) => {
                add(now.2);
                j += 1;
            }
            (Some(before), None) => {
                add(before.2);
                i += 1;
            }
            (None, None) => break,
        }
    }
    // Within a tile, kept primitives drawn in the last frame's order keep their pixels; one now
    // drawn after one it preceded is redrawn there (their overlap is inside it).
    tiled.sort_unstable_by_key(|&(tile, now, ..)| (tile, now));
    let mut latest: Option<(u32, Drawn)> = None;
    for &(tile, _, before, area) in &tiled {
        match latest.filter(|l| l.0 == tile) {
            Some((_, l)) if before < l => {
                let at = Bounds::new(
                    point(ScaledPixels((tile as usize % columns) as f32 * DAMAGE_TILE), ScaledPixels((tile as usize / columns) as f32 * DAMAGE_TILE)),
                    size(ScaledPixels(DAMAGE_TILE), ScaledPixels(DAMAGE_TILE)),
                );
                add(area.intersect(&at));
            }
            _ => latest = Some((tile, before)),
        }
    }
    // Nothing changed: a pixel is drawn (a scissor can't be empty).
    let pixel = Bounds::new(Point::default(), size(DevicePixels(1), DevicePixels(1)));
    let Some(d) = damage else {
        return Some(pixel);
    };
    // Whole device pixels around it, a pixel more for antialiasing.
    let x0 = (d.origin.x.0.floor() as i32 - 1).max(0);
    let y0 = (d.origin.y.0.floor() as i32 - 1).max(0);
    let x1 = ((d.origin.x.0 + d.size.width.0).ceil() as i32 + 1).min(viewport.width.0);
    let y1 = ((d.origin.y.0 + d.size.height.0).ceil() as i32 + 1).min(viewport.height.0);
    if x1 <= x0 || y1 <= y0 {
        return Some(pixel);
    }
    let d = Bounds::new(point(DevicePixels(x0), DevicePixels(y0)), size(DevicePixels(x1 - x0), DevicePixels(y1 - y0)));
    // Most of the window: drawn whole, without the clear.
    let area = |s: Size<DevicePixels>| s.width.0 as i64 * s.height.0 as i64;
    (area(d.size) * 10 <= area(viewport) * 7).then_some(d)
}

#[cfg(test)]
mod damage_tests {
    use super::*;
    use crate::{Corners, Edges, Hsla, px};

    fn quad(x: f32, y: f32, w: f32, h: f32, color: Hsla) -> Quad {
        let bounds = Bounds::new(point(ScaledPixels(x), ScaledPixels(y)), size(ScaledPixels(w), ScaledPixels(h)));
        let screen = Bounds::new(Point::default(), size(ScaledPixels(1000.), ScaledPixels(1000.)));
        Quad {
            bounds,
            content_mask: ContentMask { bounds: screen, corner_radii: Corners::default() },
            background: color.into(),
            border_widths: Edges::default(),
            ..Default::default()
        }
    }

    fn frame(quads: &[Quad]) -> Vec<Shape> {
        let mut scene = Scene::default();
        for q in quads {
            scene.insert_primitive(q.clone());
        }
        scene.finish();
        shapes(&scene).unwrap()
    }

    #[test]
    fn damage_covers_what_changed() {
        let _ = px(0.);
        let viewport = size(DevicePixels(1000), DevicePixels(1000));
        let (red, blue) = (crate::red(), crate::blue());
        let page = quad(0., 0., 1000., 1000., crate::white());
        let a = frame(&[page.clone(), quad(10., 10., 50., 50., red), quad(500., 500., 50., 50., red)]);
        // Unchanged: a pixel.
        let b = frame(&[page.clone(), quad(10., 10., 50., 50., red), quad(500., 500., 50., 50., red)]);
        assert_eq!(damage_since(&a, &b, viewport).unwrap().size, size(DevicePixels(1), DevicePixels(1)));
        // A recolored quad: its area (and a pixel around it).
        let c = frame(&[page.clone(), quad(10., 10., 50., 50., blue), quad(500., 500., 50., 50., red)]);
        let d = damage_since(&a, &c, viewport).unwrap();
        assert_eq!((d.origin.x.0, d.origin.y.0, d.size.width.0, d.size.height.0), (9, 9, 52, 52));
        // A removed quad: where it was.
        let e = frame(&[page.clone(), quad(500., 500., 50., 50., red)]);
        let d = damage_since(&a, &e, viewport).unwrap();
        assert_eq!((d.origin.x.0, d.origin.y.0), (9, 9));
        // Two overlapping quads swapping order: their overlap.
        let f = frame(&[page.clone(), quad(100., 100., 50., 50., red), quad(120., 120., 50., 50., blue)]);
        let g = frame(&[page.clone(), quad(120., 120., 50., 50., blue), quad(100., 100., 50., 50., red)]);
        let d = damage_since(&f, &g, viewport).unwrap();
        assert!(d.origin.x.0 <= 120 && d.origin.x.0 + d.size.width.0 >= 150, "{d:?}");
        // A quad added under others that overlap it shifts their orders, but nothing else moves.
        let h = frame(&[page.clone(), quad(300., 300., 20., 20., red), quad(10., 10., 50., 50., blue)]);
        let i = frame(&[page.clone(), quad(300., 300., 20., 20., red), quad(10., 10., 50., 50., red), quad(10., 10., 50., 50., blue)]);
        let d = damage_since(&h, &i, viewport).unwrap();
        assert_eq!((d.origin.x.0, d.origin.y.0, d.size.width.0, d.size.height.0), (9, 9, 52, 52));
    }
}

fn whole_size(viewport: Size<DevicePixels>) -> metal::MTLSize {
    metal::MTLSize { width: viewport.width.0 as u64, height: viewport.height.0 as u64, depth: 1 }
}

impl MetalRenderer {
    /// gpuijs patch (`GPUIJS_CHECK_DAMAGE`): draws the frame just drawn in part whole, into a
    /// spare texture (frames drawn in part have no groups), and reports pixels that differ.
    fn check_damage(&mut self, scene: &Scene, viewport: Size<DevicePixels>) {
        let Some(backing) = self.backing.clone() else { return };
        let Some(spare) = self.group_textures.first().cloned() else { return };
        let mut instance_buffer = self.instance_buffer_pool.lock().acquire(&self.device);
        let Ok(full) = self.draw_primitives(scene, &mut instance_buffer, &spare, None, viewport, None) else { return };
        full.commit();
        full.wait_until_completed();
        self.instance_buffer_pool.lock().release(instance_buffer);
        let length = viewport.width.0 as u64 * viewport.height.0 as u64 * 4;
        let buffers = [&backing, &spare].map(|_| self.device.new_buffer(length, MTLResourceOptions::StorageModeShared));
        let read = self.command_queue.new_command_buffer();
        let blit = read.new_blit_command_encoder();
        for (texture, buffer) in [&backing, &spare].into_iter().zip(&buffers) {
            blit.copy_from_texture_to_buffer(texture, 0, 0, metal::MTLOrigin { x: 0, y: 0, z: 0 }, whole_size(viewport), buffer, 0, viewport.width.0 as u64 * 4, length, metal::MTLBlitOption::empty());
        }
        blit.end_encoding();
        read.commit();
        read.wait_until_completed();
        let [a, b] = [&buffers[0], &buffers[1]].map(|b| unsafe { std::slice::from_raw_parts(b.contents() as *const u32, (length / 4) as usize) });
        let width = viewport.width.0 as usize;
        let mut differ = 0;
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for (i, (p, q)) in a.iter().zip(b).enumerate() {
            if p != q {
                differ += 1;
                let (x, y) = (i % width, i / width);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
        if differ > 0 {
            eprintln!("[gpuijs damage] {differ} pixels differ from a whole redraw, in x {x0}..={x1}, y {y0}..={y1}");
        }
    }
}
