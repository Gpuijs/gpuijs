use super::renderer::Gpu;
use crate::collections::FxHashMap;
use crate::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, PlatformAtlas,
    Point, Size, platform::AtlasTextureList,
};
use anyhow::{Context as _, Result};
use etagere::BucketedAtlasAllocator;
use objc2_metal::{MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLTexture};
use parking_lot::Mutex;
use std::{borrow::Cow, ptr::NonNull};
use wgpu::hal::api::Metal;

pub(crate) struct EguiAtlas(Mutex<EguiAtlasState>);

impl EguiAtlas {
    pub(super) fn new(gpu: &'static Gpu) -> Self {
        EguiAtlas(Mutex::new(EguiAtlasState {
            gpu,
            monochrome_textures: Default::default(),
            polychrome_textures: Default::default(),
            tiles_by_key: Default::default(),
            freed: 0,
        }))
    }

    /// how many textures were freed (see `EguiAtlasState::freed`).
    pub(crate) fn freed(&self) -> u64 {
        self.0.lock().freed
    }

    /// The bind group drawing sprites from texture `id`.
    pub(super) fn bind_group(&self, id: AtlasTextureId) -> wgpu::BindGroup {
        self.0.lock().texture(id).bind_group.clone()
    }
}

struct EguiAtlasState {
    gpu: &'static Gpu,
    monochrome_textures: AtlasTextureList<EguiAtlasTexture>,
    polychrome_textures: AtlasTextureList<EguiAtlasTexture>,
    tiles_by_key: FxHashMap<AtlasKey, AtlasTile>,
    /// textures freed so far: a later one may take a freed one's id, so the same
    /// tile then shows other pixels (see `super::damage`).
    freed: u64,
}

impl PlatformAtlas for EguiAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        let mut lock = self.0.lock();
        if let Some(tile) = lock.tiles_by_key.get(key) {
            Ok(Some(tile.clone()))
        } else {
            let Some((size, bytes)) = build()? else {
                return Ok(None);
            };
            let tile = lock
                .allocate(size, key.texture_kind())
                .context("failed to allocate")?;
            let texture = lock.texture(tile.texture_id);
            texture.upload(tile.bounds, &bytes);
            lock.tiles_by_key.insert(key.clone(), tile.clone());
            Ok(Some(tile))
        }
    }

    fn remove(&self, key: &AtlasKey) {
        let mut lock = self.0.lock();
        let Some(id) = lock.tiles_by_key.get(key).map(|v| v.texture_id) else {
            return;
        };

        let textures = match id.kind {
            AtlasTextureKind::Monochrome => &mut lock.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut lock.polychrome_textures,
        };

        let Some(texture_slot) = textures
            .textures
            .iter_mut()
            .find(|texture| texture.as_ref().is_some_and(|v| v.id == id))
        else {
            return;
        };

        if let Some(mut texture) = texture_slot.take() {
            texture.decrement_ref_count();

            if texture.is_unreferenced() {
                textures.free_list.push(id.index as usize);
                lock.tiles_by_key.remove(key);
                lock.freed += 1;
            } else {
                *texture_slot = Some(texture);
            }
        }
    }
}

impl EguiAtlasState {
    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
    ) -> Option<AtlasTile> {
        {
            let textures = match texture_kind {
                AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
                AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
            };

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind);
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
    ) -> &mut EguiAtlasTexture {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(1024),
            height: DevicePixels(1024),
        };
        // Max texture size on all modern Apple GPUs. Anything bigger than that crashes in validateWithDevice.
        const MAX_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(16384),
            height: DevicePixels(16384),
        };
        let size = min_size.min(&MAX_ATLAS_SIZE).max(&DEFAULT_ATLAS_SIZE);
        let texture = self.gpu.cpu_texture(
            [size.width.0 as u32, size.height.0 as u32],
            match kind {
                AtlasTextureKind::Monochrome => {
                    (wgpu::TextureFormat::R8Unorm, MTLPixelFormat::R8Unorm)
                }
                AtlasTextureKind::Polychrome => {
                    (wgpu::TextureFormat::Bgra8Unorm, MTLPixelFormat::BGRA8Unorm)
                }
            },
        );
        let bind_group = self
            .gpu
            .read_texture(&texture.create_view(&Default::default()));

        let texture_list = match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        };

        let index = texture_list.free_list.pop();

        let atlas_texture = EguiAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            allocator: etagere::BucketedAtlasAllocator::new(size.into()),
            texture,
            bind_group,
            live_atlas_keys: 0,
        };

        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list.textures.get_mut(ix)
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list.textures.last_mut()
        }
        .unwrap()
        .as_mut()
        .unwrap()
    }

    fn texture(&self, id: AtlasTextureId) -> &EguiAtlasTexture {
        let textures = match id.kind {
            crate::AtlasTextureKind::Monochrome => &self.monochrome_textures,
            crate::AtlasTextureKind::Polychrome => &self.polychrome_textures,
        };
        textures[id.index as usize].as_ref().unwrap()
    }
}

struct EguiAtlasTexture {
    id: AtlasTextureId,
    allocator: BucketedAtlasAllocator,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    live_atlas_keys: u32,
}

impl EguiAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(size.into())?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            bounds: Bounds {
                origin: allocation.rectangle.min.into(),
                size,
            },
            padding: 0,
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn upload(&self, bounds: Bounds<DevicePixels>, bytes: &[u8]) {
        let (width, height) = (bounds.size.width.0 as u32, bounds.size.height.0 as u32);
        if width == 0 || height == 0 {
            return;
        }
        let row = width * self.texture.format().block_copy_size(None).unwrap_or(4);
        assert!(bytes.len() >= (row * height) as usize);
        let region = MTLRegion {
            origin: MTLOrigin {
                x: bounds.origin.x.0 as usize,
                y: bounds.origin.y.0 as usize,
                z: 0,
            },
            size: MTLSize {
                width: width as usize,
                height: height as usize,
                depth: 1,
            },
        };
        let start = NonNull::from(bytes).cast();
        // Written by the CPU: `Queue::write_texture` copies on the GPU (see `Gpu::filled`). The
        // allocator keeps the tile inside the texture.
        unsafe {
            let texture = self.texture.as_hal::<Metal>().expect("Metal draws");
            texture
                .raw_handle()
                .replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, start, row as usize);
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    fn is_unreferenced(&mut self) -> bool {
        self.live_atlas_keys == 0
    }
}

impl From<Size<DevicePixels>> for etagere::Size {
    fn from(size: Size<DevicePixels>) -> Self {
        etagere::Size::new(size.width.into(), size.height.into())
    }
}

impl From<etagere::Point> for Point<DevicePixels> {
    fn from(value: etagere::Point) -> Self {
        Point {
            x: DevicePixels::from(value.x),
            y: DevicePixels::from(value.y),
        }
    }
}

impl From<etagere::Size> for Size<DevicePixels> {
    fn from(size: etagere::Size) -> Self {
        Size {
            width: DevicePixels::from(size.width),
            height: DevicePixels::from(size.height),
        }
    }
}

impl From<etagere::Rectangle> for Bounds<DevicePixels> {
    fn from(rectangle: etagere::Rectangle) -> Self {
        Bounds {
            origin: rectangle.min.into(),
            size: rectangle.size().into(),
        }
    }
}
