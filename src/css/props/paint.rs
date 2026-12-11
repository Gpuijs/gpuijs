use gpui::{
    AbsoluteLength, BorderStyle, BoxShadow, ClipPath as GpuiClipPath, ClipRadius, DefiniteLength,
    Fill, Hsla, LinearColorStop, MAX_GRADIENT_STOPS, MaskGradient, MaskGradientStop, Point, Rgba,
    linear_color_stop, linear_gradient_stops, point, px, radial_gradient,
};
use lightningcss::properties::border::{BorderSideWidth, LineStyle};
use lightningcss::properties::effects::Filter;
use lightningcss::properties::masking::{ClipPath as CssClipPath, GeometryBox};
use lightningcss::properties::svg::SVGPaint;
use lightningcss::values::angle::Angle;
use lightningcss::values::color::CssColor;
use lightningcss::values::gradient::{
    Circle, Ellipse, EndingShape, Gradient, GradientItem, LineDirection, ShapeExtent,
};
use lightningcss::values::image::Image;
use lightningcss::values::length::LengthPercentage;
use lightningcss::values::percentage::{DimensionPercentage, NumberOrPercentage};
use lightningcss::values::position::{
    HorizontalPositionKeyword, Position as CssPositionValue, VerticalPositionKeyword,
};
use lightningcss::values::shape::{BasicShape, FillRule, ShapeRadius};

use crate::css::cascade::over;
use crate::css::warn_once;

use super::Lp;
use super::transform::origin_axis;
use super::{Builder, Paint, REM, number};

/// A `clip-path: polygon()` point coordinate as a fraction of the reference box. Only percentages
/// (and zero, which needs no unit) are supported by the SVG image clipping path.
fn clip_coordinate(text: &str) -> Option<f32> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        return percent.trim().parse::<f32>().ok().map(|n| n / 100.0);
    }
    match text {
        "0" | "0px" => Some(0.0),
        _ => None,
    }
}

/// `polygon(x y, x y, …)` as normalized point coordinates; `None` when it uses lengths or another shape.
pub(super) fn clip_polygon(text: &str) -> Option<Vec<(f32, f32)>> {
    let inner = text.trim().strip_prefix("polygon(")?.strip_suffix(')')?.trim();
    let inner = ["nonzero,", "evenodd,"]
        .iter()
        .find_map(|rule| inner.strip_prefix(rule).map(str::trim))
        .unwrap_or(inner);
    if inner.is_empty() {
        return None;
    }
    inner
        .split(',')
        .map(|point| {
            let mut xy = point.trim().split_whitespace();
            let x = clip_coordinate(xy.next()?)?;
            let y = clip_coordinate(xy.next()?)?;
            Some((x, y))
        })
        .collect()
}

/// Whitespace-separated words, keeping parenthesized runs (a color function's spaces) together.
pub(super) fn top_level_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut depth = 0i32;
    let mut start = None;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c.is_whitespace() && depth <= 0 => {
                if let Some(s) = start.take() {
                    words.push(&text[s..i]);
                }
                continue;
            }
            _ => {}
        }
        if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        words.push(&text[s..]);
    }
    words
}

/// A gradient layer of `background-image` that one gpui `Fill` can't draw: one of several layers,
/// sized, placed or tiled, with px stops, repeating, conic, or a radial one off the center.
/// `crate::background` paints these.
#[derive(Clone, Debug, PartialEq)]
pub struct BgLayer {
    pub shape: BgShape,
    /// Colors (straight alpha) at fractions of the gradient line or px along it (`None`: spread
    /// between their neighbors). Interpolation hints are already expanded into stops here
    /// (see `expand_hints`).
    pub stops: Vec<(Hsla, Option<Lp>)>,
    pub repeating: bool,
    /// `background-size` (`None`: auto, the box), `-position` (of the room left), `-repeat`.
    pub size: [Option<Lp>; 2],
    pub at: [Lp; 2],
    pub repeat: [bool; 2],
    /// What the stops interpolate in (`in oklab`).
    pub space: gpui::ColorSpace,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BgShape {
    /// A background-color layer, needed when it is clipped inside the element's border box.
    Solid(Hsla),
    /// The angle, clockwise from "to top".
    Linear(f32),
    Radial { circle: bool, center: [Lp; 2], size: RadialSize },
    /// The start angle (clockwise from the top) and the center.
    Conic { from: f32, center: [Lp; 2] },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RadialSize {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    /// Radii along x and y (a circle's both the first).
    Radii([Lp; 2]),
}

/// A gradient color stop or interpolation hint as written, before `expand_hints` turns hints
/// into computed stops (`None` position: the hint's could not be resolved).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RawGradientItem {
    Color(Hsla, Option<Lp>),
    Hint(Option<Lp>),
}

pub(super) fn midpoint(a: Hsla, b: Hsla) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    let mid = |x: f32, y: f32| (x + y) / 2.0;
    Rgba {
        r: mid(a.r, b.r),
        g: mid(a.g, b.g),
        b: mid(a.b, b.b),
        a: mid(a.a, b.a),
    }
    .into()
}

/// Stop positions as CSS fixes them up: the first defaults to 0 and the last to 1, none comes
/// before an earlier one, and missing ones are spaced evenly between their neighbors.
pub(crate) fn fill_positions(at: &mut [Option<f32>]) {
    let n = at.len();
    if n == 0 {
        return;
    }
    at[0].get_or_insert(0.0);
    at[n - 1].get_or_insert(1.0);
    let mut max = f32::MIN;
    for p in at.iter_mut().flatten() {
        *p = p.max(max);
        max = *p;
    }
    let mut known = 0;
    for i in 1..n {
        if let Some(b) = at[i] {
            let a = at[known].unwrap_or(0.0);
            for k in known + 1..i {
                at[k] = Some(a + (b - a) * (k - known) as f32 / (i - known) as f32);
            }
            known = i;
        }
    }
}

/// Each stop's position in one unit (`pick` extracts it), resolved as CSS fixes positions up
/// within each run of stops that are that unit or missing: the first stop of the gradient
/// defaults to 0 (and, for fractions, the last to 1), none comes before an earlier one, and
/// missing ones spread between their neighbors. A stop in the other unit bounds a run: a
/// missing position next to it cannot be resolved in this unit (that needs the gradient
/// line's length), so it — and any run bound it leaves open — stays `None`. Resolving per
/// run, rather than per gradient, keeps a hint expandable between two percent stops even
/// when a px stop sits elsewhere in the same gradient.
fn resolved_positions(
    stops: &[(Hsla, Option<Lp>)],
    pick: fn(Lp) -> Option<f32>,
    fraction: bool,
) -> Vec<Option<f32>> {
    let n = stops.len();
    // Per stop: outer `None` is the other unit (a barrier), `Some(None)` a missing position,
    // `Some(Some(v))` an explicit one in this unit.
    let raw: Vec<Option<Option<f32>>> = stops
        .iter()
        .map(|&(_, p)| match p {
            None => Some(None),
            Some(lp) => pick(lp).map(Some),
        })
        .collect();
    let mut out = vec![None; n];
    let mut run_start = 0;
    while run_start < n {
        if raw[run_start].is_none() {
            run_start += 1;
            continue;
        }
        let mut run_end = run_start;
        while run_end + 1 < n && raw[run_end + 1].is_some() {
            run_end += 1;
        }
        // Anchors: explicit positions (clamped to never go backwards, and past the 0 a
        // leading missing first stop defaults to), plus that default at the gradient's
        // start and, for fractions, the 1 its last stop defaults to.
        let mut anchors: Vec<(usize, f32)> = Vec::new();
        let starts_default = run_start == 0 && !matches!(raw[0], Some(Some(_)));
        if starts_default {
            anchors.push((0, 0.0));
        }
        let mut max = if starts_default { 0.0 } else { f32::MIN };
        for k in run_start..=run_end {
            if let Some(Some(v)) = raw[k] {
                max = max.max(v);
                anchors.push((k, max));
            }
        }
        if fraction && run_end == n - 1 && anchors.last().is_none_or(|&(k, _)| k < run_end) {
            // The default 1, clamped like every position to never go backwards.
            let at_one = anchors.last().map_or(1.0, |&(_, v)| v.max(1.0));
            anchors.push((run_end, at_one));
        }
        for w in anchors.windows(2) {
            let (a, va) = w[0];
            let (b, vb) = w[1];
            for k in a..=b {
                out[k] = Some(va + (vb - va) * (k - a) as f32 / (b - a).max(1) as f32);
            }
        }
        if let Some(&(k, v)) = anchors.first().filter(|&&(k, _)| k == run_start) {
            out[k] = Some(v);
        }
        run_start = run_end + 1;
    }
    out
}

/// Premultiplied sRGB mix of two colors (as CSS interpolates), `t` from `a` to `b`.
fn mix_premultiplied(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    let alpha = a.a + (b.a - a.a) * t;
    if alpha <= 1e-6 {
        return Hsla { h: 0.0, s: 0.0, l: 0.0, a: 0.0 };
    }
    let channel = |x: f32, y: f32| (x * a.a + (y * b.a - x * a.a) * t) / alpha;
    Rgba { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: alpha }.into()
}

/// A gradient's stops with its interpolation hints expanded into stops. A hint between stops
/// A and B puts the 50% mix at the hint H: CSS Images defines the interpolation between them
/// by the exponent `ln(1/2) / ln(h)` (`h` = H's fraction from A to B), so at fraction `t` the
/// mix is `t^exp`. gpui interpolates straight between the stops it is given, so sample that
/// curve — three steps to the hint, three past it, exact at H — and insert stops. Hints at a
/// hard stop, outside their segment, or between stops whose units differ (their midpoint
/// needs the line's length, which only the painter knows) are dropped. The mix is
/// premultiplied sRGB whatever the gradient's interpolation space, which the inserted stops
/// then approximate in that space.
pub(crate) fn expand_hints(items: Vec<RawGradientItem>) -> Vec<(Hsla, Option<Lp>)> {
    struct Segment {
        from: f32,
        to: f32,
        hint: f32,
        fraction: bool,
    }
    let mut stops: Vec<(Hsla, Option<Lp>)> = Vec::new();
    // The first hint after each stop: `hints[i]` is the segment from stop `i` to stop `i + 1`.
    let mut hints: Vec<Option<Option<Lp>>> = Vec::new();
    for item in items {
        match item {
            RawGradientItem::Color(color, at) => {
                stops.push((color, at));
                hints.push(None);
            }
            RawGradientItem::Hint(at) => {
                if let Some(hint) = hints.last_mut().filter(|h| h.is_none()) {
                    *hint = Some(at);
                }
            }
        }
    }
    if stops.len() < 2 || hints.iter().all(Option::is_none) {
        return stops;
    }
    // Each segment resolves in its hint's unit when both bounding stops resolve there
    // (`resolved_positions`): a px stop elsewhere no longer drops a percent hint, and a
    // hint between stops of different units still drops (its midpoint in px needs the
    // gradient line's length, which only the painter knows).
    let fraction_at = resolved_positions(
        &stops,
        |lp| match lp {
            Lp::Fraction(f) => Some(f),
            Lp::Px(_) => None,
        },
        true,
    );
    let px_at = resolved_positions(
        &stops,
        |lp| match lp {
            Lp::Px(p) => Some(p),
            Lp::Fraction(_) => None,
        },
        false,
    );
    let mut segments: Vec<Option<Segment>> = Vec::new();
    segments.resize_with(stops.len(), || None);
    let (mut use_fraction, mut use_px) = (false, false);
    for i in 0..stops.len() - 1 {
        let Some(Some(hint)) = hints[i] else { continue };
        match hint {
            Lp::Fraction(h) => {
                if let (Some(from), Some(to)) = (fraction_at[i], fraction_at[i + 1])
                    && to > from
                {
                    segments[i] = Some(Segment { from, to, hint: h, fraction: true });
                    use_fraction = true;
                }
            }
            Lp::Px(h) => {
                if let (Some(from), Some(to)) = (px_at[i], px_at[i + 1])
                    && to > from
                {
                    segments[i] = Some(Segment { from, to, hint: h, fraction: false });
                    use_px = true;
                }
            }
        }
    }
    if !use_fraction && !use_px {
        return stops;
    }
    // Materialize the resolved positions of the stops themselves: `fill_positions` counts
    // stops, so a missing position left missing would be respread among the inserted ones.
    // Only stops resolved in a used unit are materialized; the rest keep theirs as written.
    if use_fraction {
        for (stop, at) in stops.iter_mut().zip(&fraction_at) {
            if let Some(at) = at {
                stop.1 = Some(Lp::Fraction(*at));
            }
        }
    }
    if use_px {
        for (stop, at) in stops.iter_mut().zip(&px_at) {
            if let Some(at) = at {
                stop.1 = Some(Lp::Px(*at));
            }
        }
    }
    let mut out: Vec<(Hsla, Option<Lp>)> = Vec::new();
    for i in 0..stops.len() {
        out.push(stops[i]);
        let Some(seg) = &segments[i] else { continue };
        let width = seg.to - seg.from;
        let h = (seg.hint - seg.from) / width;
        // At the midpoint the curve is the straight line gpui already draws.
        if !(0.0..1.0).contains(&h) || (h - 0.5).abs() < 1e-6 {
            continue;
        }
        let exp = (0.5f64).ln() / f64::from(h.ln());
        let mut ts: Vec<f32> = (1..3).map(|k| h * k as f32 / 3.0).collect();
        ts.push(h);
        ts.extend((1..3).map(|k| h + (1.0 - h) * k as f32 / 3.0));
        for t in ts {
            let mix = (f64::from(t).powf(exp) as f32).clamp(0.0, 1.0);
            let at = seg.from + t * width;
            out.push((
                mix_premultiplied(stops[i].0, stops[i + 1].0, mix),
                Some(if seg.fraction { Lp::Fraction(at) } else { Lp::Px(at) }),
            ));
        }
    }
    out
}

/// A linear gradient's direction as an angle, clockwise from "to top".
fn line_angle(d: &LineDirection) -> f32 {
    match d {
        LineDirection::Angle(a) => a.to_degrees(),
        LineDirection::Vertical(VerticalPositionKeyword::Top) => 0.0,
        LineDirection::Vertical(_) => 180.0,
        LineDirection::Horizontal(HorizontalPositionKeyword::Left) => 270.0,
        LineDirection::Horizontal(_) => 90.0,
        // shortcut: the angle that reaches the corner depends on the box's proportions.
        LineDirection::Corner { horizontal, vertical } => match (horizontal, vertical) {
            (HorizontalPositionKeyword::Right, VerticalPositionKeyword::Top) => 45.0,
            (HorizontalPositionKeyword::Right, VerticalPositionKeyword::Bottom) => 135.0,
            (HorizontalPositionKeyword::Left, VerticalPositionKeyword::Bottom) => 225.0,
            (HorizontalPositionKeyword::Left, VerticalPositionKeyword::Top) => 315.0,
        },
    }
}

/// A `filter` color function as a 4×5 matrix: each output channel (r, g, b, a) from the input's
/// r, g, b, a and 1, as the Filter Effects spec defines them.
pub(super) fn color_matrix(f: &Filter) -> [[f32; 5]; 4] {
    let amount = |n: &NumberOrPercentage| number(n).max(0.0);
    let diagonal = |k: f32, add: f32| {
        [[k, 0., 0., 0., add], [0., k, 0., 0., add], [0., 0., k, 0., add], [0., 0., 0., 1., 0.]]
    };
    // The 3×3 color part of a matrix that leaves alpha alone.
    let rgb = |m: [[f32; 3]; 3]| {
        let row = |r: [f32; 3]| [r[0], r[1], r[2], 0., 0.];
        [row(m[0]), row(m[1]), row(m[2]), [0., 0., 0., 1., 0.]]
    };
    match f {
        Filter::Brightness(n) => diagonal(amount(n), 0.0),
        Filter::Contrast(n) => diagonal(amount(n), 0.5 - 0.5 * amount(n)),
        Filter::Invert(n) => {
            let a = amount(n).min(1.0);
            diagonal(1.0 - 2.0 * a, a)
        }
        Filter::Opacity(n) => {
            let mut m = diagonal(1.0, 0.0);
            m[3][3] = amount(n).min(1.0);
            m
        }
        Filter::Grayscale(n) => {
            let k = 1.0 - amount(n).min(1.0);
            rgb([
                [0.2126 + 0.7874 * k, 0.7152 - 0.7152 * k, 0.0722 - 0.0722 * k],
                [0.2126 - 0.2126 * k, 0.7152 + 0.2848 * k, 0.0722 - 0.0722 * k],
                [0.2126 - 0.2126 * k, 0.7152 - 0.7152 * k, 0.0722 + 0.9278 * k],
            ])
        }
        Filter::Sepia(n) => {
            let k = 1.0 - amount(n).min(1.0);
            rgb([
                [0.393 + 0.607 * k, 0.769 - 0.769 * k, 0.189 - 0.189 * k],
                [0.349 - 0.349 * k, 0.686 + 0.314 * k, 0.168 - 0.168 * k],
                [0.272 - 0.272 * k, 0.534 - 0.534 * k, 0.131 + 0.869 * k],
            ])
        }
        Filter::Saturate(n) => {
            let s = amount(n);
            rgb([
                [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
            ])
        }
        Filter::HueRotate(a) => {
            let (sin, cos) = a.to_radians().sin_cos();
            rgb([
                [0.213 + cos * 0.787 - sin * 0.213, 0.715 - cos * 0.715 - sin * 0.715, 0.072 - cos * 0.072 + sin * 0.928],
                [0.213 - cos * 0.213 + sin * 0.143, 0.715 + cos * 0.285 + sin * 0.140, 0.072 - cos * 0.072 - sin * 0.283],
                [0.213 - cos * 0.213 - sin * 0.787, 0.715 - cos * 0.715 + sin * 0.715, 0.072 + cos * 0.928 + sin * 0.072],
            ])
        }
        Filter::Blur(_) | Filter::DropShadow(_) | Filter::Url(_) => diagonal(1.0, 0.0),
    }
}

/// `then` applied after `first`, as one matrix.
pub(in crate::css) fn compose(then: &[[f32; 5]; 4], first: &[[f32; 5]; 4]) -> [[f32; 5]; 4] {
    let mut out = [[0.0; 5]; 4];
    for (i, row) in then.iter().enumerate() {
        for j in 0..5 {
            let through: f32 = (0..4).map(|k| row[k] * first[k][j]).sum();
            out[i][j] = through + if j == 4 { row[4] } else { 0.0 };
        }
    }
    out
}

impl Builder<'_> {
    pub(super) fn color(&self, c: &CssColor) -> Option<Hsla> {
        self.color_with(c, self.ctx.color)
    }

    pub(super) fn color_with(&self, c: &CssColor, current: Hsla) -> Option<Hsla> {
        match c {
            CssColor::CurrentColor => Some(current),
            // Against this element's used scheme (`color-scheme`), not just the media's.
            CssColor::LightDark(light, dark) => {
                self.color_with(if self.ctx.dark { dark } else { light }, current)
            }
            // Chrome's, light and dark.
            CssColor::System(s) => {
                use lightningcss::values::color::SystemColor as S;
                let (light, dark) = match s {
                    S::Canvas | S::Field => (0xffffff, if matches!(s, S::Canvas) { 0x121212 } else { 0x3b3b3b }),
                    S::CanvasText | S::FieldText | S::ButtonText | S::HighlightText | S::MarkText => (0x000000, 0xffffff),
                    S::ButtonFace => (0xefefef, 0x6b6b6b),
                    S::ButtonBorder => (0x767676, 0x6b6b6b),
                    S::GrayText => (0x6d6d6d, 0x6d6d6d),
                    S::Highlight => (0xb5d5ff, 0x3f638b),
                    S::LinkText => (0x0000ee, 0x9e9eff),
                    S::VisitedText => (0x551a8b, 0xd0adf0),
                    S::ActiveText => (0xff0000, 0xff9e9e),
                    S::Mark => (0xffff00, 0xffff00),
                    S::AccentColor | S::SelectedItem => (0x0075ff, 0x99c8ff),
                    S::AccentColorText | S::SelectedItemText => (0xffffff, 0x000000),
                    _ => {
                        warn_once("deprecated system colors");
                        return None;
                    }
                };
                Some(gpui::rgb(if self.ctx.dark { dark } else { light }).into())
            }
            c => match c.to_rgb() {
                Ok(CssColor::RGBA(rgba)) => Some(
                    Rgba {
                        r: rgba.red as f32 / 255.0,
                        g: rgba.green as f32 / 255.0,
                        b: rgba.blue as f32 / 255.0,
                        a: rgba.alpha_f32(),
                    }
                    .into(),
                ),
                _ => {
                    warn_once("color that cannot be converted to sRGB");
                    None
                }
            },
        }
    }

    pub(super) fn paint(&self, paint: &SVGPaint) -> Option<Paint> {
        match paint {
            SVGPaint::None => Some(Paint::None),
            SVGPaint::Color(c) => self.color(c).map(Paint::Color),
            // shortcut: the fallback color is dropped; a missing gradient paints nothing.
            SVGPaint::Url { url, .. } => Some(Paint::Url(url.url.to_string().into())),
            _ => {
                warn_once("fill/stroke other than a color or none");
                None
            }
        }
    }

    pub(super) fn border_width(&self, w: &BorderSideWidth) -> Option<f32> {
        match w {
            BorderSideWidth::Thin => Some(1.0),
            BorderSideWidth::Medium => Some(3.0),
            BorderSideWidth::Thick => Some(5.0),
            BorderSideWidth::Length(l) => self.length(l),
        }
    }

    pub(super) fn border_style(&mut self, side: usize, s: &LineStyle) {
        self.border_none[side] = matches!(s, LineStyle::None | LineStyle::Hidden);
        // shortcut: one style for all sides (gpui's), the last side's that has one.
        match s {
            LineStyle::Dashed => self.s.border_style = Some(BorderStyle::Dashed),
            LineStyle::Dotted => self.s.border_style = Some(BorderStyle::Dotted),
            LineStyle::Double => self.s.border_style = Some(BorderStyle::Double),
            _ if !self.border_none[side] => self.s.border_style = Some(BorderStyle::Solid),
            _ => {}
        }
    }

    /// A written `clip-path` token (`50%`, `10px`, `1rem`, `2em`, `0`) as a definite length.
    /// `calc()` tokens are left unsupported: they need the same mixed-unit evaluation as
    /// elsewhere, which a printed token cannot give back.
    fn clip_token(&self, word: &str) -> Option<DefiniteLength> {
        let word = word.trim();
        let px_of = |n: f32| DefiniteLength::Absolute(AbsoluteLength::Pixels(px(n)));
        if let Some(p) = word.strip_suffix('%') {
            return p.trim().parse::<f32>().ok().map(|n| DefiniteLength::Fraction(n / 100.0));
        }
        if word == "0" {
            return Some(px_of(0.0));
        }
        if let Some(n) = word.strip_suffix("rem") {
            return n.trim().parse::<f32>().ok().map(|n| px_of(n * REM));
        }
        if let Some(n) = word.strip_suffix("em") {
            return n.trim().parse::<f32>().ok().map(|n| px_of(n * self.ctx.font_px));
        }
        if let Some(n) = word.strip_suffix("px") {
            return n.trim().parse::<f32>().ok().map(px_of);
        }
        None
    }

    /// A `clip-path` shape's center (`<position>`), as transform origins resolve it.
    fn clip_center(&self, p: &CssPositionValue) -> Option<Point<DefiniteLength>> {
        let to_definite = |lp: Lp| match lp {
            Lp::Fraction(f) => DefiniteLength::Fraction(f),
            Lp::Px(v) => DefiniteLength::Absolute(AbsoluteLength::Pixels(px(v))),
        };
        Some(point(
            to_definite(origin_axis(self, &p.x, |k| *k == HorizontalPositionKeyword::Right)?),
            to_definite(origin_axis(self, &p.y, |k| *k == VerticalPositionKeyword::Bottom)?),
        ))
    }

    fn clip_radius(&self, r: &ShapeRadius) -> Option<ClipRadius> {
        match r {
            ShapeRadius::LengthPercentage(l) => self.definite(l).map(ClipRadius::Length),
            ShapeRadius::ClosestSide => Some(ClipRadius::ClosestSide),
            ShapeRadius::FarthestSide => Some(ClipRadius::FarthestSide),
        }
    }

    /// A `polygon(...)`'s points from its printed text (lightningcss keeps them private).
    fn clip_polygon_points(&self, text: &str) -> Option<Vec<Point<DefiniteLength>>> {
        let inner = text.trim().strip_prefix("polygon(")?.strip_suffix(')')?.trim();
        let inner = ["nonzero,", "evenodd,"]
            .iter()
            .find_map(|rule| inner.strip_prefix(rule).map(str::trim))
            .unwrap_or(inner);
        if inner.is_empty() {
            return None;
        }
        inner
            .split(',')
            .map(|pt| {
                let words = top_level_words(pt.trim());
                if words.len() != 2 {
                    return None;
                }
                Some(point(self.clip_token(words[0])?, self.clip_token(words[1])?))
            })
            .collect()
    }

    /// An `inset(... round <radii>)`'s radii from its printed text (likewise private);
    /// elliptical `/` radii use the horizontal ones, the group shader's are circular.
    fn clip_inset_radii(&self, text: &str) -> Option<[DefiniteLength; 4]> {
        let zero = DefiniteLength::Absolute(AbsoluteLength::Pixels(px(0.0)));
        let Some((_, radii)) = text.split_once(" round ") else {
            return Some([zero; 4]);
        };
        let radii = radii.trim().trim_end_matches(')').trim();
        let radii = match radii.split_once('/') {
            Some((x, _)) => {
                warn_once("clip-path inset() elliptical round radii (using horizontal)");
                x.trim()
            }
            None => radii,
        };
        let values: Option<Vec<DefiniteLength>> =
            top_level_words(radii).iter().map(|w| self.clip_token(w)).collect();
        let expanded = match values?.as_slice() {
            [a] => [*a; 4],
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *c, *b],
            [a, b, c, d] => [*a, *b, *c, *d],
            _ => return None,
        };
        Some(expanded)
    }

    /// A `clip-path` basic shape. Percentage polygons are also kept in `clip_polygon`
    /// for replaced SVG images, whose markup the renderer can clip before rasterizing.
    pub(super) fn clip_path(&mut self, shape: &CssClipPath, text: &str) -> Option<GpuiClipPath> {
        match shape {
            CssClipPath::None => None,
            CssClipPath::Url(_) => {
                warn_once("clip-path: url()");
                None
            }
            CssClipPath::Box(b) => {
                if *b != GeometryBox::BorderBox {
                    warn_once("clip-path reference box");
                }
                None
            }
            CssClipPath::Shape { shape, reference_box } => {
                if *reference_box != GeometryBox::BorderBox {
                    warn_once("clip-path reference box (using border-box)");
                }
                match &**shape {
                    BasicShape::Inset(rect) => Some(GpuiClipPath::Inset {
                        top: self.definite(&rect.rect.0)?,
                        right: self.definite(&rect.rect.1)?,
                        bottom: self.definite(&rect.rect.2)?,
                        left: self.definite(&rect.rect.3)?,
                        radii: self.clip_inset_radii(text)?,
                    }),
                    BasicShape::Circle(c) => Some(GpuiClipPath::Circle {
                        center: self.clip_center(&c.position)?,
                        radius: self.clip_radius(&c.radius)?,
                    }),
                    BasicShape::Ellipse(e) => Some(GpuiClipPath::Ellipse {
                        center: self.clip_center(&e.position)?,
                        radius_x: self.clip_radius(&e.radius_x)?,
                        radius_y: self.clip_radius(&e.radius_y)?,
                    }),
                    BasicShape::Polygon(poly) => {
                        self.clip_polygon = clip_polygon(text);
                        let points = self.clip_polygon_points(text)?;
                        if points.len() > gpui::MAX_CLIP_POLYGON_POINTS {
                            warn_once("clip-path polygon with more than 32 points (truncated)");
                        }
                        Some(GpuiClipPath::Polygon {
                            points,
                            evenodd: poly.fill_rule == FillRule::Evenodd,
                        })
                    }
                }
            }
        }
    }

    /// A `mask-image` linear gradient as gpui's mask. Length stops need the gradient
    /// line's length, which only the painter knows in px already resolved here: they are
    /// skipped with a warning, as are non-linear and repeating gradients.
    pub(super) fn mask_gradient_of(&self, g: &Gradient) -> Option<MaskGradient> {
        let layer = self.gradient_layer(g)?;
        let angle = match layer.shape {
            BgShape::Linear(angle) => angle,
            _ => {
                warn_once("mask-image gradient other than linear-gradient()");
                return None;
            }
        };
        if layer.repeating {
            warn_once("mask-image repeating gradient");
            return None;
        }
        if layer.stops.iter().any(|s| matches!(s.1, Some(Lp::Px(_)))) {
            warn_once("mask-image gradient with length stops");
            return None;
        }
        let mut at: Vec<Option<f32>> = layer
            .stops
            .iter()
            .map(|s| match s.1 {
                Some(Lp::Fraction(f)) => Some(f),
                _ => None,
            })
            .collect();
        fill_positions(&mut at);
        let stops = layer
            .stops
            .iter()
            .zip(at)
            .map(|(&(color, _), at)| MaskGradientStop {
                at: DefiniteLength::Fraction(at.unwrap_or(0.0)),
                color,
            })
            .collect();
        Some(MaskGradient {
            angle,
            stops,
            luminance: false,
        })
    }

    pub(super) fn radius(&self, l: &LengthPercentage) -> Option<AbsoluteLength> {
        let v = match self.lp(l)? {
            Lp::Px(p) => p,
            // Percent radii need the box size; 50%+ is how "make it round" is spelled.
            Lp::Fraction(f) if f >= 0.5 => 9999.0,
            Lp::Fraction(_) => {
                warn_once("percentage border-radius below 50%");
                return None;
            }
        };
        Some(AbsoluteLength::Pixels(px(v)))
    }

    pub(super) fn background_image(&mut self, images: &[Image]) {
        self.bg_url = None;
        self.bg_layers.clear();
        let space = match std::mem::take(&mut self.bg_oklab) {
            true => gpui::ColorSpace::Oklab,
            false => gpui::ColorSpace::Srgb,
        };
        for image in images {
            let layer = match image {
                Image::Gradient(g) => self.gradient_layer(g).map(|l| BgLayer { space, ..l }),
                // shortcut: one url() layer, root-relative or a file path (see `css_asset`).
                Image::Url(url) => {
                    self.bg_url = Some(url.url.to_string());
                    None
                }
                Image::None => None,
                _ => {
                    warn_once("background-image other than url() and gradients");
                    None
                }
            };
            if let Some(l) = &layer {
                // The one-`Fill` drawing, which `bg_layers` keeps when it is exact.
                let stops: Vec<LinearColorStop> = self.flat_stops(&l.stops);
                if let (Some(first), Some(last)) = (stops.first(), stops.last()) {
                    self.gradient_mid = Some(midpoint(first.color, last.color));
                    self.s.background = match l.shape {
                        BgShape::Linear(angle) => Some(linear_gradient_stops(angle, &stops).color_space(space).into()),
                        BgShape::Radial { circle, .. } => Some(radial_gradient(circle, &stops).color_space(space).into()),
                        BgShape::Solid(_) | BgShape::Conic { .. } => self.s.background.take(),
                    };
                }
            }
            self.bg_layers.push(layer);
        }
    }

    fn gradient_layer(&self, g: &Gradient) -> Option<BgLayer> {
        let center = |p: &CssPositionValue| {
            [
                origin_axis(self, &p.x, |k| *k == HorizontalPositionKeyword::Right).unwrap_or(Lp::Fraction(0.5)),
                origin_axis(self, &p.y, |k| *k == VerticalPositionKeyword::Bottom).unwrap_or(Lp::Fraction(0.5)),
            ]
        };
        let lp_stops = |items: &[GradientItem<LengthPercentage>]| {
            expand_hints(
                items
                    .iter()
                    .filter_map(|item| match item {
                        GradientItem::ColorStop(s) => Some(RawGradientItem::Color(
                            self.color(&s.color)?,
                            s.position.as_ref().and_then(|p| self.lp(p)),
                        )),
                        GradientItem::Hint(h) => Some(RawGradientItem::Hint(self.lp(h))),
                    })
                    .collect(),
            )
        };
        let (shape, stops, repeating) = match g {
            Gradient::Linear(lg) | Gradient::RepeatingLinear(lg) => (
                BgShape::Linear(line_angle(&lg.direction)),
                lp_stops(&lg.items),
                matches!(g, Gradient::RepeatingLinear(_)),
            ),
            Gradient::Radial(rg) | Gradient::RepeatingRadial(rg) => {
                let extent = |e: &ShapeExtent| match e {
                    ShapeExtent::ClosestSide => RadialSize::ClosestSide,
                    ShapeExtent::FarthestSide => RadialSize::FarthestSide,
                    ShapeExtent::ClosestCorner => RadialSize::ClosestCorner,
                    ShapeExtent::FarthestCorner => RadialSize::FarthestCorner,
                };
                let (circle, size) = match &rg.shape {
                    EndingShape::Circle(Circle::Extent(e)) => (true, extent(e)),
                    EndingShape::Circle(Circle::Radius(r)) => {
                        let r = Lp::Px(self.length(r)?);
                        (true, RadialSize::Radii([r, r]))
                    }
                    EndingShape::Ellipse(Ellipse::Extent(e)) => (false, extent(e)),
                    EndingShape::Ellipse(Ellipse::Size { x, y }) => {
                        (false, RadialSize::Radii([self.lp(x)?, self.lp(y)?]))
                    }
                };
                (
                    BgShape::Radial { circle, center: center(&rg.position), size },
                    lp_stops(&rg.items),
                    matches!(g, Gradient::RepeatingRadial(_)),
                )
            }
            Gradient::Conic(cg) | Gradient::RepeatingConic(cg) => {
                let at = |p: &DimensionPercentage<Angle>| match p {
                    DimensionPercentage::Dimension(a) => Some(Lp::Fraction(a.to_degrees() / 360.0)),
                    DimensionPercentage::Percentage(p) => Some(Lp::Fraction(p.0)),
                    DimensionPercentage::Calc(_) => None,
                };
                let stops = expand_hints(
                    cg.items
                        .iter()
                        .filter_map(|item| match item {
                            GradientItem::ColorStop(s) => Some(RawGradientItem::Color(
                                self.color(&s.color)?,
                                s.position.as_ref().and_then(at),
                            )),
                            GradientItem::Hint(h) => Some(RawGradientItem::Hint(at(h))),
                        })
                        .collect(),
                );
                (
                    BgShape::Conic { from: cg.angle.to_degrees(), center: center(&cg.position) },
                    stops,
                    matches!(g, Gradient::RepeatingConic(_)),
                )
            }
            Gradient::WebKitGradient(_) => {
                warn_once("-webkit-gradient()");
                return None;
            }
        };
        (!stops.is_empty()).then_some(BgLayer {
            shape,
            stops,
            repeating,
            size: [None, None],
            at: [Lp::Px(0.0), Lp::Px(0.0)],
            repeat: [true, true],
            space: gpui::ColorSpace::Srgb,
        })
    }

    /// A gradient's stops for one gpui `Fill`, at the positions CSS gives them. gpui interpolates
    /// straight alpha, so a faint stop (`from-primary/5`) would gray the middle; browsers
    /// premultiply. Composited over what is behind, the stops are opaque and both agree.
    /// What is behind the gradient is the element's own `background-color` (background images
    /// paint over it) over the backdrop — compositing over the backdrop alone would lose the
    /// color showing through transparent stops to the parent's.
    // shortcut: assumes the backdrop is one color; see-through to an image differs.
    pub(super) fn flat_stops(&self, stops: &[(Hsla, Option<Lp>)]) -> Vec<LinearColorStop> {
        let under = self.bg.map_or(self.ctx.backdrop, |bg| over(bg, self.ctx.backdrop));
        let mut stops: Vec<(Hsla, Option<f32>)> = stops
            .iter()
            .map(|&(c, at)| {
                let at = match at {
                    Some(Lp::Fraction(f)) => Some(f),
                    // px positions need the gradient line's length: `bg_layers` paints those.
                    _ => None,
                };
                (over(c, under), at)
            })
            .collect();
        if let [only] = stops[..] {
            stops.push(only);
        }
        let mut at: Vec<Option<f32>> = stops.iter().map(|s| s.1).collect();
        fill_positions(&mut at);
        stops
            .iter()
            .zip(at)
            .map(|(&(c, _), at)| linear_color_stop(c, at.unwrap_or(0.0)))
            .collect()
    }

    /// Each side's border color (top, right, bottom, left; clear where it doesn't draw) when the
    /// sides that draw differ, which gpui's one border color can't show: `render` paints them.
    // shortcut: rounded boxes keep one color.
    pub fn border_sides(&mut self) -> Option<[Hsla; 4]> {
        let draws = |i: usize| !self.border_none[i] && self.widths[i].is_some_and(|w| w > 0.0);
        let mut sides = [None; 4];
        for &(i, c) in &self.border_colors {
            sides[i] = Some(c.unwrap_or(self.ctx.color));
        }
        let sides = std::array::from_fn(|i| match draws(i) {
            true => sides[i].unwrap_or(self.ctx.color),
            false => gpui::transparent_black(),
        });
        let drawn: Vec<Hsla> = (0..4).filter(|&i| draws(i)).map(|i| sides[i]).collect();
        let r = &self.s.corner_radii;
        let rounded = [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
            .iter()
            .any(|r| r.is_some_and(|r| r.to_pixels(px(REM)) > px(0.0)));
        // A box drawing only some sides in one color is a plain border (`border-b`).
        self.split_border = !rounded && drawn.windows(2).any(|w| w[0] != w[1]);
        self.split_border.then_some(sides)
    }

    /// The gradient layers for `crate::background` to paint, top first. None when the background is
    /// one gradient that the element's own `Fill` draws exactly (the common case); otherwise that
    /// `Fill` goes back to the background color.
    pub fn bg_layers(&mut self) -> Vec<BgLayer> {
        fn cycle<T: Copy>(v: &[T], i: usize, default: T) -> T {
            if v.is_empty() { default } else { v[i % v.len()] }
        }
        if self.clip_text && self.clip_gradient.is_none() {
            self.clip_gradient = self.bg_layers.iter().flatten().find_map(|l| match l.shape {
                BgShape::Linear(angle) => Some((angle, l.stops.clone())),
                _ => None,
            });
        }
        let layers: Vec<BgLayer> = std::mem::take(&mut self.bg_layers)
            .into_iter()
            .enumerate()
            .filter_map(|(i, l)| {
                let mut l = l?;
                l.size = cycle(&self.bg_sizes, i, [None, None]);
                l.at = [cycle(&self.bg_at[0], i, Lp::Px(0.0)), cycle(&self.bg_at[1], i, Lp::Px(0.0))];
                l.repeat = cycle(&self.bg_repeats, i, [true, true]);
                Some(l)
            })
            .collect();
        let whole = |s: Option<Lp>| s.is_none() || s == Some(Lp::Fraction(1.0));
        let one_fill = |l: &BgLayer| {
            !l.repeating
                && l.size.into_iter().all(whole)
                && l.stops.len() <= MAX_GRADIENT_STOPS
                && l.stops.iter().all(|s| !matches!(s.1, Some(Lp::Px(_))))
                && match l.shape {
                    BgShape::Solid(_) => false,
                    BgShape::Linear(_) => true,
                    BgShape::Radial { center, size, .. } => {
                        center == [Lp::Fraction(0.5); 2] && size == RadialSize::FarthestCorner
                    }
                    BgShape::Conic { .. } => false,
                }
        };
        let mut layers = layers;
        let clipped_color = self.bg_clip != crate::css::props::BgBox::BorderBox && self.bg.is_some();
        if clipped_color
            && let Some(color) = self.bg
        {
            // background-color is the bottom layer; painting bottom-first reverses this list.
            layers.push(BgLayer {
                shape: BgShape::Solid(color),
                stops: Vec::new(),
                repeating: false,
                size: [None, None],
                at: [Lp::Px(0.0), Lp::Px(0.0)],
                repeat: [true, true],
                space: gpui::ColorSpace::Srgb,
            });
        }
        let default_boxes = self.bg_clip == crate::css::props::BgBox::BorderBox
            && self.bg_origin == crate::css::props::BgBox::PaddingBox;
        let images = self.bg_url.is_some() as usize + layers.len();
        if layers.is_empty() {
            return Vec::new();
        }
        if images == 1 && default_boxes && one_fill(&layers[0]) {
            // Rebuild the one `Fill` here, once every declaration is in: `background_image`'s
            // eager fill flattened the stops over the backdrop before a `background-color`
            // written after `background-image` was seen (and that color's handler would have
            // overwritten the fill outright). Flattening now, over the element's own color,
            // keeps transparent stops showing it instead of the parent's backdrop.
            let layer = &layers[0];
            let stops = self.flat_stops(&layer.stops);
            if let (Some(first), Some(last)) = (stops.first(), stops.last()) {
                self.gradient_mid = Some(midpoint(first.color, last.color));
            }
            self.s.background = match layer.shape {
                BgShape::Linear(angle) => Some(linear_gradient_stops(angle, &stops).color_space(layer.space).into()),
                BgShape::Radial { circle, .. } => Some(radial_gradient(circle, &stops).color_space(layer.space).into()),
                BgShape::Solid(_) | BgShape::Conic { .. } => self.s.background.take(),
            };
            return Vec::new();
        }
        self.s.background = if clipped_color { None } else { self.bg.map(Fill::from) };
        layers
    }

    pub(super) fn box_shadow(&mut self, shadows: &[lightningcss::properties::box_shadow::BoxShadow]) {
        let (mut out, mut inset) = (Vec::new(), Vec::new());
        for s in shadows {
            let (Some(color), Some(x), Some(y), Some(blur), Some(spread)) = (
                self.color(&s.color),
                self.length(&s.x_offset),
                self.length(&s.y_offset),
                self.length(&s.blur),
                self.length(&s.spread),
            ) else {
                continue;
            };
            // Transparent `0 0 #0000` placeholders (Tailwind stacks five) are kept so lists line up for
            // transitions; the renderer drops them before painting.
            // A CSS blur radius is the length the edge fades over: twice the gaussian sigma the
            // shader convolves with (per spec, the standard deviation is half the blur radius).
            let shadow = BoxShadow {
                color,
                offset: point(px(x), px(y)),
                blur_radius: px(blur / 2.0),
                spread_radius: px(spread),
            };
            if s.inset { &mut inset } else { &mut out }.push(shadow);
        }
        self.s.box_shadow = Some(out);
        // shortcut: inset shadows snap rather than transition.
        self.s.inset_shadow = Some(inset);
    }
}
