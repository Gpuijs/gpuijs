//! Which part of the window a frame must draw: a frame draws over the last one's pixels, only where
//! it differs.

use crate::{
    Bounds, ContentMask, DevicePixels, Point, ScaledPixels, Scene, Size, TransformationMatrix,
    point, size,
};
use std::{
    mem,
    sync::atomic::{AtomicU64, Ordering},
};

/// A primitive: what it draws (all but its draw order, hashed), when it is drawn, and the area it
/// paints. Lists are sorted by look, then when drawn.
pub(super) type Shape = (u64, Drawn, Bounds<ScaledPixels>);

/// When a primitive is drawn: by order, then kind (as `Scene::batches` draws them). Primitives
/// that overlap never share an order, but a text line's glyphs (drawn in one layer).
pub(super) type Drawn = (u32, u8);

/// A 64-bit hash of `bytes` (a multiple of 4 long), word by word (FxHash's step, then a finalizer).
pub(super) fn hash_words(mut h: u64, bytes: &[u8]) -> u64 {
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        let word = u64::from_ne_bytes(c.try_into().unwrap_or_default());
        h = (h.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    for c in chunks.remainder().chunks(4) {
        let mut word = [0u8; 4];
        word[..c.len()].copy_from_slice(c);
        h = (h.rotate_left(5) ^ u32::from_ne_bytes(word) as u64)
            .wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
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

pub(super) fn bytes_of<T>(value: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, mem::size_of::<T>()) }
}

/// The look of a video, whose buffers are reused for other pictures: new every frame.
pub(super) fn never_same() -> u64 {
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    hash_words(6, &SHOWN.fetch_add(1, Ordering::Relaxed).to_ne_bytes())
}

/// Tiles the order check (see `reordered`) runs in, in device pixels.
const DAMAGE_TILE: f32 = 256.;

/// What each primitive of `scene` draws (see `Shape`); `None` with groups, which aren't followed.
pub(super) fn shapes(scene: &Scene) -> Option<Vec<Shape>> {
    if scene.group_count() > 0 {
        return None;
    }
    let cut = |b: Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>| b.intersect(&mask.bounds);
    let mut list: Vec<Shape> = Vec::with_capacity(scene.len());
    list.extend(scene.shadows.iter().map(|s| {
        // Its blur reaches 3 sigma out; an inset one paints its clip.
        let reach = s
            .bounds
            .dilate(ScaledPixels(s.blur_radius.0 * 3. + 1.))
            .union(&s.clip_bounds);
        (look_of(0, s), (s.order, 0), cut(reach, &s.content_mask))
    }));
    list.extend(
        scene
            .quads
            .iter()
            .map(|q| (look_of(1, q), (q.order, 1), cut(q.bounds, &q.content_mask))),
    );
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
        for part in [
            bytes_of(&i.opacity),
            bytes_of(&i.bounds),
            bytes_of(&i.content_mask),
            bytes_of(&i.corner_radii),
            bytes_of(&i.tile),
        ] {
            h = hash_words(h, part);
        }
        (h, (i.order, 5), cut(i.bounds, &i.content_mask))
    }));
    list.extend(scene.paths.iter().map(|p| {
        let mut h = 2;
        for part in [
            bytes_of(&p.bounds),
            bytes_of(&p.content_mask),
            bytes_of(&p.color),
        ] {
            h = hash_words(h, part);
        }
        for v in &p.vertices {
            h = hash_words(h, bytes_of(v));
        }
        (h, (p.order, 2), cut(p.bounds, &p.content_mask))
    }));
    list.extend(scene.backdrops.iter().map(|b| {
        let mut h = 7;
        for part in [
            bytes_of(&b.bounds),
            bytes_of(&b.content_mask),
            bytes_of(&b.corner_radii),
            bytes_of(&b.sigma),
            bytes_of(&b.opacity),
        ] {
            h = hash_words(h, part);
        }
        (h, (b.order, 0), cut(b.bounds, &b.content_mask))
    }));
    list.extend(
        scene
            .surfaces
            .iter()
            .map(|s| (never_same(), (s.order, 6), cut(s.bounds, &s.content_mask))),
    );
    list.sort_unstable_by_key(|&(look, drawn, _)| (look, drawn));
    Some(list)
}

/// Kept primitives (when drawn now, when drawn last, area) drawn in another order than last frame:
/// the areas to draw again, into `add`.
pub(super) fn reordered(
    kept: impl Iterator<Item = (Drawn, Drawn, Bounds<ScaledPixels>)>,
    viewport: Size<DevicePixels>,
    mut add: impl FnMut(Bounds<ScaledPixels>),
) {
    let (columns, rows) = (
        ((viewport.width.0 as f32 / DAMAGE_TILE).ceil() as usize).max(1),
        ((viewport.height.0 as f32 / DAMAGE_TILE).ceil() as usize).max(1),
    );
    // By the tiles they touch: (tile, when drawn now, when drawn last, area).
    let mut tiled: Vec<(u32, Drawn, Drawn, Bounds<ScaledPixels>)> =
        Vec::with_capacity(kept.size_hint().0 * 2);
    for (now, before, area) in kept {
        if area.size.width.0 <= 0. || area.size.height.0 <= 0. {
            continue;
        }
        let tile = |v: f32, n: usize| ((v / DAMAGE_TILE).max(0.) as usize).min(n - 1);
        let (x0, x1) = (
            tile(area.origin.x.0, columns),
            tile(area.origin.x.0 + area.size.width.0, columns),
        );
        let (y0, y1) = (
            tile(area.origin.y.0, rows),
            tile(area.origin.y.0 + area.size.height.0, rows),
        );
        for y in y0..=y1 {
            for x in x0..=x1 {
                tiled.push(((y * columns + x) as u32, now, before, area));
            }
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
                    point(
                        ScaledPixels((tile as usize % columns) as f32 * DAMAGE_TILE),
                        ScaledPixels((tile as usize / columns) as f32 * DAMAGE_TILE),
                    ),
                    size(ScaledPixels(DAMAGE_TILE), ScaledPixels(DAMAGE_TILE)),
                );
                add(area.intersect(&at));
            }
            _ => latest = Some((tile, before)),
        }
    }
}

/// The area a frame drawing `list` must draw over one that drew `last`, `None` for all of it.
/// `blurred` are the areas the frame blurs what is behind of: each is drawn whole or not at all.
pub(super) fn damage_since(
    last: &[Shape],
    list: &[Shape],
    blurred: &[Bounds<ScaledPixels>],
    viewport: Size<DevicePixels>,
) -> Option<Bounds<DevicePixels>> {
    let mut damage: Option<Bounds<ScaledPixels>> = None;
    let mut add = |area: Bounds<ScaledPixels>| {
        if area.size.width.0 > 0. && area.size.height.0 > 0. {
            damage = Some(damage.map_or(area, |d| d.union(&area)));
        }
    };
    // Kept primitives: when drawn now, when drawn last, area.
    let mut kept: Vec<(Drawn, Drawn, Bounds<ScaledPixels>)> = Vec::with_capacity(list.len());
    // The k-th primitive drawing a look (in draw order) is the last frame's k-th.
    let (mut i, mut j) = (0, 0);
    while i < last.len() || j < list.len() {
        match (last.get(i), list.get(j)) {
            (Some(before), Some(now)) if before.0 == now.0 => {
                kept.push((now.1, before.1, now.2));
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
    reordered(kept.into_iter(), viewport, &mut add);
    // Nothing changed: a pixel is drawn (a scissor can't be empty).
    let pixel = Bounds::new(Point::default(), size(DevicePixels(1), DevicePixels(1)));
    let Some(mut d) = damage else {
        return Some(pixel);
    };
    // A blur reads its whole area, and only it. (Reaching one may reach another.)
    let near = |d: &Bounds<ScaledPixels>| d.dilate(ScaledPixels(2.));
    while let Some(b) = blurred.iter().find(|b| {
        b.size.width.0 > 0. && b.size.height.0 > 0. && b.intersects(&near(&d)) && d.union(b) != d
    }) {
        d = d.union(b);
    }
    // Whole device pixels around it, a pixel more for antialiasing.
    let x0 = (d.origin.x.0.floor() as i32 - 1).max(0);
    let y0 = (d.origin.y.0.floor() as i32 - 1).max(0);
    let x1 = ((d.origin.x.0 + d.size.width.0).ceil() as i32 + 1).min(viewport.width.0);
    let y1 = ((d.origin.y.0 + d.size.height.0).ceil() as i32 + 1).min(viewport.height.0);
    if x1 <= x0 || y1 <= y0 {
        return Some(pixel);
    }
    let d = Bounds::new(
        point(DevicePixels(x0), DevicePixels(y0)),
        size(DevicePixels(x1 - x0), DevicePixels(y1 - y0)),
    );
    // Most of the window: drawn whole, without the clear.
    let area = |s: Size<DevicePixels>| s.width.0 as i64 * s.height.0 as i64;
    (area(d.size) * 10 <= area(viewport) * 7).then_some(d)
}

#[cfg(test)]
mod damage_tests {
    use super::*;
    use crate::{Corners, Edges, Hsla, Quad, px};

    fn quad(x: f32, y: f32, w: f32, h: f32, color: Hsla) -> Quad {
        let bounds = Bounds::new(
            point(ScaledPixels(x), ScaledPixels(y)),
            size(ScaledPixels(w), ScaledPixels(h)),
        );
        let screen = Bounds::new(
            Point::default(),
            size(ScaledPixels(1000.), ScaledPixels(1000.)),
        );
        Quad {
            bounds,
            content_mask: ContentMask {
                bounds: screen,
                corner_radii: Corners::default(),
            },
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
        let a = frame(&[
            page.clone(),
            quad(10., 10., 50., 50., red),
            quad(500., 500., 50., 50., red),
        ]);
        // Unchanged: a pixel.
        let b = frame(&[
            page.clone(),
            quad(10., 10., 50., 50., red),
            quad(500., 500., 50., 50., red),
        ]);
        assert_eq!(
            damage_since(&a, &b, &[], viewport).unwrap().size,
            size(DevicePixels(1), DevicePixels(1))
        );
        // A recolored quad: its area (and a pixel around it).
        let c = frame(&[
            page.clone(),
            quad(10., 10., 50., 50., blue),
            quad(500., 500., 50., 50., red),
        ]);
        let d = damage_since(&a, &c, &[], viewport).unwrap();
        assert_eq!(
            (d.origin.x.0, d.origin.y.0, d.size.width.0, d.size.height.0),
            (9, 9, 52, 52)
        );
        // Next to a blur: the blur's area too; away from it, not.
        let at = |x: f32| {
            Bounds::new(
                point(ScaledPixels(x), ScaledPixels(0.)),
                size(ScaledPixels(100.), ScaledPixels(100.)),
            )
        };
        let d = damage_since(&a, &c, &[at(0.), at(600.)], viewport).unwrap();
        assert_eq!(
            (d.origin.x.0, d.origin.y.0, d.size.width.0, d.size.height.0),
            (0, 0, 101, 101)
        );
        // A removed quad: where it was.
        let e = frame(&[page.clone(), quad(500., 500., 50., 50., red)]);
        let d = damage_since(&a, &e, &[], viewport).unwrap();
        assert_eq!((d.origin.x.0, d.origin.y.0), (9, 9));
        // Two overlapping quads swapping order: their overlap.
        let f = frame(&[
            page.clone(),
            quad(100., 100., 50., 50., red),
            quad(120., 120., 50., 50., blue),
        ]);
        let g = frame(&[
            page.clone(),
            quad(120., 120., 50., 50., blue),
            quad(100., 100., 50., 50., red),
        ]);
        let d = damage_since(&f, &g, &[], viewport).unwrap();
        assert!(
            d.origin.x.0 <= 120 && d.origin.x.0 + d.size.width.0 >= 150,
            "{d:?}"
        );
        // A quad added under others that overlap it shifts their orders, but nothing else moves.
        let h = frame(&[
            page.clone(),
            quad(300., 300., 20., 20., red),
            quad(10., 10., 50., 50., blue),
        ]);
        let i = frame(&[
            page.clone(),
            quad(300., 300., 20., 20., red),
            quad(10., 10., 50., 50., red),
            quad(10., 10., 50., 50., blue),
        ]);
        let d = damage_since(&h, &i, &[], viewport).unwrap();
        assert_eq!(
            (d.origin.x.0, d.origin.y.0, d.size.width.0, d.size.height.0),
            (9, 9, 52, 52)
        );
    }
}
