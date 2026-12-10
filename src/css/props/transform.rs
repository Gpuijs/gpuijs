use gpui::{AbsoluteLength, DefiniteLength, Point, point, px};
use lightningcss::properties::transform::{Transform, TransformList};
use lightningcss::values::length::LengthPercentage;
use lightningcss::values::position::PositionComponent;

use crate::css::warn_once;

use super::Lp;
use super::lengths::parts_length;
use super::{Builder, number};

/// One axis of `transform-origin`; `far` tells the right/bottom keyword from left/top.
pub(super) fn origin_axis<S>(
    b: &Builder<'_>,
    c: &PositionComponent<S>,
    far: impl Fn(&S) -> bool,
) -> Option<Lp> {
    match c {
        PositionComponent::Center => Some(Lp::Fraction(0.5)),
        PositionComponent::Length(l) => b.lp(l),
        PositionComponent::Side { side, offset } => {
            match (far(side), offset.as_ref().map(|o| b.lp(o))) {
                (false, None) => Some(Lp::Px(0.0)),
                (false, Some(o)) => o,
                (true, None) => Some(Lp::Fraction(1.0)),
                (true, Some(Some(Lp::Fraction(f)))) => Some(Lp::Fraction(1.0 - f)),
                (true, Some(_)) => {
                    warn_once("transform-origin offset in px from the right or bottom");
                    Some(Lp::Fraction(1.0))
                }
            }
        }
    }
}

/// The winning `transform` list's linear matrix, its unwrapped rotation when the list preserves
/// one (a spinner's 360deg), and the old approximate parts used only when the matrix is singular.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TransformParts {
    matrix: Linear,
    winding: Option<f32>,
    rotate: Option<f32>,
    scale: Option<Point<f32>>,
    skew: Point<f32>,
    translations: Vec<TransformTranslation>,
}

/// One translate function's offsets and the transform-list matrix accumulated before it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TransformTranslation {
    prefix: Linear,
    fraction: (f32, f32),
    pixels: (f32, f32),
}

/// The linear part of a 2D affine transform: x' = a·x + c·y, y' = b·x + d·y.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Linear {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
}

impl Linear {
    const IDENTITY: Self = Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0 };

    fn rotate(deg: f32) -> Self {
        let (sin, cos) = deg.to_radians().sin_cos();
        Self { a: cos, b: sin, c: -sin, d: cos }
    }

    fn scale(x: f32, y: f32) -> Self {
        Self { a: x, b: 0.0, c: 0.0, d: y }
    }

    fn skew(x: f32, y: f32) -> Self {
        Self { a: 1.0, b: y.to_radians().tan(), c: x.to_radians().tan(), d: 1.0 }
    }

    /// `self · rhs`, applied to a point as `self(rhs(p))` in matrix multiplication order.
    fn multiply(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
        }
    }

    fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y, self.b * x + self.d * y)
    }

    fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        (det.abs() > 1e-12).then(|| Self {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
        })
    }

    fn is_identity(self) -> bool {
        self.approx(Self::IDENTITY)
    }

    fn approx(self, other: Self) -> bool {
        (self.a - other.a).abs() < 1e-5
            && (self.b - other.b).abs() < 1e-5
            && (self.c - other.c).abs() < 1e-5
            && (self.d - other.d).abs() < 1e-5
    }
}

/// x/y lengths from (fraction, px) pairs.
fn length_pair(fractions: (f32, f32), pixels: (f32, f32)) -> (DefiniteLength, DefiniteLength) {
    (
        parts_length(fractions.0, pixels.0),
        parts_length(fractions.1, pixels.1),
    )
}

fn is_zero_length(l: DefiniteLength) -> bool {
    match l {
        DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => p == px(0.0),
        DefiniteLength::Absolute(AbsoluteLength::Rems(r)) => r.0 == 0.0,
        DefiniteLength::Fraction(f) => f == 0.0,
        DefiniteLength::Calc(f, p) => f == 0.0 && p == px(0.0),
        DefiniteLength::Expr(_) => false,
    }
}

fn scale_by(scale: &mut Option<Point<f32>>, x: f32, y: f32) {
    let s = scale.get_or_insert(point(1.0, 1.0));
    *s = point(s.x * x, s.y * y);
}

/// A 2D matrix's linear part as the rotate, x-skew and scale the renderer composes. `None`
/// when the matrix is singular: those collapse axes in ways the decomposition can't represent.
fn matrix_parts(a: f32, b: f32, c: f32, d: f32) -> Option<(f32, f32, Point<f32>)> {
    if ![a, b, c, d].into_iter().all(f32::is_finite) {
        return None;
    }
    let sx = a.hypot(b);
    if sx <= 1e-6 {
        return None;
    }
    let (cos, sin) = (a / sx, b / sx);
    let sy = -sin * c + cos * d;
    if sy.abs() <= 1e-6 {
        return None;
    }
    let kx = (cos * c + sin * d) / sy;
    let skew = kx.atan().to_degrees();
    let rotate = b.atan2(a).to_degrees();
    Some((rotate, skew, point(sx, sy)))
}

impl Builder<'_> {
    /// A translate, plus the px part of any axis that mixes a percentage and a length.
    pub(super) fn translation(
        &self,
        x: &LengthPercentage,
        y: &LengthPercentage,
    ) -> (Option<Point<DefiniteLength>>, Option<Point<gpui::Pixels>>) {
        if let (Some(x), Some(y)) = (self.lp_exact(x), self.lp_exact(y)) {
            return (Some(point(x.into(), y.into())), None);
        }
        // Each axis as `fraction * size + px`, which layout adds back together.
        let (Some((xf, xp)), Some((yf, yp))) = (self.lp_parts(x), self.lp_parts(y)) else {
            return (None, None);
        };
        let f = DefiniteLength::Fraction;
        (Some(point(f(xf), f(yf))), Some(point(px(xp), px(yp))))
    }

    /// A position along an axis as a fraction of the room left; px offsets would need its size.
    pub(super) fn fraction(&self, at: Option<Lp>) -> f32 {
        match at {
            Some(Lp::Fraction(f)) => f,
            Some(Lp::Px(0.0)) | None => 0.0,
            Some(Lp::Px(_)) => {
                warn_once("object-position or background-position in px (using the start)");
                0.0
            }
        }
    }

    pub(super) fn finish_transform(&mut self) {
        // `none` in a keyframe is an explicit reset (it interpolates as the zero value), so there
        // it counts as set; in a base style it is simply no transform. Keyframes are built with
        // `keyframe` true (see cascade's animation resolution).
        let rotate_explicit = self.rotate_property.is_some() || (self.keyframe && self.rotate_none);
        let scale_explicit = self.scale_property.is_some() || (self.keyframe && self.scale_none);
        // Independent transforms compose in the order translate, rotate, scale, then the
        // `transform` list. Their linear parts are matrices; keep the independent product apart
        // from the winning transform list until here because declaration order between different
        // properties does not change that order.
        let individual = self
            .rotate_property
            .map_or(Linear::IDENTITY, Linear::rotate)
            .multiply(
                self.scale_property
                    .map_or(Linear::IDENTITY, |s| Linear::scale(s.x, s.y)),
            );
        let transform = self.transform_parts.as_ref();

        // Translations recorded inside `transform` sit wherever their function appeared in the
        // list. The independent linear transform is outside the whole list, so it transforms even
        // a first `translate()` or a matrix's x/y translation. Fold the resulting final offsets
        // with the independent `translate` property; Taffy resolves Calc as fraction×size + px.
        let mut sum_px = (0.0, 0.0);
        let mut sum_frac = (0.0, 0.0);
        let mut after_frac = (0.0, 0.0);
        if let Some(t) = transform {
            for translation in &t.translations {
                let prefix = individual.multiply(translation.prefix);
                let (tx, ty) = prefix.apply(translation.pixels.0, translation.pixels.1);
                sum_px = (sum_px.0 + tx, sum_px.1 + ty);
                let (x, y) = translation.fraction;
                if x == 0.0 && y == 0.0 {
                    continue;
                }
                if prefix.b.abs() < 1e-5 && prefix.c.abs() < 1e-5 {
                    // A diagonal prefix (identity or pure scales) keeps the percentage axis-aligned;
                    // fold it into the final offset, scaled by the prefix.
                    sum_frac = (sum_frac.0 + prefix.a * x, sum_frac.1 + prefix.d * y);
                } else if translation.prefix.approx(t.matrix) {
                    // After the whole linear transform it moves along the transformed axes.
                    after_frac = (after_frac.0 + x, after_frac.1 + y);
                } else if let Some(inverse) = t.matrix.inverse() {
                    // The independent linear cancels in final^-1 · prefix, so use transform-only
                    // matrices here: after_frac is re-transformed by the full final linear later.
                    let q = inverse.multiply(translation.prefix);
                    if q.c.abs() < 1e-5 && q.b.abs() < 1e-5 {
                        after_frac = (after_frac.0 + q.a * x, after_frac.1 + q.d * y);
                    } else {
                        // shortcut: a percentage through a partly-rotating intermediate matrix
                        // mixes width with height, which DefiniteLength can't express.
                        after_frac = (after_frac.0 + x, after_frac.1 + y);
                    }
                } else {
                    after_frac = (after_frac.0 + x, after_frac.1 + y);
                }
            }
        }
        let parts = |i: usize| {
            (
                self.translate_property[i].0 + [sum_frac.0, sum_frac.1][i],
                self.translate_property[i].1 + [sum_px.0, sum_px.1][i],
            )
        };
        let (x, y) = (parts(0), parts(1));
        let (x, y) = length_pair((x.0, y.0), (x.1, y.1));
        self.s.translate = match (is_zero_length(x), is_zero_length(y)) {
            // An explicitly set zero still matters in a keyframe: `None` would read as absent
            // there and the element's base translate would show through again.
            (true, true) if !self.translate_seen => None,
            _ => Some(point(x, y)),
        };
        self.s.translate_px = None;
        // A translate in % following a rotation (sonner's `rotate(30deg) translate(146%)`) is
        // resolved against the laid-out size when painting.
        self.s.translate_after = match length_pair(after_frac, (0.0, 0.0)) {
            (x, y) if is_zero_length(x) && is_zero_length(y) => None,
            (x, y) => Some(point(x, y)),
        };

        // Multiply the linear matrices exactly, then use the same rotate/x-skew/scale
        // decomposition matrix() uses. A later value of either property replaces only that
        // property because each is tracked apart until here.
        let linear = transform.map_or(individual, |t| individual.multiply(t.matrix));
        let exact = matrix_parts(linear.a, linear.b, linear.c, linear.d);
        let winding = self.rotate_property.unwrap_or(0.0)
            + transform.and_then(|t| t.winding).unwrap_or(0.0);
        match exact {
            Some((deg, skew_x, scale)) => {
                // Replacing the decomposed angle with the unwrapped winding is exact whenever
                // they are the same rotation: R(w) = R(deg) iff they differ by whole turns.
                // That keeps a spinner's 360deg (decomposed as 0) through any scale, while a
                // negative scale's compensating half-turn — 180deg off, not a whole turn —
                // keeps the decomposition's angle and reflects over the right axis.
                let turns = (winding - deg).rem_euclid(360.0);
                let deg = if turns < 1e-3 || 360.0 - turns < 1e-3 {
                    winding
                } else {
                    deg
                };
                // An explicit zero (a keyframe's `rotate: 0`) is a real value, not a missing one.
                // `rotate: none` is neither: it parses to no value, so it creates no transform.
                self.s.rotate = if deg != 0.0 || rotate_explicit {
                    Some(deg)
                } else {
                    None
                };
                self.s.scale = if scale.x != 1.0 || scale.y != 1.0 || scale_explicit {
                    Some(scale)
                } else {
                    None
                };
                self.s.skew = (skew_x != 0.0).then_some(point(skew_x, 0.0));
            }
            None => {
                // Singular matrices have no exact decomposition; compose the approximate parts
                // as the transform parser already did before independent properties composed.
                if let Some(t) = transform {
                    let rotate = self.rotate_property.unwrap_or(0.0) + t.rotate.unwrap_or(0.0);
                    self.s.rotate = if rotate != 0.0 || rotate_explicit {
                        Some(rotate)
                    } else {
                        None
                    };
                    let scale = match (self.scale_property, t.scale) {
                        (Some(a), Some(b)) => Some(point(a.x * b.x, a.y * b.y)),
                        (a, b) => a.or(b),
                    };
                    self.s.scale = scale.filter(|s| s.x != 1.0 || s.y != 1.0 || scale_explicit);
                    self.s.skew = (t.skew != Point::default()).then_some(t.skew);
                } else {
                    // No transform list: the singular matrix is the independent properties' own,
                    // which need no decomposition — write them through (scale: 0 must collapse).
                    self.s.rotate = if rotate_explicit {
                        Some(self.rotate_property.unwrap_or(0.0))
                    } else {
                        None
                    };
                    self.s.scale = if scale_explicit {
                        Some(self.scale_property.unwrap_or(point(1.0, 1.0)))
                    } else {
                        None
                    };
                }
            }
        }
    }

    pub(super) fn transform_list(&mut self, list: &TransformList) {
        // Transform functions compose as matrices from left to right. Track their linear
        // parts exactly, and each translation by the linear part accumulated before it:
        // in `scale(2) matrix(..., 10, 0)` the matrix's 10px is scaled; in the reverse
        // order it is not. Percent translations can't fold into a px matrix, so remember
        // where in the product they appeared and resolve them against the final matrix below.
        let mut linear = Linear::IDENTITY;
        let mut translations = Vec::new();
        // Singular matrices have no inverse decomposition; fall back to the old approximate
        // composition there (scale(0) still collapses its axis as before).
        let (mut rotate, mut scale) = (None::<f32>, None::<Point<f32>>);
        let mut skew = Point::<f32>::default();
        // A matrix can't tell 360deg from 0deg, but keyframes need the winding to spin.
        // Keep the summed angle while the list is only rotations and positive uniform scales
        // (which commute with one another); anything more exact decomposes modulo 360deg.
        let mut winding_ok = true;
        for f in &list.0 {
            let prefix = linear;
            let mut translation = None;
            match f {
                Transform::Translate(x, y) | Transform::Translate3d(x, y, _) => {
                    translation = Some((self.lp_parts(x), self.lp_parts(y)));
                }
                Transform::TranslateX(x) => {
                    translation = Some((self.lp_parts(x), Some((0.0, 0.0))));
                }
                Transform::TranslateY(y) => {
                    translation = Some((Some((0.0, 0.0)), self.lp_parts(y)));
                }
                Transform::TranslateZ(_) | Transform::Perspective(_) => {}
                Transform::Rotate(a) | Transform::RotateZ(a) => {
                    linear = linear.multiply(Linear::rotate(a.to_degrees()));
                    *rotate.get_or_insert(0.0) += a.to_degrees();
                }
                Transform::Scale(x, y) | Transform::Scale3d(x, y, _) => {
                    let (x, y) = (number(x), number(y));
                    linear = linear.multiply(Linear::scale(x, y));
                    winding_ok &= x == y && x > 0.0;
                    scale_by(&mut scale, x, y);
                }
                Transform::ScaleX(x) => {
                    let x = number(x);
                    linear = linear.multiply(Linear::scale(x, 1.0));
                    winding_ok &= x == 1.0;
                    scale_by(&mut scale, x, 1.0);
                }
                Transform::ScaleY(y) => {
                    let y = number(y);
                    linear = linear.multiply(Linear::scale(1.0, y));
                    winding_ok &= y == 1.0;
                    scale_by(&mut scale, 1.0, y);
                }
                Transform::ScaleZ(_) => {}
                Transform::Skew(x, y) => {
                    let (x, y) = (x.to_degrees(), y.to_degrees());
                    linear = linear.multiply(Linear::skew(x, y));
                    winding_ok &= x == 0.0 && y == 0.0;
                    skew = point(skew.x + x, skew.y + y);
                }
                Transform::SkewX(x) => {
                    let x = x.to_degrees();
                    linear = linear.multiply(Linear::skew(x, 0.0));
                    winding_ok &= x == 0.0;
                    skew.x += x;
                }
                Transform::SkewY(y) => {
                    let y = y.to_degrees();
                    linear = linear.multiply(Linear::skew(0.0, y));
                    winding_ok &= y == 0.0;
                    skew.y += y;
                }
                Transform::Matrix(m) => {
                    let matrix_linear = Linear {
                        a: m.a,
                        b: m.b,
                        c: m.c,
                        d: m.d,
                    };
                    linear = linear.multiply(matrix_linear);
                    winding_ok &= matrix_linear.is_identity();
                    if let Some((deg, skew_x, matrix_scale)) = matrix_parts(m.a, m.b, m.c, m.d) {
                        *rotate.get_or_insert(0.0) += deg;
                        skew.x += skew_x;
                        scale_by(&mut scale, matrix_scale.x, matrix_scale.y);
                    }
                    translation = Some((Some((0.0, m.e)), Some((0.0, m.f))));
                }
                _ => {
                    warn_once("transform functions other than translate, rotate, skew, scale and matrix");
                }
            }
            let Some((x, y)) = translation else { continue };
            let (Some((xf, xp)), Some((yf, yp))) = (x, y) else { continue };
            translations.push(TransformTranslation {
                prefix,
                fraction: (xf, yf),
                pixels: (xp, yp),
            });
        }
        // A later `transform` replaces only earlier `transform` translations and linear
        // parts. The independent properties are added in `finish`, as CSS composes them.
        self.transform_parts = Some(TransformParts {
            matrix: linear,
            winding: winding_ok.then_some(rotate.unwrap_or(0.0)),
            rotate,
            scale,
            skew,
            translations,
        });
    }
}
