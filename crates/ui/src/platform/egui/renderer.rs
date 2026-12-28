use super::{
    atlas::EguiAtlas,
    damage::{Shape, bytes_of, damage_since, shapes},
    scroll::{Mark, Scroller, Shift, marks, scrolled},
};
use crate::{
    Background, Bounds, DevicePixels, Filter, GroupEffect, MonochromeSprite, PaintSurface, Path,
    Pixels, Point, PolychromeSprite, PrimitiveBatch, Quad, ScaledPixels, Scene, Shadow, Size,
    TransformationMatrix, Underline, scene::Backdrop, size,
};
use cocoa::{
    base::{NO, YES, id},
    foundation::NSSize,
};
use objc::{class, msg_send, sel, sel_impl};
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};
use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wgpu::BlendFactor::{Constant, One, OneMinusConstant, OneMinusSrcAlpha, SrcAlpha};
use wgpu::hal::api::Metal;

/// The device is shared by all windows (see `Gpu::get`): there is nothing to pass between them.
pub type Context = ();

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// Paths are antialiased by multisampling; every device supports 4x.
const PATH_SAMPLES: u32 = 4;
/// How deeply groups nest before inner ones draw without their effects.
const MAX_GROUP_DEPTH: usize = 3;

pub unsafe fn new_renderer(
    _context: Context,
    _native_window: *mut c_void,
    _native_view: *mut c_void,
    _bounds: Size<f32>,
    _transparent: bool,
) -> Renderer {
    Renderer::new()
}

/// The GPU and everything drawn with that doesn't depend on a window.
pub(super) struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    pub queue: wgpu::Queue,
    sampler: wgpu::Sampler,
    globals_layout: wgpu::BindGroupLayout,
    storage_layout: wgpu::BindGroupLayout,
    uniform_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    video_layout: wgpu::BindGroupLayout,
    quads: wgpu::RenderPipeline,
    /// Quads replacing what is under them, to clear the area a frame draws.
    clear: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    underlines: wgpu::RenderPipeline,
    monochrome_sprites: wgpu::RenderPipeline,
    polychrome_sprites: wgpu::RenderPipeline,
    surfaces: wgpu::RenderPipeline,
    paths: wgpu::RenderPipeline,
    path_sprites: wgpu::RenderPipeline,
    groups: wgpu::RenderPipeline,
    downsample: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    blur_composite: wgpu::RenderPipeline,
    window: wgpu::RenderPipeline,
    shift: wgpu::RenderPipeline,
    /// Frames whose completion is timed (see `time_frames`).
    timed: mpsc::Sender<(Arc<AtomicBool>, u64, Instant)>,
}

impl Gpu {
    fn get() -> &'static Gpu {
        static GPU: OnceLock<Gpu> = OnceLock::new();
        GPU.get_or_init(|| match Gpu::new() {
            Ok(gpu) => gpu,
            Err(err) => {
                eprintln!("[gpuijs] unable to access a compatible graphics device: {err:#}");
                std::process::exit(1);
            }
        })
    }

    fn new() -> anyhow::Result<Gpu> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(desc);
        // Low power: the integrated GPU on Intel Macs; Apple silicon has only one.
        let adapter =
            futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            }))?;
        let (device, queue) =
            futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("gpuijs"),
                required_features: wgpu::Features::MAPPABLE_PRIMARY_BUFFERS,
                required_limits: adapter.limits(),
                ..Default::default()
            }))?;
        // Shaders index only what was uploaded for them: no bounds checks.
        let module = unsafe {
            device.create_shader_module_trusted(
                wgpu::ShaderModuleDescriptor {
                    label: Some("scene"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("scene.wgsl").into()),
                },
                wgpu::ShaderRuntimeChecks::unchecked(),
            )
        };

        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let texture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let layout = |types: &[wgpu::BindingType]| {
            let entries: Vec<_> = types
                .iter()
                .zip(0..)
                .map(|(&ty, binding)| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: both,
                    ty,
                    count: None,
                })
                .collect();
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &entries,
            })
        };
        let globals_layout = layout(&[buffer(wgpu::BufferBindingType::Uniform)]);
        let uniform_layout = layout(&[buffer(wgpu::BufferBindingType::Uniform)]);
        let storage_layout =
            layout(&[buffer(wgpu::BufferBindingType::Storage { read_only: true })]);
        let texture_layout = layout(&[texture, sampler]);
        let video_layout = layout(&[texture, sampler, texture]);

        let blend = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        // Alpha composites "over", so a group's offscreen alpha is its coverage.
        let over = wgpu::BlendState {
            color: blend(SrcAlpha, OneMinusSrcAlpha),
            alpha: blend(One, OneMinusSrcAlpha),
        };
        let premultiplied = wgpu::BlendState {
            color: over.alpha,
            alpha: over.alpha,
        };
        let mixed = blend(Constant, OneMinusConstant);
        let mixed = wgpu::BlendState {
            color: mixed,
            alpha: mixed,
        };

        let pipeline = |vertex: &str,
                        fragment: &str,
                        groups: &[Option<&wgpu::BindGroupLayout>],
                        blend| {
            let path = vertex == "path_vertex";
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(vertex),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            let path_vertices = [Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<PathVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint32],
            })];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    buffers: if path { &path_vertices } else { &[] },
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: if path { PATH_SAMPLES } else { 1 },
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (g, s, u, t) = (
            Some(&globals_layout),
            Some(&storage_layout),
            Some(&uniform_layout),
            Some(&texture_layout),
        );
        let (timed, frames) = mpsc::channel();
        Ok(Gpu {
            quads: pipeline("quad_vertex", "quad_fragment", &[g, s], Some(over)),
            clear: pipeline("quad_vertex", "quad_fragment", &[g, s], None),
            shadows: pipeline("shadow_vertex", "shadow_fragment", &[g, s], Some(over)),
            underlines: pipeline(
                "underline_vertex",
                "underline_fragment",
                &[g, s],
                Some(over),
            ),
            monochrome_sprites: pipeline(
                "monochrome_sprite_vertex",
                "monochrome_sprite_fragment",
                &[g, s, t],
                Some(over),
            ),
            polychrome_sprites: pipeline(
                "polychrome_sprite_vertex",
                "polychrome_sprite_fragment",
                &[g, s, t],
                Some(over),
            ),
            surfaces: pipeline(
                "surface_vertex",
                "surface_fragment",
                &[g, s, Some(&video_layout)],
                Some(over),
            ),
            paths: pipeline("path_vertex", "path_fragment", &[g, s], Some(premultiplied)),
            path_sprites: pipeline(
                "path_sprite_vertex",
                "copy_fragment",
                &[g, s, t],
                Some(premultiplied),
            ),
            groups: pipeline(
                "group_vertex",
                "group_fragment",
                &[g, u, t],
                Some(premultiplied),
            ),
            downsample: pipeline("blur_vertex", "downsample_fragment", &[g, u, t], None),
            blur: pipeline("blur_vertex", "blur_fragment", &[g, u, t], None),
            blur_composite: pipeline(
                "blur_vertex",
                "blur_composite_fragment",
                &[g, u, t],
                Some(mixed),
            ),
            // (egui binds its own groups 0 and 1.)
            window: pipeline("window_vertex", "copy_fragment", &[None, None, t], None),
            shift: pipeline("window_vertex", "shift_fragment", &[None, u, t], None),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            timed,
            globals_layout,
            storage_layout,
            uniform_layout,
            texture_layout,
            video_layout,
            instance,
            adapter,
            queue,
            device: {
                time_frames(device.clone(), frames)?;
                device
            },
        })
    }

    pub fn texture(
        &self,
        label: &str,
        [width, height]: [u32; 2],
        format: wgpu::TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: if usage.contains(wgpu::TextureUsages::TEXTURE_BINDING) {
                1
            } else {
                PATH_SAMPLES
            },
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    /// A texture the CPU writes and shaders read. (wgpu's own are the GPU's alone.)
    pub fn cpu_texture(
        &self,
        [width, height]: [u32; 2],
        (format, metal): (wgpu::TextureFormat, MTLPixelFormat),
    ) -> wgpu::Texture {
        let desc = wgpu::TextureDescriptor {
            label: Some("atlas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        // The Metal texture is made as `desc` says it is.
        unsafe {
            let raw = {
                let device = self.device.as_hal::<Metal>().expect("Metal draws");
                let device = device.raw_device();
                let made =
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        metal,
                        width as usize,
                        height as usize,
                        false,
                    );
                made.setUsage(MTLTextureUsage::ShaderRead);
                made.setStorageMode(match device.hasUnifiedMemory() {
                    true => MTLStorageMode::Shared,
                    false => MTLStorageMode::Managed,
                });
                device
                    .newTextureWithDescriptor(&made)
                    .expect("an atlas texture fits in memory")
            };
            let texture = wgpu::hal::metal::Device::texture_from_raw(
                raw,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width,
                    height,
                    depth: 1,
                },
                None,
            );
            self.device.create_texture_from_hal::<Metal>(
                texture,
                &desc,
                wgpu::TextureUses::RESOURCE,
            )
        }
    }

    /// A texture that is drawn into, then read.
    fn target(&self, label: &str, size: [u32; 2]) -> Target {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        let texture = self.texture(label, size, FORMAT, usage);
        let view = texture.create_view(&Default::default());
        Target {
            read: self.read_texture(&view),
            view,
            texture,
        }
    }

    /// The bind group for a shader reading `view`.
    pub fn read_texture(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.bind(
            &self.texture_layout,
            &[
                wgpu::BindingResource::TextureView(view),
                wgpu::BindingResource::Sampler(&self.sampler),
            ],
        )
    }

    fn bind(
        &self,
        layout: &wgpu::BindGroupLayout,
        resources: &[wgpu::BindingResource<'_>],
    ) -> wgpu::BindGroup {
        let entries: Vec<_> = resources
            .iter()
            .zip(0..)
            .map(|(resource, binding)| wgpu::BindGroupEntry {
                binding,
                resource: resource.clone(),
            })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &entries,
        })
    }

    /// A pass's own parameters.
    fn uniform<T>(&self, value: &T) -> wgpu::BindGroup {
        let buffer = self.filled(bytes_of(value), wgpu::BufferUsages::UNIFORM);
        self.bind(&self.uniform_layout, &[buffer.as_entire_binding()])
    }

    /// A buffer of `bytes`, written where the GPU reads them. A `write_buffer` copies them there on
    /// the GPU: any copy in a frame has the driver keep 70 MB more until drawing pauses.
    fn filled(&self, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("filled"),
            size: (bytes.len() as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
            usage: usage | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        });
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a buffer mapped as it is made")
            .slice(..bytes.len())
            .copy_from_slice(bytes);
        buffer.unmap();
        buffer
    }
}

/// Records when the GPU finishes each frame sent to it, for `GPUIJS_PROFILE` and benchmarks. wgpu
/// tells only a thread that asks; waiting would hold a lock that submitting needs, so it polls.
fn time_frames(
    device: wgpu::Device,
    frames: mpsc::Receiver<(Arc<AtomicBool>, u64, Instant)>,
) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("frame times".into())
        .spawn(move || {
            while let Ok((done, frame, submitted)) = frames.recv() {
                while !done.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_micros(100));
                    if device.poll(wgpu::PollType::Poll).is_err() {
                        return;
                    }
                }
                crate::profile::frame_completed(frame);
                if crate::profile::enabled() {
                    crate::profile::gpu_frame(submitted.elapsed().as_secs_f64());
                }
            }
        })?;
    Ok(())
}

struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    read: wgpu::BindGroup,
}

/// A frame's primitives of one kind, on the GPU.
struct Instances {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl Instances {
    fn new(gpu: &Gpu, bytes: &[u8]) -> Self {
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX;
        let buffer = gpu.filled(bytes, usage);
        let bind_group = gpu.bind(&gpu.storage_layout, &[buffer.as_entire_binding()]);
        Instances { buffer, bind_group }
    }

    fn write<T>(&mut self, gpu: &Gpu, values: &[T]) {
        let bytes = unsafe {
            std::slice::from_raw_parts(values.as_ptr() as *const u8, size_of_val(values))
        };
        // (A new one each frame: the GPU may still be reading the last.)
        if !bytes.is_empty() {
            *self = Instances::new(gpu, bytes);
        }
    }
}

#[repr(C)]
struct PathVertex {
    xy: Point<ScaledPixels>,
    st: Point<f32>,
    fill: u32,
}

#[repr(C)]
struct PathFill {
    bounds: Bounds<ScaledPixels>,
    color: Background,
}

/// `Group` in scene.wgsl.
#[repr(C)]
struct GroupUniform {
    /// Each output channel from the unpremultiplied input's r, g, b, a, then `offset` added.
    rows: [[f32; 4]; 4],
    offset: [f32; 4],
    transform: TransformationMatrix,
    opacity: f32,
    pad: f32,
}

/// `Blur` in scene.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BlurUniform {
    dst_origin: [f32; 2],
    dst_size: [f32; 2],
    target_size: [f32; 2],
    src_origin: [f32; 2],
    src_size: [f32; 2],
    src_texture_size: [f32; 2],
    scale: [f32; 2],
    direction: [f32; 2],
    bounds: [f32; 4],
    radii: [f32; 4],
    sigma: f32,
    pad: [f32; 3],
}

// The structs scene.wgsl reads, in 4-byte words: a field added to one must be added there too.
const _: () = {
    assert!(size_of::<Background>() == 49 * 4);
    assert!(size_of::<Quad>() == 75 * 4);
    assert!(size_of::<Shadow>() == 31 * 4);
    assert!(size_of::<Underline>() == 20 * 4);
    assert!(size_of::<MonochromeSprite>() == 32 * 4);
    assert!(size_of::<PolychromeSprite>() == 28 * 4);
    assert!(size_of::<GroupUniform>() == 28 * 4);
    assert!(size_of::<BlurUniform>() == 28 * 4);
};

/// The scene's texture on the window, painted by egui.
struct SceneCallback(wgpu::BindGroup);

impl egui_wgpu::CallbackTrait for SceneCallback {
    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
        pass.set_pipeline(&Gpu::get().window);
        pass.set_bind_group(2, &self.0, &[]);
        pass.draw(0..6, 0..1);
    }
}

/// The areas of the window a frame draws, `None` for all of it.
type Damage = Option<Vec<Bounds<DevicePixels>>>;

/// The last frame's primitives, for the next one's damage.
struct LastFrame {
    atlas_freed: u64,
    shapes: Vec<Shape>,
    scrollers: Vec<Scroller>,
    marks: Option<Vec<Mark>>,
}

pub(crate) struct Renderer {
    gpu: &'static Gpu,
    /// The window's `CAMetalLayer`.
    layer: id,
    surface: wgpu::Surface<'static>,
    size: [u32; 2],
    egui: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    atlas: Arc<EguiAtlas>,
    globals: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    quads: Instances,
    shadows: Instances,
    underlines: Instances,
    monochrome_sprites: Instances,
    polychrome_sprites: Instances,
    surfaces: Instances,
    path_vertices: Instances,
    path_fills: Instances,
    path_sprites: Instances,
    /// What the window shows, kept between frames: a frame draws only where it differs from the
    /// last. `None` before the window has a size.
    backing: Option<Target>,
    last_frame: Option<LastFrame>,
    /// A frame wasn't shown, the window being covered: it must be once the window is seen.
    missed: bool,
    /// Since `rest`.
    resting: bool,
    // Made when first drawn into, at the window's size (the blur's at half).
    /// What `backing` was before the last scroll, drawn over by the next (see `shift`).
    spare: Option<Target>,
    path_texture: Option<(Target, wgpu::TextureView)>,
    group_textures: Vec<Target>,
    blur_textures: Option<[Target; 2]>,
}

// The layer is used on the main thread only, as this crate's windows are.
unsafe impl Send for Renderer {}

impl Renderer {
    fn new() -> Self {
        let gpu = Gpu::get();
        let layer: id = unsafe {
            let layer: id = msg_send![class!(CAMetalLayer), new];
            let _: () = msg_send![layer, setOpaque: NO];
            let _: () = msg_send![layer, setAllowsNextDrawableTimeout: NO];
            let _: () = msg_send![layer, setNeedsDisplayOnBoundsChange: YES];
            // Width and height sizable.
            let _: () = msg_send![layer, setAutoresizingMask: (1u32 << 1) | (1u32 << 4)];
            layer
        };
        let target = wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer as *mut c_void);
        let surface = unsafe { gpu.instance.create_surface_unsafe(target) }
            .expect("a CAMetalLayer always gives a surface");
        let globals = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // (As large as the largest primitive: a binding must hold one.)
        let instances = || Instances::new(gpu, &[0; 512]);
        Renderer {
            gpu,
            layer,
            surface,
            size: [0, 0],
            egui: egui::Context::default(),
            egui_renderer: egui_wgpu::Renderer::new(&gpu.device, FORMAT, Default::default()),
            atlas: Arc::new(EguiAtlas::new(gpu)),
            globals_bind_group: gpu.bind(&gpu.globals_layout, &[globals.as_entire_binding()]),
            globals,
            quads: instances(),
            shadows: instances(),
            underlines: instances(),
            monochrome_sprites: instances(),
            polychrome_sprites: instances(),
            surfaces: instances(),
            path_vertices: instances(),
            path_fills: instances(),
            path_sprites: instances(),
            backing: None,
            last_frame: None,
            missed: false,
            resting: false,
            spare: None,
            path_texture: None,
            group_textures: Vec::new(),
            blur_textures: None,
        }
    }

    pub fn layer(&self) -> id {
        self.layer
    }

    pub fn layer_ptr(&self) -> id {
        self.layer
    }

    pub fn sprite_atlas(&self) -> &Arc<EguiAtlas> {
        &self.atlas
    }

    pub fn set_presents_with_transaction(&mut self, on: bool) {
        let _: () =
            unsafe { msg_send![self.layer, setPresentsWithTransaction: if on { YES } else { NO }] };
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        // Sizes are 0 for a moment while a window opens.
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        let size = [size.width.0, size.height.0].map(|v| (v.max(0) as u32).min(max));
        if size == self.size {
            return;
        }
        self.size = size;
        self.last_frame = None;
        self.spare = None;
        self.path_texture = None;
        self.group_textures.clear();
        self.blur_textures = None;
        self.backing = None;
        if size.contains(&0) {
            return;
        }
        self.backing = Some(self.gpu.target("window", size));
        self.configure();
        let viewport = size.map(|v| v as f32);
        self.gpu
            .queue
            .write_buffer(&self.globals, 0, bytes_of(&viewport));
    }

    fn configure(&self) {
        let [width, height] = self.size;
        let Some(config) = self
            .surface
            .get_default_config(&self.gpu.adapter, width, height)
        else {
            log::error!("the window's layer can't be drawn to");
            return;
        };
        self.surface.configure(
            &self.gpu.device,
            &wgpu::SurfaceConfiguration {
                format: FORMAT,
                // A present doesn't wait for the display's refresh: with display sync on, a frame
                // drawn every refresh (any running animation) keeps all three drawables in use, so
                // each present blocks the UI thread until the next refresh frees one, and input waits
                // behind it. Windowed, the window server still composites at the refresh, so nothing
                // tears.
                present_mode: wgpu::PresentMode::Immediate,
                // (Two drawables, for 20 MB less, make hovers wait 10 ms for one.)
                desired_maximum_frame_latency: 2,
                // (Its layer isn't opaque; Core Animation takes the pixels as premultiplied.)
                alpha_mode: wgpu::CompositeAlphaMode::PostMultiplied,
                ..config
            },
        );
    }

    /// Whether a frame was missed since last asked.
    pub fn take_missed(&mut self) -> bool {
        std::mem::take(&mut self.missed)
    }

    pub fn update_transparency(&self, _transparent: bool) {}

    pub fn destroy(&self) {}

    /// Lets go of what only drawing needs, until the next draw: the drawables not on screen (20 MB
    /// each at 1440x900) and the textures for paths, groups, blurs and scrolling.
    pub fn rest(&mut self) {
        self.spare = None;
        self.path_texture = None;
        self.group_textures.clear();
        self.blur_textures = None;
        self.resting = true;
        self.set_drawable_size([1, 1]);
    }

    /// (Its layer drops its drawables when their size changes.)
    fn set_drawable_size(&self, size: [u32; 2]) {
        let size = NSSize::new(size[0].into(), size[1].into());
        let _: () = unsafe { msg_send![self.layer, setDrawableSize: size] };
    }

    pub fn draw(&mut self, scene: &Scene) {
        if std::mem::take(&mut self.resting) {
            self.set_drawable_size(self.size);
        }
        let Some(mut backing) = self.backing.take() else {
            return;
        };
        self.draw_window(scene, &mut backing);
        self.backing = Some(backing);
    }

    fn draw_window(&mut self, scene: &Scene, backing: &mut Target) {
        use wgpu::CurrentSurfaceTexture::{Lost, Outdated, Suboptimal, Success};
        let mut texture =
            crate::profile::time("drawable wait", || self.surface.get_current_texture());
        if matches!(texture, Outdated | Lost) {
            self.configure();
            texture = self.surface.get_current_texture();
        }
        let drawable = match texture {
            Success(drawable) | Suboptimal(drawable) => drawable,
            // Hidden: `backing` keeps the last frame drawn, which the next one is compared to.
            _ => {
                self.missed = true;
                return;
            }
        };
        let (shift, damage) = self.damage(scene);
        if crate::profile::enabled() {
            self.print_scene(scene, &damage);
            if let Some(shift) = &shift {
                let (x, y) = (shift.by.x.0, shift.by.y.0);
                eprintln!("[gpuijs profile] shifted by {x}, {y} px");
            }
        }
        let frame = crate::profile::frame_submitted();
        crate::profile::time("encode", || {
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            if let Some(shift) = shift {
                self.shift(&mut encoder, backing, shift);
            }
            self.upload(scene, &damage);
            match &damage {
                Some(areas) => {
                    for area in areas.iter().copied().enumerate() {
                        self.draw_scene(&mut encoder, scene, backing, Some(area));
                    }
                }
                None => self.draw_scene(&mut encoder, scene, backing, None),
            }
            let commands = self.paint_window(&mut encoder, backing, &drawable.texture);
            self.gpu
                .queue
                .submit(commands.into_iter().chain([encoder.finish()]));
            if crate::profile::enabled() || crate::profile::tracking_frames() {
                let done = Arc::new(AtomicBool::new(false));
                let flag = done.clone();
                self.gpu
                    .queue
                    .on_submitted_work_done(move || flag.store(true, Ordering::Release));
                self.gpu.timed.send((done, frame, Instant::now())).ok();
            }
            self.gpu.queue.present(drawable);
        });
        if damage.is_some() && std::env::var_os("GPUIJS_CHECK_DAMAGE").is_some() {
            self.check_damage(scene, backing);
        }
    }

    /// Paints the window with egui: the scene, as a callback over all of it.
    fn paint_window(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        backing: &Target,
        window: &wgpu::Texture,
    ) -> Vec<wgpu::CommandBuffer> {
        let Gpu { device, queue, .. } = self.gpu;
        let all = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(self.size[0] as f32, self.size[1] as f32),
        );
        let input = egui::RawInput {
            screen_rect: Some(all),
            ..Default::default()
        };
        self.egui.begin_pass(input);
        let painter = self.egui.layer_painter(egui::LayerId::background());
        painter.add(egui_wgpu::Callback::new_paint_callback(
            all,
            SceneCallback(backing.read.clone()),
        ));
        let output = self.egui.end_pass();
        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                self.egui_renderer.update_texture(device, queue, *id, delta);
            }
        }
        let jobs = self.egui.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: self.size,
            pixels_per_point: output.pixels_per_point,
        };
        let commands = self
            .egui_renderer
            .update_buffers(device, queue, encoder, &jobs, &screen);
        let view = window.create_view(&Default::default());
        let mut pass = render_pass(encoder, &view, None, clear());
        self.egui_renderer.render(&mut pass, &jobs, &screen);
        drop(pass);
        for id in &output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }
        commands
    }

    fn viewport(&self) -> Size<DevicePixels> {
        size(
            DevicePixels(self.size[0] as i32),
            DevicePixels(self.size[1] as i32),
        )
    }

    /// The areas this frame must draw, in device pixels, `None` for all of it: where a primitive
    /// the last frame drew is gone, a new one is drawn, or two that overlap are drawn in the
    /// other order. Elsewhere the last frame's pixels are this frame's. Frames with groups are
    /// drawn whole. With a `Shift`, the last frame's pixels are first moved by it.
    fn damage(&mut self, scene: &Scene) -> (Option<Shift>, Damage) {
        let atlas_freed = self.atlas.freed();
        let last = self
            .last_frame
            .take()
            .filter(|l| l.atlas_freed == atlas_freed);
        if std::env::var_os("GPUIJS_NO_DAMAGE").is_some() {
            return (None, None);
        }
        let Some(shapes) = shapes(scene) else {
            return (None, None);
        };
        let blurred: Vec<_> = scene
            .backdrops
            .iter()
            .map(|b| b.bounds.intersect(&b.content_mask.bounds))
            .collect();
        let marks = marks(scene);
        let scrolled = last.as_ref().and_then(|last| {
            let (before, now) = (last.marks.as_ref()?, marks.as_ref()?);
            scrolled(
                (&last.scrollers, before),
                (&scene.scrollers, now),
                self.viewport(),
            )
        });
        let damage = match scrolled {
            Some((shift, damage)) => (Some(shift), Some(damage)),
            None => {
                let damage = last.and_then(|last| {
                    damage_since(&last.shapes, &shapes, &blurred, self.viewport())
                });
                (None, damage.map(|d| vec![d]))
            }
        };
        self.last_frame = Some(LastFrame {
            atlas_freed,
            shapes,
            scrollers: scene.scrollers.clone(),
            marks,
        });
        damage
    }

    /// Moves pixels of `backing`: all of it is drawn into `spare`, which takes its place, those of
    /// `shift` moved. (Drawn, not copied: see `Gpu::filled`.)
    fn shift(&mut self, encoder: &mut wgpu::CommandEncoder, backing: &mut Target, shift: Shift) {
        let to = shift.area.intersect(&Bounds::new(
            shift.area.origin + shift.by,
            shift.area.size,
        ));
        let mut spare = self
            .spare
            .take()
            .unwrap_or_else(|| self.gpu.target("spare", self.size));
        let mut pass = render_pass(encoder, &spare.view, None, clear());
        pass.set_bind_group(2, &backing.read, &[]);
        pass.set_pipeline(&self.gpu.window);
        pass.draw(0..6, 0..1);
        if !to.is_empty() {
            let by = [shift.by.x.0, shift.by.y.0, 0, 0];
            pass.set_pipeline(&self.gpu.shift);
            pass.set_bind_group(1, &self.gpu.uniform(&by), &[]);
            pass.set_scissor_rect(
                to.origin.x.0 as u32,
                to.origin.y.0 as u32,
                to.size.width.0 as u32,
                to.size.height.0 as u32,
            );
            pass.draw(0..6, 0..1);
        }
        drop(pass);
        std::mem::swap(backing, &mut spare);
        self.spare = Some(spare);
    }

    /// What the frame draws, with `GPUIJS_PROFILE` set.
    fn print_scene(&self, scene: &Scene, damage: &Damage) {
        let area = |b: &Bounds<ScaledPixels>| b.size.width.0.max(0.) * b.size.height.0.max(0.);
        let screen = self.size[0] as f32 * self.size[1] as f32;
        let overdraw: f32 = scene
            .quads
            .iter()
            .map(|q| area(&q.bounds.intersect(&q.content_mask.bounds)))
            .sum::<f32>()
            / screen;
        eprintln!("[gpuijs profile] quads cover {overdraw:.1}x the window");
        let drawn = damage.as_ref().map_or(1., |areas| {
            let area = |d: &Bounds<DevicePixels>| d.size.width.0 as f32 * d.size.height.0 as f32;
            areas.iter().map(area).sum::<f32>() / screen
        });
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

    /// Puts the frame's primitives on the GPU, in the order `Scene::batches` slices them.
    fn upload(&mut self, scene: &Scene, damage: &Damage) {
        let gpu = self.gpu;
        match damage {
            // The quads clearing the damage go last (see `draw_scene`).
            Some(areas) => {
                let clear = areas.iter().map(|d| {
                    let area = d.map(|p| ScaledPixels(p.0 as f32));
                    Quad {
                        bounds: area,
                        content_mask: crate::ContentMask {
                            bounds: area,
                            ..Default::default()
                        },
                        background: crate::transparent_black().into(),
                        ..Default::default()
                    }
                });
                let quads: Vec<Quad> = scene.quads.iter().cloned().chain(clear).collect();
                self.quads.write(gpu, &quads);
            }
            None => self.quads.write(gpu, &scene.quads),
        }
        self.shadows.write(gpu, &scene.shadows);
        self.underlines.write(gpu, &scene.underlines);
        self.monochrome_sprites
            .write(gpu, &scene.monochrome_sprites);
        self.polychrome_sprites
            .write(gpu, &scene.polychrome_sprites);
        let surfaces: Vec<_> = scene
            .surfaces
            .iter()
            .map(|s| (s.bounds, s.content_mask.clone()))
            .collect();
        self.surfaces.write(gpu, &surfaces);
        if scene.paths.is_empty() {
            return;
        }
        let vertices: Vec<PathVertex> = scene
            .paths
            .iter()
            .zip(0..)
            .flat_map(|(path, fill)| {
                path.vertices.iter().map(move |v| PathVertex {
                    xy: v.xy_position,
                    st: v.st_position,
                    fill,
                })
            })
            .collect();
        self.path_vertices.write(gpu, &vertices);
        let fills: Vec<_> = scene
            .paths
            .iter()
            .map(|p| PathFill {
                bounds: p.clipped_bounds(),
                color: p.color,
            })
            .collect();
        self.path_fills.write(gpu, &fills);
        let sprites: Vec<_> = scene
            .batches()
            .filter_map(|batch| match batch {
                PrimitiveBatch::Paths(paths) => Some(path_areas(paths)),
                _ => None,
            })
            .flatten()
            .collect();
        self.path_sprites.write(gpu, &sprites);
        if self.path_texture.is_none() {
            let samples = gpu.texture(
                "path samples",
                self.size,
                FORMAT,
                // Resolved in the pass that draws it, so on Apple GPUs it takes no memory (83 MB
                // at 1440x900 otherwise).
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TRANSIENT_ATTACHMENT,
            );
            self.path_texture = Some((
                gpu.target("paths", self.size),
                samples.create_view(&Default::default()),
            ));
        }
    }

    /// Draws the scene over all of the window, or in the `n`th area of its damage.
    fn draw_scene(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &Scene,
        backing: &Target,
        area: Option<(usize, Bounds<DevicePixels>)>,
    ) {
        let damage = area.map(|(_, d)| d);
        while self.group_textures.len() < scene.group_depth().min(MAX_GROUP_DEPTH) {
            self.group_textures
                .push(self.gpu.target("group", self.size));
        }
        let blurs = !scene.backdrops.is_empty() || scene.groups_blur();
        if blurs && self.blur_textures.is_none() {
            let half = self.size.map(|v| v.div_ceil(2));
            self.blur_textures =
                Some([self.gpu.target("blur", half), self.gpu.target("blur", half)]);
        }

        let gpu = self.gpu;
        // A group's batches draw into the texture of its nesting level, which is composited into
        // the enclosing group's (or the window's) with the group's effect when they end. Groups
        // nested deeper draw unaffected.
        let level = |depth: usize| match depth.checked_sub(1) {
            Some(d) => &self.group_textures[d],
            None => backing,
        };
        let begin = |encoder: &mut wgpu::CommandEncoder, target: &Target, load| {
            let mut pass = render_pass(encoder, &target.view, None, load);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            if let Some(d) = damage {
                pass.set_scissor_rect(
                    d.origin.x.0 as u32,
                    d.origin.y.0 as u32,
                    d.size.width.0 as u32,
                    d.size.height.0 as u32,
                );
            }
            pass
        };

        let load = if damage.is_some() {
            wgpu::LoadOp::Load
        } else {
            clear()
        };
        let mut pass = Some(begin(encoder, backing, load));
        // Only the damage is drawn, cleared first; the rest keeps the last frame's pixels.
        if let (Some((n, _)), Some(pass)) = (area, &mut pass) {
            let last = (scene.quads.len() + n) as u32;
            draw_instances(pass, &gpu.clear, &self.quads, None, last..last + 1);
        }

        let mut groups: Vec<(usize, GroupEffect)> = Vec::new();
        let mut target = backing;
        let mut backdrops = scene.backdrops.iter().peekable();
        let mut batches = scene.batches().peekable();
        // How many primitives of each kind are drawn.
        let (mut quads, mut shadows, mut underlines, mut monochrome, mut polychrome, mut surfaces) =
            (0, 0, 0, 0, 0, 0);
        let (mut path_vertices, mut path_sprites) = (0, 0);
        loop {
            // Backdrops are drawn between batches, in draw order: each blurs what its group has
            // drawn so far.
            let backdrop_next = match (backdrops.peek(), batches.peek()) {
                (Some(backdrop), Some(batch)) => backdrop.order <= batch.order(),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let backdrop = backdrop_next.then(|| backdrops.next()).flatten();
            let batch = if backdrop.is_none() {
                batches.next()
            } else {
                None
            };
            let Some(order) = backdrop
                .map(|b| b.order)
                .or_else(|| batch.as_ref().map(|b| b.order()))
            else {
                break;
            };
            let mut next: Vec<(usize, GroupEffect)> = scene.groups_at(order).collect();
            next.truncate(MAX_GROUP_DEPTH);
            if next.iter().map(|g| g.0).ne(groups.iter().map(|g| g.0)) {
                drop(pass.take());
                let common = groups
                    .iter()
                    .zip(&next)
                    .take_while(|(a, b)| a.0 == b.0)
                    .count();
                while groups.len() > common {
                    if let Some((_, effect)) = groups.pop() {
                        self.composite_group(
                            encoder,
                            effect,
                            level(groups.len() + 1),
                            level(groups.len()),
                        );
                    }
                }
                // Every level opened here starts out empty.
                let opened = next.len() > groups.len();
                for depth in groups.len() + 1..next.len() {
                    drop(begin(encoder, level(depth), clear()));
                }
                groups = next;
                target = level(groups.len());
                pass = Some(begin(
                    encoder,
                    target,
                    if opened { clear() } else { wgpu::LoadOp::Load },
                ));
            }
            if let Some(backdrop) = backdrop {
                let area = backdrop.bounds.intersect(&backdrop.content_mask.bounds);
                // Away from the damage, its pixels are kept with the rest.
                if damage.is_none_or(|d| d.map(|p| ScaledPixels(p.0 as f32)).intersects(&area)) {
                    pass = None;
                    self.draw_backdrop(encoder, backdrop, target);
                }
                continue;
            }
            let Some(batch) = batch else { break };
            if let PrimitiveBatch::Paths(paths) = &batch {
                pass = None;
                self.draw_paths(encoder, paths, &mut path_vertices);
            }
            let pass = pass.get_or_insert_with(|| begin(encoder, target, wgpu::LoadOp::Load));
            // The next `n` instances.
            let take = |drawn: &mut u32, n: usize| {
                let first = *drawn;
                *drawn += n as u32;
                first..*drawn
            };
            match batch {
                PrimitiveBatch::Shadows(s) => {
                    draw_instances(
                        pass,
                        &gpu.shadows,
                        &self.shadows,
                        None,
                        take(&mut shadows, s.len()),
                    );
                }
                PrimitiveBatch::Quads(q) => {
                    draw_instances(
                        pass,
                        &gpu.quads,
                        &self.quads,
                        None,
                        take(&mut quads, q.len()),
                    );
                }
                PrimitiveBatch::Underlines(u) => {
                    draw_instances(
                        pass,
                        &gpu.underlines,
                        &self.underlines,
                        None,
                        take(&mut underlines, u.len()),
                    );
                }
                PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    sprites,
                } => {
                    let texture = self.atlas.bind_group(texture_id);
                    let range = take(&mut monochrome, sprites.len());
                    draw_instances(
                        pass,
                        &gpu.monochrome_sprites,
                        &self.monochrome_sprites,
                        Some(&texture),
                        range,
                    );
                }
                PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    sprites,
                } => {
                    let texture = self.atlas.bind_group(texture_id);
                    let range = take(&mut polychrome, sprites.len());
                    draw_instances(
                        pass,
                        &gpu.polychrome_sprites,
                        &self.polychrome_sprites,
                        Some(&texture),
                        range,
                    );
                }
                PrimitiveBatch::Paths(paths) => {
                    if let Some((texture, _)) = &self.path_texture {
                        let range = take(&mut path_sprites, path_areas(paths).len());
                        draw_instances(
                            pass,
                            &gpu.path_sprites,
                            &self.path_sprites,
                            Some(&texture.read),
                            range,
                        );
                    }
                }
                PrimitiveBatch::Surfaces(s) => {
                    for surface in s {
                        let range = take(&mut surfaces, 1);
                        if let Some(planes) = self.video_planes(surface) {
                            draw_instances(
                                pass,
                                &gpu.surfaces,
                                &self.surfaces,
                                Some(&planes),
                                range,
                            );
                        }
                    }
                }
            }
        }
        drop(pass);
        while let Some((_, effect)) = groups.pop() {
            self.composite_group(
                encoder,
                effect,
                level(groups.len() + 1),
                level(groups.len()),
            );
        }
    }

    /// Draws a batch of paths, antialiased, into `path_texture`.
    fn draw_paths(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        paths: &[Path<ScaledPixels>],
        drawn: &mut u32,
    ) {
        let first = *drawn;
        *drawn += paths.iter().map(|p| p.vertices.len() as u32).sum::<u32>();
        let Some((texture, samples)) = &self.path_texture else {
            return;
        };
        let mut pass = render_pass(encoder, samples, Some(&texture.view), clear());
        pass.set_pipeline(&self.gpu.paths);
        pass.set_bind_group(0, &self.globals_bind_group, &[]);
        pass.set_bind_group(1, &self.path_fills.bind_group, &[]);
        pass.set_vertex_buffer(0, self.path_vertices.buffer.slice(..));
        pass.draw(first..*drawn, 0..1);
    }

    /// A video frame's luma and chroma planes, copied to textures.
    /// shortcut: a copy per frame (3 MB at 1080p); share the IOSurface if 4K playback needs it.
    fn video_planes(&self, surface: &PaintSurface) -> Option<wgpu::BindGroup> {
        use core_video::pixel_buffer::{
            kCVPixelBufferLock_ReadOnly, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
        };
        let image = &surface.image_buffer;
        if image.get_pixel_format() != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
            log::error!("a video frame isn't in the pixel format asked for");
            return None;
        }
        if image.lock_base_address(kCVPixelBufferLock_ReadOnly) != 0 {
            return None;
        }
        let plane = |index: usize, format: wgpu::TextureFormat| {
            let (width, height) = (
                image.get_width_of_plane(index) as u32,
                image.get_height_of_plane(index) as u32,
            );
            let stride = image.get_bytes_per_row_of_plane(index);
            let start = unsafe { image.get_base_address_of_plane(index) } as *const u8;
            if start.is_null() || width == 0 || height == 0 {
                return None;
            }
            let bytes = unsafe { std::slice::from_raw_parts(start, stride * height as usize) };
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let texture = self.gpu.texture("video", [width, height], format, usage);
            self.gpu.queue.write_texture(
                texture.as_image_copy(),
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: None,
                },
                texture.size(),
            );
            Some(texture.create_view(&Default::default()))
        };
        let planes =
            plane(0, wgpu::TextureFormat::R8Unorm).zip(plane(1, wgpu::TextureFormat::Rg8Unorm));
        image.unlock_base_address(kCVPixelBufferLock_ReadOnly);
        let (luma, chroma) = planes?;
        Some(self.gpu.bind(
            &self.gpu.video_layout,
            &[
                wgpu::BindingResource::TextureView(&luma),
                wgpu::BindingResource::Sampler(&self.gpu.sampler),
                wgpu::BindingResource::TextureView(&chroma),
            ],
        ))
    }

    /// CSS `backdrop-filter: blur()`: replaces `backdrop`'s area of `target` with itself blurred,
    /// mixed in at the backdrop's opacity. Its cost barely grows with the radius: the area is
    /// halved until a few texels of blur remain (each halving one bilinear tap per pixel), blurred
    /// there in two 1-D passes, and stretched back over the box.
    fn draw_backdrop(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        backdrop: &Backdrop,
        target: &Target,
    ) {
        let Some(scratch) = &self.blur_textures else {
            return;
        };
        let [width, height] = self.size.map(|v| v as f32);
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
        let scratch_size = self.size.map(|v| v.div_ceil(2) as f32);
        let mut run = |pipeline: &wgpu::RenderPipeline,
                       blur: &BlurUniform,
                       source: &Target,
                       dest: &Target,
                       composite: bool| {
            // Passes read only the rectangles they wrote, but the texture's rest is another's.
            let mut pass = render_pass(encoder, &dest.view, None, wgpu::LoadOp::Load);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.set_bind_group(1, &self.gpu.uniform(blur), &[]);
            pass.set_bind_group(2, &source.read, &[]);
            if composite {
                let v = backdrop.opacity as f64;
                pass.set_blend_constant(wgpu::Color {
                    r: v,
                    g: v,
                    b: v,
                    a: v,
                });
            }
            pass.draw(0..6, 0..1);
        };

        // Halve the area `levels` times, back and forth between the scratch textures.
        let mut source = target;
        let mut src_origin = [x0, y0];
        let mut src_size = [x1 - x0, y1 - y0];
        let mut src_texture_size = [width, height];
        for level in 0..levels {
            let dst_size = src_size.map(|v| (v / 2.).ceil());
            let p = BlurUniform {
                dst_size,
                target_size: scratch_size,
                src_origin,
                src_size,
                src_texture_size,
                scale: [2., 2.],
                ..Default::default()
            };
            let dest = &scratch[level % 2];
            run(&self.gpu.downsample, &p, source, dest, false);
            source = dest;
            (src_origin, src_size, src_texture_size) = ([0., 0.], dst_size, scratch_size);
        }
        // The rest of the blur, along x into the other texture and along y back.
        let (low, other) = (&scratch[(levels - 1) % 2], &scratch[levels % 2]);
        let p = BlurUniform {
            dst_size: src_size,
            target_size: scratch_size,
            src_size,
            src_texture_size: scratch_size,
            scale: [1., 1.],
            sigma: backdrop_sigma(sigma, levels),
            direction: [1., 0.],
            ..Default::default()
        };
        run(&self.gpu.blur, &p, low, other, false);
        run(
            &self.gpu.blur,
            &BlurUniform {
                direction: [0., 1.],
                ..p
            },
            other,
            low,
            false,
        );

        // Back over the box at full size, inside its corners: the area's top-left pixel corner is
        // the first low texel's.
        let factor = (1usize << levels) as f32;
        let (b, r) = (&backdrop.bounds, &backdrop.corner_radii);
        let p = BlurUniform {
            dst_origin: [x0, y0],
            dst_size: [x1 - x0, y1 - y0],
            target_size: [width, height],
            src_size,
            src_texture_size: scratch_size,
            scale: [1. / factor, 1. / factor],
            bounds: [b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0],
            radii: [
                r.top_left.0,
                r.top_right.0,
                r.bottom_right.0,
                r.bottom_left.0,
            ],
            ..Default::default()
        };
        run(&self.gpu.blur_composite, &p, low, target, true);
    }

    /// Blends a finished group's `pixels` onto `target` at its opacity, through its transform.
    fn composite_group(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        effect: GroupEffect,
        pixels: &Target,
        target: &Target,
    ) {
        let (filter, area) = effect
            .filter
            .unwrap_or((Filter::IDENTITY, Bounds::default()));
        // CSS `filter: blur()`: the group's pixels around the box blurred in place, as a backdrop
        // under its box is.
        if filter.blur > Pixels::ZERO {
            let viewport = Bounds::new(
                Point::default(),
                self.viewport().map(|d| ScaledPixels(d.0 as f32)),
            );
            let blur = Backdrop {
                order: 0,
                bounds: area,
                content_mask: crate::ContentMask {
                    bounds: viewport,
                    ..Default::default()
                },
                corner_radii: Default::default(),
                sigma: ScaledPixels(filter.blur.0),
                opacity: 1.,
            };
            self.draw_backdrop(encoder, &blur, pixels);
        }
        let group = GroupUniform {
            rows: filter.matrix.map(|[r, g, b, a, _]| [r, g, b, a]),
            offset: filter.matrix.map(|row| row[4]),
            transform: effect.transform,
            opacity: effect.opacity,
            pad: 0.,
        };
        let mut pass = render_pass(encoder, &target.view, None, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.gpu.groups);
        pass.set_bind_group(0, &self.globals_bind_group, &[]);
        pass.set_bind_group(1, &self.gpu.uniform(&group), &[]);
        pass.set_bind_group(2, &pixels.read, &[]);
        pass.draw(0..6, 0..1);
    }

    /// `GPUIJS_CHECK_DAMAGE`: draws the frame just drawn in part whole, into a spare texture, and
    /// reports pixels that differ.
    fn check_damage(&mut self, scene: &Scene, backing: &Target) {
        let Gpu { device, queue, .. } = self.gpu;
        let whole = self.gpu.target("whole", self.size);
        let mut encoder = device.create_command_encoder(&Default::default());
        self.upload(scene, &None);
        self.draw_scene(&mut encoder, scene, &whole, None);
        // (Copied rows are a multiple of 256 bytes.)
        let stride = (self.size[0] * 4).next_multiple_of(256);
        let buffers = [&backing.texture, &whole.texture].map(|texture| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("check"),
                size: stride as u64 * self.size[1] as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            };
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout,
                },
                texture.size(),
            );
            buffer
        });
        queue.submit([encoder.finish()]);
        for buffer in &buffers {
            buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        }
        if device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
            return;
        }
        let (Ok(a), Ok(b)) = (
            buffers[0].slice(..).get_mapped_range(),
            buffers[1].slice(..).get_mapped_range(),
        ) else {
            return;
        };
        let (mut differ, mut most) = (0, 0);
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for (y, (a, b)) in (0..).zip(a.chunks(stride as usize).zip(b.chunks(stride as usize))) {
            for (x, (p, q)) in (0..self.size[0]).zip(a.chunks(4).zip(b.chunks(4))) {
                if p != q {
                    differ += 1;
                    most = p
                        .iter()
                        .zip(q)
                        .map(|(p, q)| p.abs_diff(*q))
                        .fold(most, u8::max);
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        if differ > 0 {
            eprintln!(
                "[gpuijs damage] {differ} pixels differ from a whole redraw (by {most} at most), in x {x0}..={x1}, y {y0}..={y1}"
            );
        }
    }
}

fn clear() -> wgpu::LoadOp<wgpu::Color> {
    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
}

fn render_pass(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    resolve_target: Option<&wgpu::TextureView>,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'static> {
    let store = if resolve_target.is_some() {
        wgpu::StoreOp::Discard
    } else {
        wgpu::StoreOp::Store
    };
    encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target,
                ops: wgpu::Operations { load, store },
                depth_slice: None,
            })],
            ..Default::default()
        })
        .forget_lifetime()
}

fn draw_instances(
    pass: &mut wgpu::RenderPass<'static>,
    pipeline: &wgpu::RenderPipeline,
    instances: &Instances,
    texture: Option<&wgpu::BindGroup>,
    range: std::ops::Range<u32>,
) {
    pass.set_pipeline(pipeline);
    pass.set_bind_group(1, &instances.bind_group, &[]);
    if let Some(texture) = texture {
        pass.set_bind_group(2, texture, &[]);
    }
    pass.draw(0..6, range);
}

/// What a batch of paths copies from the texture they are drawn into. Each pixel must be copied
/// once, in case of transparent paths: paths of one draw order don't overlap, so each its bounds;
/// otherwise one area around all.
fn path_areas(paths: &[Path<ScaledPixels>]) -> Vec<Bounds<ScaledPixels>> {
    let areas = paths.iter().map(|p| p.clipped_bounds());
    if paths.first().map(|p| p.order) == paths.last().map(|p| p.order) {
        return areas.collect();
    }
    areas.reduce(|a, b| a.union(&b)).into_iter().collect()
}

/// How many times a blur of standard deviation `sigma` (device pixels) halves its area first:
/// until about 3 texels of blur are left, enough for a smooth Gaussian. At least once (the scratch
/// textures are half size), at most 6 times.
fn backdrop_levels(sigma: f32) -> usize {
    (sigma / 3.).log2().floor().clamp(1., 6.) as usize
}

/// The blur left to do after `levels` halvings, in texels of that size. The 2x2 averages together
/// are a box `n = 2^levels` pixels wide, whose variance (n² - 1) / 12 comes off the total.
fn backdrop_sigma(sigma: f32, levels: usize) -> f32 {
    let n = (1usize << levels) as f32;
    ((sigma * sigma - (n * n - 1.) / 12.).max(0.) / (n * n))
        .sqrt()
        .max(0.5)
}
