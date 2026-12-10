use super::metal_atlas::MetalAtlas;
use crate::{
    AtlasTextureId, Background, Bounds, ContentMask, DevicePixels, GroupEffect, MonochromeSprite,
    PaintSurface, Path, Point, PolychromeSprite, PrimitiveBatch, Quad, ScaledPixels, Scene, Shadow,
    Size, Surface, TransformationMatrix, Underline, point, size,
};
use anyhow::Result;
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
    /// gpuijs patch: a blended group's composite replaces its texels (the shader blends
    /// with a copy of the target made just before).
    group_blend_pipeline_state: metal::RenderPipelineState,
    shadows_pipeline_state: metal::RenderPipelineState,
    quads_pipeline_state: metal::RenderPipelineState,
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
    /// gpuijs patch: a viewport-sized copy of a blend composite's target.
    blend_textures: Vec<metal::Texture>,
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
        // gpuijs patch: the blended composite writes its blended texels back as-is.
        let group_blend_pipeline_state = build_group_blend_pipeline_state(
            &device,
            &library,
            "group_blend",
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
            group_blend_pipeline_state,
            shadows_pipeline_state,
            quads_pipeline_state,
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
            blend_textures: Vec::new(),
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
            self.blend_textures.clear();
            return;
        }

        let texture_descriptor = metal::TextureDescriptor::new();
        texture_descriptor.set_width(size.width.0 as u64);
        texture_descriptor.set_height(size.height.0 as u64);
        texture_descriptor.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        texture_descriptor
            .set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
        self.path_intermediate_texture = Some(self.device.new_texture(&texture_descriptor));
        self.group_textures = (0..MAX_GROUP_DEPTH)
            .map(|_| self.device.new_texture(&texture_descriptor))
            .collect();
        // gpuijs patch: where a blend composite's target is copied before compositing.
        self.blend_textures = vec![self.device.new_texture(&texture_descriptor)];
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

    pub fn draw(&mut self, scene: &Scene, completion: Option<crate::profile::FrameCompletion>) {
        let layer = self.layer.clone();
        let viewport_size = layer.drawable_size();
        let viewport_size: Size<DevicePixels> = size(
            (viewport_size.width.ceil() as i32).into(),
            (viewport_size.height.ceil() as i32).into(),
        );
        // gpuijs patch: a backdrop blur reads the drawable; other frames keep it write-only, which
        // lets the GPU skip work. A blended group reads it too (its copy is sampled).
        let readable = !scene.backdrops.is_empty() || scene.has_blended_groups();
        if layer.framebuffer_only() == readable {
            layer.set_framebuffer_only(!readable);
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
            if let Some(completion) = completion {
                completion.unavailable();
            }
            return;
        };

        loop {
            let mut instance_buffer = self.instance_buffer_pool.lock().acquire(&self.device);

            let command_buffer = crate::profile::time("encode", || {
                self.draw_primitives(scene, &mut instance_buffer, drawable, viewport_size)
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
                            if let Some(completion) = &completion {
                                if command_buffer.status() == metal::MTLCommandBufferStatus::Completed {
                                    completion.finish();
                                } else {
                                    completion.unavailable();
                                }
                            }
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
        if let Some(completion) = completion {
            completion.unavailable();
        }
    }

    fn draw_primitives(
        &mut self,
        scene: &Scene,
        instance_buffer: &mut InstanceBuffer,
        drawable: &metal::MetalDrawableRef,
        viewport_size: Size<DevicePixels>,
    ) -> Result<metal::CommandBuffer> {
        let command_queue = self.command_queue.clone();
        let command_buffer = command_queue.new_command_buffer();
        let alpha = if self.layer.is_opaque() { 1. } else { 0. };
        let mut instance_offset = 0;

        let mut command_encoder = new_command_encoder(
            command_buffer,
            drawable.texture(),
            viewport_size,
            |color_attachment| {
                color_attachment.set_load_action(metal::MTLLoadAction::Clear);
                color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., alpha));
            },
        );

        // gpuijs patch: a group's batches draw into the offscreen texture of its nesting level,
        // which is composited into the enclosing group's texture (or the drawable) with the
        // group's effect when the group's batches end. Groups nested deeper draw unaffected.
        let group_textures = self.group_textures.clone();
        let level = |depth: usize| -> &metal::TextureRef {
            match depth.checked_sub(1) {
                Some(d) => &group_textures[d],
                None => drawable.texture(),
            }
        };
        let mut groups: Vec<(usize, GroupEffect)> = Vec::new();
        let mut target: &metal::TextureRef = drawable.texture();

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
        // gpuijs patch: a blended group reads what is below it: copy the target into the
        // blend scratch texture first (1:1 through the backdrop downsample pass, as
        // `draw_backdrop`'s passes run), then composite with the replacing pipeline.
        let blended = effect.blend != crate::BlendMode::Normal && !self.blend_textures.is_empty();
        if blended {
            let scratch = &self.blend_textures[0];
            let (w, h) = (viewport_size.width.0 as f32, viewport_size.height.0 as f32);
            let pass = BackdropPass {
                dst_origin: [0., 0.],
                dst_size: [w, h],
                target_size: [w, h],
                src_origin: [0., 0.],
                src_size: [w, h],
                src_texture_size: [w, h],
                scale: [1., 1.],
                direction: [0., 0.],
                bounds_origin: [0., 0.],
                bounds_size: [w, h],
                radii_top: [0., 0.],
                radii_bottom: [0., 0.],
                sigma: 0.,
                padding: 0.,
            };
            let encoder =
                new_command_encoder(command_buffer, scratch, viewport_size, |attachment| {
                    attachment.set_load_action(metal::MTLLoadAction::DontCare);
                });
            encoder.set_render_pipeline_state(&self.backdrop_downsample_pipeline_state);
            encoder.set_vertex_buffer(0, Some(&self.unit_vertices), 0);
            let bytes = mem::size_of::<BackdropPass>() as u64;
            encoder.set_vertex_bytes(1, bytes, &pass as *const BackdropPass as *const c_void);
            encoder.set_fragment_bytes(1, bytes, &pass as *const BackdropPass as *const c_void);
            encoder.set_fragment_texture(0, Some(target));
            encoder.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 6);
            encoder.end_encoding();
        }
        let (mut clip_kind, clip_center, clip_radii, polygon, mask_bounds, mask_dir, mask_stops, mask_positions) =
            group_shape_params(&effect);
        if !blended {
            // No scratch copy to blend with (not sized yet): composite over instead.
            clip_kind[3] = 0.;
        }
        let composite = GroupComposite {
            rows: [r, g, b, a].map(|row| [row[0], row[1], row[2], row[3]]),
            offset: [r[4], g[4], b[4], a[4]],
            opacity: effect.opacity,
            pad: [0.; 3],
            clip_kind,
            clip_center,
            clip_radii,
            polygon,
            mask_bounds,
            mask_dir,
            mask_stops,
            mask_positions,
            viewport_size: [viewport_size.width.0 as f32, viewport_size.height.0 as f32],
            pad2: [0.; 2],
        };
        let command_encoder =
            new_command_encoder(command_buffer, target, viewport_size, |attachment| {
                attachment.set_load_action(metal::MTLLoadAction::Load);
            });
        command_encoder.set_render_pipeline_state(if blended {
            &self.group_blend_pipeline_state
        } else {
            &self.group_sprites_pipeline_state
        });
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
        // gpuijs patch: texture slot 5 is what a blended group composites over (the group
        // texture itself when not blending, where the shader never samples it).
        if blended {
            command_encoder.set_fragment_texture(5, Some(&self.blend_textures[0]));
        } else {
            command_encoder.set_fragment_texture(5, Some(pixels));
        }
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
        if quads.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        command_encoder.set_render_pipeline_state(&self.quads_pipeline_state);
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
    // gpuijs patch: `clip_kind`/`clip_center`/`clip_radii`/`polygon`/`mask_*` in shaders.metal.
    clip_kind: [f32; 4],
    clip_center: [f32; 4],
    clip_radii: [f32; 4],
    polygon: [[f32; 4]; 32],
    mask_bounds: [f32; 4],
    mask_dir: [f32; 4],
    mask_stops: [[f32; 4]; 8],
    mask_positions: [[f32; 4]; 8],
    viewport_size: [f32; 2],
    pad2: [f32; 2],
}

/// gpuijs patch: a group's `clip-path`/`mask-image`/`mix-blend-mode` as the group shader's
/// uniform arrays (kinds and blend ids as in shaders.metal).
#[allow(clippy::type_complexity)]
fn group_shape_params(
    effect: &GroupEffect,
) -> (
    [f32; 4],
    [f32; 4],
    [f32; 4],
    [[f32; 4]; 32],
    [f32; 4],
    [f32; 4],
    [[f32; 4]; 8],
    [[f32; 4]; 8],
) {
    use crate::scene::GroupClip;
    let mut kind = [0f32, 0.0, 0.0, effect.blend.id()];
    let mut center = [0f32; 4];
    let mut radii = [0f32; 4];
    let mut polygon = [[0f32; 4]; 32];
    match &effect.clip {
        None => {}
        Some(GroupClip::Ellipse { center: c, radii: r }) => {
            kind[0] = 1.;
            center = [c[0], c[1], r[0], r[1]];
        }
        Some(GroupClip::Polygon { points, evenodd }) => {
            kind[0] = 2.;
            kind[1] = points.len() as f32;
            kind[2] = if *evenodd { 1. } else { 0. };
            for (slot, p) in polygon.iter_mut().zip(points) {
                *slot = [p[0], p[1], 0., 0.];
            }
        }
        Some(GroupClip::Inset { bounds, radii: r }) => {
            kind[0] = 3.;
            center = [
                bounds.origin.x.0,
                bounds.origin.y.0,
                bounds.size.width.0,
                bounds.size.height.0,
            ];
            radii = [r.top_left.0, r.top_right.0, r.bottom_right.0, r.bottom_left.0];
        }
    }
    let (mask_bounds, mask_dir, mask_stops, mask_positions) = match &effect.mask {
        None => ([0f32; 4], [0f32; 4], [[0f32; 4]; 8], [[0f32; 4]; 8]),
        Some(mask) => {
            let radians = mask.angle.to_radians();
            let mut stops = [[0f32; 4]; 8];
            let mut positions = [[0f32; 4]; 8];
            for (i, stop) in mask.stops.iter().enumerate() {
                stops[i] = stop.color;
                positions[i] = [stop.at, 0., 0., 0.];
            }
            (
                [
                    mask.bounds.origin.x.0,
                    mask.bounds.origin.y.0,
                    mask.bounds.size.width.0,
                    mask.bounds.size.height.0,
                ],
                [
                    radians.sin(),
                    -radians.cos(),
                    mask.stops.len() as f32,
                    if mask.luminance { 1. } else { 0. },
                ],
                stops,
                positions,
            )
        }
    };
    (
        kind, center, radii, polygon, mask_bounds, mask_dir, mask_stops, mask_positions,
    )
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

/// gpuijs patch: a blended group's composite: the shader blends with the copied target
/// itself, so the pipeline replaces texels instead of blending them.
fn build_group_blend_pipeline_state(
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
    color_attachment.set_blending_enabled(false);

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
