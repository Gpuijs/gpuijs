use gpui::{Bounds, Pixels, Point, TransformationMatrix, point, px};

/// The axis-aligned viewport rectangle that contains the transformed box.
pub(crate) fn viewport_bounds(
    bounds: Bounds<Pixels>,
    transform: Option<TransformationMatrix>,
) -> Bounds<Pixels> {
    let Some(matrix) = transform else {
        return bounds;
    };
    let top_left = matrix.apply(bounds.origin);
    let [[a, b], [c, d]] = matrix.rotation_scale;
    let (ax, bx) = (
        px(a * f32::from(bounds.size.width)),
        px(b * f32::from(bounds.size.height)),
    );
    let (cy, dy) = (
        px(c * f32::from(bounds.size.width)),
        px(d * f32::from(bounds.size.height)),
    );
    let zero = px(0.0);
    Bounds::from_corners(
        top_left + point(ax.min(zero) + bx.min(zero), cy.min(zero) + dy.min(zero)),
        top_left + point(ax.max(zero) + bx.max(zero), cy.max(zero) + dy.max(zero)),
    )
}

/// Converts a viewport point to the coordinates used to lay out this element.
pub(crate) fn layout_position(
    point: Point<Pixels>,
    transform: Option<TransformationMatrix>,
) -> Option<Point<Pixels>> {
    match transform {
        None => Some(point),
        Some(matrix) => Some(matrix.inverse()?.apply(point)),
    }
}
