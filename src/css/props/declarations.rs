use gpui::{
    AbsoluteLength, BlendMode as GpuiBlendMode, ClipPath as GpuiClipPath, DecorationLineStyle,
    DefiniteLength, Fill, Filter as GpuiFilter, FlexDirection, FlexWrap, FontStyle, FontWeight,
    GridAutoFlow, MaskGradient, ObjectFit, Position, StrikethroughStyle, TextAlign, UnderlineStyle,
    Visibility, WhiteSpace, WordBreak, point, px,
};
use lightningcss::properties::Property;
use lightningcss::properties::animation::{
    AnimationDirection, AnimationIterationCount, AnimationName, AnimationPlayState,
};
use lightningcss::properties::background::{
    BackgroundClip, BackgroundOrigin, BackgroundRepeatKeyword, BackgroundSize,
};
use lightningcss::properties::border::LineStyle;
use lightningcss::properties::contain::{ContainerNameList, ContainerType};
use lightningcss::properties::display::Visibility as CssVisibility;
use lightningcss::properties::effects::{BlendMode as CssBlendMode, Filter, FilterList};
use lightningcss::properties::flex::{FlexDirection as CssFlexDirection, FlexWrap as CssFlexWrap};
use lightningcss::properties::font::{
    AbsoluteFontWeight, FontStyle as CssFontStyle, FontWeight as CssFontWeight, LineHeight,
};
use lightningcss::properties::grid::GridAutoFlow as CssGridAutoFlow;
use lightningcss::properties::list::{
    CounterStyle, ListStylePosition, ListStyleType, PredefinedCounterStyle,
};
use lightningcss::properties::masking::{ClipPath as CssClipPath, MaskMode as CssMaskMode};
use lightningcss::properties::outline::OutlineStyle;
use lightningcss::properties::overflow::TextOverflow as CssTextOverflow;
use lightningcss::properties::position::{Position as CssPosition, ZIndex};
use lightningcss::properties::size::Size;
use lightningcss::properties::text::{
    Direction as CssDirection, OverflowWrap, Spacing, TextAlign as CssTextAlign,
    TextDecorationLine, TextDecorationStyle, TextDecorationThickness, TextTransformCase,
    WhiteSpace as CssWhiteSpace, WordBreak as CssWordBreak,
};
use lightningcss::properties::transform::{Rotate, Scale, Translate};
use lightningcss::properties::ui::{ColorOrAuto, ColorScheme as CssColorScheme};
use lightningcss::traits::Parse;
use lightningcss::values::color::CssColor;
use lightningcss::values::image::Image;
use lightningcss::values::length::{Length as CssLength, LengthPercentageOrAuto};
use lightningcss::values::percentage::DimensionPercentage;
use lightningcss::values::position::{
    HorizontalPositionKeyword, Position as CssPositionValue, VerticalPositionKeyword,
};

use crate::css::warn_once;
use crate::transition::Direction;

use super::layout::{
    align_content, align_items, align_self, cursor, grid_areas, justify_content, justify_items,
    justify_self, overflow, parse_zoom,
};
use super::lengths::length_parts;
use super::motion::{easing, seconds};
use super::paint::{color_matrix, top_level_words};
use super::transform::origin_axis;
use super::typography::{caps_features, feature_settings, numeric_features};
use super::{
    AppRegion, Builder, ColorScheme, Float, Marker, ScrollBehavior, ScrollbarWidth, TextCase, VAlign, Ws,
    content_text, number,
};
use super::{Lp, compose};

impl Builder<'_> {
    pub fn apply_early(&mut self, p: &Property) -> bool {
        match p {
            Property::Custom(c) if c.name.as_ref() == "zoom" => {
                if let Some(zoom) = parse_zoom(&crate::css::value_text(p)) {
                    self.ctx.zoom *= zoom;
                    self.ctx.font_px *= zoom;
                    self.ctx.parent_font_px *= zoom;
                    self.text().font_size = Some(AbsoluteLength::Pixels(px(self.ctx.font_px)));
                }
            }
            Property::FontSize(size) => {
                if let Some(v) = self.font_size(size) {
                    self.ctx.font_px = v;
                    self.text().font_size = Some(AbsoluteLength::Pixels(px(v)));
                }
            }
            // Early too: `ch` lengths are the font's.
            Property::FontFamily(families) => {
                if let Some((f, ch)) = self.font_family(families) {
                    self.text().font_family = Some(f);
                    self.ctx.ch = ch;
                }
            }
            Property::Color(c) => {
                if let Some(c) = self.color_with(c, self.ctx.parent_color) {
                    self.ctx.color = c;
                    self.text().color = Some(c);
                }
            }
            Property::Direction(direction) => {
                self.ctx.rtl = matches!(direction, CssDirection::Rtl);
            }
            // Early so this element's own `light-dark()`s (its `color` above included)
            // resolve against its used scheme, whatever the declaration order. The
            // cascade applies only the winning declaration (see `css/cascade/`).
            Property::ColorScheme(scheme) => self.apply_color_scheme(*scheme),
            _ => return false,
        }
        true
    }

    fn apply_color_scheme(&mut self, scheme: CssColorScheme) {
        self.ctx.color_scheme = ColorScheme {
            light: scheme.contains(CssColorScheme::Light),
            dark: scheme.contains(CssColorScheme::Dark),
        };
        self.ctx.dark = self.ctx.color_scheme.used_dark(self.ctx.media_dark);
    }

    pub fn apply(&mut self, p: &Property) {
        use Property as P;
        match p {
            P::Display(d) => self.display(d),
            // `apply_early` takes it in the cascade; kept here so a direct `apply` agrees.
            P::ColorScheme(scheme) => self.apply_color_scheme(*scheme),
            P::AccentColor(value) => {
                self.ctx.accent = match value {
                    ColorOrAuto::Auto => None,
                    ColorOrAuto::Color(color) => self.color(color),
                };
            }
            P::CaretColor(value) => {
                self.ctx.caret_color = match value {
                    ColorOrAuto::Auto => None,
                    ColorOrAuto::Color(color) => self.color(color),
                };
            }
            P::Visibility(v) => {
                self.s.visibility = Some(match v {
                    CssVisibility::Visible => Visibility::Visible,
                    _ => Visibility::Hidden,
                })
            }
            P::Position(pos) => {
                self.s.position = Some(match pos {
                    CssPosition::Absolute => Position::Absolute,
                    // Absolute within the window; the renderer lifts the box out of the scrolling page.
                    CssPosition::Fixed => Position::Absolute,
                    _ => Position::Relative,
                });
                self.position_static = matches!(pos, CssPosition::Static);
                self.fixed = matches!(pos, CssPosition::Fixed);
                self.sticky = matches!(pos, CssPosition::Sticky(_));
            }
            P::Top(v) | P::InsetBlockStart(v) => self.s.inset.top = self.lpa(v),
            P::Right(v) | P::InsetInlineEnd(v) => self.s.inset.right = self.lpa(v),
            P::Bottom(v) | P::InsetBlockEnd(v) => self.s.inset.bottom = self.lpa(v),
            P::Left(v) | P::InsetInlineStart(v) => self.s.inset.left = self.lpa(v),

            P::Width(v) | P::InlineSize(v) => {
                self.fit_width = matches!(
                    v,
                    Size::FitContent(_) | Size::FitContentFunction(_) | Size::MinContent(_) | Size::MaxContent(_)
                );
                self.s.size.width = self.size(v);
            }
            P::Height(v) | P::BlockSize(v) => self.s.size.height = self.size(v),
            P::MinWidth(v) | P::MinInlineSize(v) => self.s.min_size.width = self.size(v),
            P::MinHeight(v) | P::MinBlockSize(v) => self.s.min_size.height = self.size(v),
            P::MaxWidth(v) | P::MaxInlineSize(v) => self.s.max_size.width = self.max_size(v),
            P::MaxHeight(v) | P::MaxBlockSize(v) => self.s.max_size.height = self.max_size(v),
            P::AspectRatio(a) => {
                self.s.aspect_ratio = a.ratio.as_ref().map(|r| r.0 / r.1)
                    .filter(|r| r.is_finite() && *r > 0.0);
                self.s.aspect_ratio_from_image = Some(a.auto);
            }

            P::MarginTop(v) | P::MarginBlockStart(v) => self.s.margin.top = self.lpa(v),
            P::MarginRight(v) | P::MarginInlineEnd(v) => self.s.margin.right = self.lpa(v),
            P::MarginBottom(v) | P::MarginBlockEnd(v) => self.s.margin.bottom = self.lpa(v),
            P::MarginLeft(v) | P::MarginInlineStart(v) => self.s.margin.left = self.lpa(v),
            P::PaddingTop(v) | P::PaddingBlockStart(v) => self.s.padding.top = self.lpa_definite(v),
            P::PaddingRight(v) | P::PaddingInlineEnd(v) => self.s.padding.right = self.lpa_definite(v),
            P::PaddingBottom(v) | P::PaddingBlockEnd(v) => self.s.padding.bottom = self.lpa_definite(v),
            P::PaddingLeft(v) | P::PaddingInlineStart(v) => self.s.padding.left = self.lpa_definite(v),

            P::FlexDirection(d, _) => {
                self.s.flex_direction = Some(match d {
                    CssFlexDirection::Row => FlexDirection::Row,
                    CssFlexDirection::RowReverse => FlexDirection::RowReverse,
                    CssFlexDirection::Column => FlexDirection::Column,
                    CssFlexDirection::ColumnReverse => FlexDirection::ColumnReverse,
                })
            }
            P::FlexWrap(w, _) => {
                self.s.flex_wrap = Some(match w {
                    CssFlexWrap::NoWrap => FlexWrap::NoWrap,
                    CssFlexWrap::Wrap => FlexWrap::Wrap,
                    CssFlexWrap::WrapReverse => FlexWrap::WrapReverse,
                })
            }
            P::FlexGrow(n, _) => self.s.flex_grow = Some(*n),
            P::FlexShrink(n, _) => self.s.flex_shrink = Some(*n),
            P::FlexBasis(v, _) => self.s.flex_basis = self.lpa(v),
            P::AlignItems(a, _) => self.s.align_items = align_items(a),
            P::AlignSelf(a, _) => self.s.align_self = align_self(a),
            P::AlignContent(a, _) => self.s.align_content = align_content(a),
            P::JustifyContent(j, _) => self.s.justify_content = justify_content(j),
            P::RowGap(g) => self.s.gap.height = self.gap(g),
            P::ColumnGap(g) => self.s.gap.width = self.gap(g),

            P::GridTemplateColumns(t) => {
                self.grid_column_lines = self.grid_line_names(t);
                self.s.grid_template_columns = self.grid_template(t);
            }
            P::GridTemplateRows(t) => {
                self.grid_row_lines = self.grid_line_names(t);
                self.s.grid_template_rows = self.grid_template(t);
            }
            P::GridAutoColumns(l) => self.s.grid_auto_columns = Some(l.0.iter().map(|t| self.track(t)).collect()),
            P::GridAutoRows(l) => self.s.grid_auto_rows = Some(l.0.iter().map(|t| self.track(t)).collect()),
            P::JustifySelf(j) => self.s.justify_self = justify_self(j),
            P::JustifyItems(j) => self.s.justify_items = justify_items(j),
            P::GridColumnStart(l) => self.grid_location().column.start = self.grid_line(l, 2),
            P::GridColumnEnd(l) => self.grid_location().column.end = self.grid_line(l, 3),
            P::GridRowStart(l) => self.grid_location().row.start = self.grid_line(l, 0),
            P::GridRowEnd(l) => self.grid_location().row.end = self.grid_line(l, 1),
            P::GridTemplateAreas(a) => self.grid_areas = grid_areas(a),
            P::GridAutoFlow(f) => {
                let dense = f.contains(CssGridAutoFlow::Dense);
                self.s.grid_auto_flow = Some(match f.contains(CssGridAutoFlow::Column) {
                    false if dense => GridAutoFlow::RowDense,
                    false => GridAutoFlow::Row,
                    true if dense => GridAutoFlow::ColumnDense,
                    true => GridAutoFlow::Column,
                })
            }

            P::BackgroundColor(c) => {
                if let Some(c) = self.color(c) {
                    self.s.background = Some(Fill::from(c));
                    self.bg = Some(c);
                    self.gradient_mid = None;
                }
            }
            P::BackgroundImage(images) => self.background_image(images),
            P::MaskImage(images, _) => {
                self.mask_url = None;
                self.mask_gradient = None;
                if images.len() > 1 {
                    warn_once("multiple mask-image layers (using the first)");
                }
                match images.first() {
                    // Icon masks: the element's background, cut by the image (see cascade).
                    Some(Image::Url(url)) => self.mask_url = Some(url.url.to_string()),
                    // Gradient masks: the element's own rendering, faded by the gradient.
                    Some(Image::Gradient(g)) => self.mask_gradient = self.mask_gradient_of(g),
                    Some(Image::None) => {
                        // An explicit `none`, kept (stop-less) so it clears a base mask.
                        self.mask_gradient = Some(MaskGradient {
                            angle: 180.0,
                            stops: Vec::new(),
                            luminance: false,
                        });
                    }
                    Some(_) => warn_once("mask-image other than url() or linear-gradient()"),
                    None => {}
                }
            }
            P::MaskMode(modes) => {
                self.mask_luminance = matches!(modes.first(), Some(CssMaskMode::Luminance));
            }
            P::Mask(..) => {
                warn_once("mask shorthand (use mask-image)");
            }
            P::MaskRepeat(repeats, _) => {
                // Mask layers are drawn once, centered and contained. That is exactly
                // `no-repeat`; actual tiling is not composited by this simple mask path.
                if repeats.iter().any(|r| {
                    r.x != BackgroundRepeatKeyword::NoRepeat || r.y != BackgroundRepeatKeyword::NoRepeat
                }) {
                    warn_once("mask-repeat other than no-repeat");
                }
            }
            P::Opacity(a) => self.s.opacity = Some(a.0),
            P::BoxShadow(shadows, _) => self.box_shadow(shadows),
            P::BackgroundSize(sizes) => {
                let auto_or = |l: &LengthPercentageOrAuto| match l {
                    LengthPercentageOrAuto::Auto => None,
                    LengthPercentageOrAuto::LengthPercentage(l) => self.lp(l),
                };
                let bg_sizes: Vec<_> = sizes
                    .iter()
                    .map(|s| match s {
                        BackgroundSize::Explicit { width, height } => [auto_or(width), auto_or(height)],
                        // A gradient has no proportions to keep: both fill the box.
                        BackgroundSize::Cover | BackgroundSize::Contain => [None, None],
                    })
                    .collect();
                let full = |l: &LengthPercentageOrAuto| {
                    matches!(l, LengthPercentageOrAuto::LengthPercentage(l) if self.lp(l) == Some(Lp::Fraction(1.0)))
                };
                let explicit = match sizes.first() {
                    Some(BackgroundSize::Explicit { width, height }) => [auto_or(width), auto_or(height)],
                    _ => [None, None],
                };
                let fit = match sizes.first() {
                    Some(BackgroundSize::Cover) => ObjectFit::Cover,
                    Some(BackgroundSize::Contain) => ObjectFit::Contain,
                    Some(BackgroundSize::Explicit { width, height }) if full(width) && full(height) => ObjectFit::Fill,
                    _ => ObjectFit::None,
                };
                self.bg_sizes = bg_sizes;
                self.bg_place.size = explicit;
                self.bg_place.fit = fit;
            }
            P::BackgroundPositionX(xs) => {
                self.bg_at[0] = xs
                    .iter()
                    .map(|x| origin_axis(self, x, |k| *k == HorizontalPositionKeyword::Right).unwrap_or(Lp::Px(0.0)))
                    .collect();
                let x = xs.first().map(|x| origin_axis(self, x, |k| *k == HorizontalPositionKeyword::Right));
                self.bg_place.at.0 = self.fraction(x.flatten());
            }
            P::BackgroundPositionY(ys) => {
                self.bg_at[1] = ys
                    .iter()
                    .map(|y| origin_axis(self, y, |k| *k == VerticalPositionKeyword::Bottom).unwrap_or(Lp::Px(0.0)))
                    .collect();
                let y = ys.first().map(|y| origin_axis(self, y, |k| *k == VerticalPositionKeyword::Bottom));
                self.bg_place.at.1 = self.fraction(y.flatten());
            }
            P::Custom(c) if c.name.as_ref() == "object-fit" => {
                self.image.fit = match crate::css::value_text(p).trim() {
                    "contain" => ObjectFit::Contain,
                    "cover" => ObjectFit::Cover,
                    "none" => ObjectFit::None,
                    "scale-down" => ObjectFit::ScaleDown,
                    _ => ObjectFit::Fill,
                }
            }
            P::Custom(c) if c.name.as_ref() == "object-position" => {
                if let Ok(pos) = CssPositionValue::parse_string(crate::css::value_text(p).trim()) {
                    let x = origin_axis(self, &pos.x, |k| *k == HorizontalPositionKeyword::Right);
                    let y = origin_axis(self, &pos.y, |k| *k == VerticalPositionKeyword::Bottom);
                    self.image.at = (self.fraction(x), self.fraction(y));
                }
            }
            P::Order(n, _) => self.order = *n,

            P::BorderTopWidth(w) | P::BorderBlockStartWidth(w) => self.widths[0] = self.border_width(w),
            P::BorderRightWidth(w) | P::BorderInlineEndWidth(w) => self.widths[1] = self.border_width(w),
            P::BorderBottomWidth(w) | P::BorderBlockEndWidth(w) => self.widths[2] = self.border_width(w),
            P::BorderLeftWidth(w) | P::BorderInlineStartWidth(w) => self.widths[3] = self.border_width(w),
            P::BorderTopStyle(s) | P::BorderBlockStartStyle(s) => self.border_style(0, s),
            P::BorderRightStyle(s) | P::BorderInlineEndStyle(s) => self.border_style(1, s),
            P::BorderBottomStyle(s) | P::BorderBlockEndStyle(s) => self.border_style(2, s),
            P::BorderLeftStyle(s) | P::BorderInlineStartStyle(s) => self.border_style(3, s),
            P::BorderTopColor(c) | P::BorderBlockStartColor(c) => self.border_colors.push((0, self.color(c))),
            P::BorderRightColor(c) | P::BorderInlineEndColor(c) => self.border_colors.push((1, self.color(c))),
            P::BorderBottomColor(c) | P::BorderBlockEndColor(c) => self.border_colors.push((2, self.color(c))),
            P::BorderLeftColor(c) | P::BorderInlineStartColor(c) => self.border_colors.push((3, self.color(c))),
            P::BorderTopLeftRadius(r, _) | P::BorderStartStartRadius(r) => self.s.corner_radii.top_left = self.radius(&r.0),
            P::BorderTopRightRadius(r, _) | P::BorderStartEndRadius(r) => self.s.corner_radii.top_right = self.radius(&r.0),
            P::BorderBottomRightRadius(r, _) | P::BorderEndEndRadius(r) => self.s.corner_radii.bottom_right = self.radius(&r.0),
            P::BorderBottomLeftRadius(r, _) | P::BorderEndStartRadius(r) => self.s.corner_radii.bottom_left = self.radius(&r.0),

            P::OverflowX(o) => {
                self.overflow_keywords[0] = *o;
                self.s.overflow.x = Some(overflow(o));
            }
            P::OverflowY(o) => {
                self.overflow_keywords[1] = *o;
                self.s.overflow.y = Some(overflow(o));
            }
            P::Custom(c) if c.name.as_ref().eq_ignore_ascii_case("scroll-behavior") => {
                if let Some(behavior) = ScrollBehavior::parse(&crate::css::value_text(p)) {
                    self.scroll_behavior = behavior;
                }
            }
            P::Cursor(c) => self.s.mouse_cursor = cursor(c.keyword),

            P::FontWeight(w) => {
                let w = match w {
                    CssFontWeight::Absolute(AbsoluteFontWeight::Weight(n)) => *n,
                    CssFontWeight::Absolute(AbsoluteFontWeight::Normal) => 400.0,
                    CssFontWeight::Absolute(AbsoluteFontWeight::Bold) => 700.0,
                    CssFontWeight::Bolder => 700.0,
                    CssFontWeight::Lighter => 300.0,
                };
                self.text().font_weight = Some(FontWeight(w));
            }
            P::FontStyle(s) => {
                self.text().font_style = Some(match s {
                    CssFontStyle::Normal => FontStyle::Normal,
                    CssFontStyle::Italic => FontStyle::Italic,
                    CssFontStyle::Oblique(_) => FontStyle::Oblique,
                })
            }
            P::LineHeight(l) => {
                let lh = match l {
                    LineHeight::Normal => DefiniteLength::Fraction(1.2),
                    LineHeight::Number(n) => DefiniteLength::Fraction(*n),
                    LineHeight::Length(DimensionPercentage::Percentage(p)) => DefiniteLength::Fraction(p.0),
                    LineHeight::Length(l) => match self.lp(l) {
                        Some(Lp::Px(v)) => DefiniteLength::Absolute(AbsoluteLength::Pixels(px(v))),
                        _ => return,
                    },
                };
                self.text().line_height = Some(lh);
            }
            P::TextAlign(a) => {
                let rtl = self.ctx.rtl;
                self.text().text_align = Some(match a {
                    CssTextAlign::Center => TextAlign::Center,
                    CssTextAlign::Right => TextAlign::Right,
                    CssTextAlign::End if rtl => TextAlign::Left,
                    CssTextAlign::End => TextAlign::Right,
                    CssTextAlign::Justify | CssTextAlign::JustifyAll => TextAlign::Justify,
                    CssTextAlign::Start | CssTextAlign::MatchParent if rtl => TextAlign::Right,
                    _ => TextAlign::Left,
                })
            }
            P::TextDecorationLine(line, _) => {
                let color = None;
                let thickness = px(1.0);
                let t = self.text();
                let underline = line.contains(TextDecorationLine::Underline);
                let overline = line.contains(TextDecorationLine::Overline);
                // GPUI has one underline slot; if both are present the underline wins.
                t.underline = (underline || overline).then_some(UnderlineStyle {
                    thickness,
                    color,
                    wavy: false,
                    line_style: DecorationLineStyle::Solid,
                    overline: overline && !underline,
                    offset: None,
                });
                t.strikethrough = line.contains(TextDecorationLine::LineThrough).then_some(StrikethroughStyle { thickness, color });
            }
            P::WhiteSpace(w) => {
                self.ctx.ws = match w {
                    CssWhiteSpace::Normal | CssWhiteSpace::NoWrap => Ws::Collapse,
                    CssWhiteSpace::PreLine => Ws::Lines,
                    _ => Ws::Preserve,
                };
                self.text().white_space = Some(match w {
                    CssWhiteSpace::NoWrap | CssWhiteSpace::Pre => WhiteSpace::Nowrap,
                    _ => WhiteSpace::Normal,
                })
            }
            P::TextDecorationColor(c, _) => self.decoration.0 = self.color(c),
            P::TextDecorationStyle(s, _) => {
                let (line_style, wavy) = match s {
                    TextDecorationStyle::Solid => (DecorationLineStyle::Solid, false),
                    TextDecorationStyle::Double => (DecorationLineStyle::Double, false),
                    TextDecorationStyle::Dotted => (DecorationLineStyle::Dotted, false),
                    TextDecorationStyle::Dashed => (DecorationLineStyle::Dashed, false),
                    TextDecorationStyle::Wavy => (DecorationLineStyle::Solid, true),
                };
                self.decoration.1 = line_style;
                self.decoration.2 = wavy;
            }
            P::TextDecorationThickness(t) => {
                self.decoration.3 = match t {
                    TextDecorationThickness::LengthPercentage(l) => match self.lp(l) {
                        Some(Lp::Px(v)) => Some(v),
                        Some(Lp::Fraction(f)) => Some(f * self.ctx.font_px),
                        None => None,
                    },
                    _ => None,
                }
            }
            P::FontVariantCaps(caps) => self.features[0] = Some(caps_features(caps)),
            // lightningcss does not expand the CSS2 `font-variant` shorthand; the caps token is
            // the only part gpuijs can use, as `font: small-caps ...` expands above.
            P::Custom(c) if c.name.as_ref() == "font-variant" => {
                let value = crate::css::value_text(p);
                for token in value.split_whitespace() {
                    let caps = match token {
                        "small-caps" => Some(lightningcss::properties::font::FontVariantCaps::SmallCaps),
                        "all-small-caps" => Some(lightningcss::properties::font::FontVariantCaps::AllSmallCaps),
                        "petite-caps" => Some(lightningcss::properties::font::FontVariantCaps::PetiteCaps),
                        "all-petite-caps" => Some(lightningcss::properties::font::FontVariantCaps::AllPetiteCaps),
                        "unicase" => Some(lightningcss::properties::font::FontVariantCaps::Unicase),
                        "titling-caps" => Some(lightningcss::properties::font::FontVariantCaps::TitlingCaps),
                        _ => None,
                    };
                    if let Some(caps) = caps {
                        self.features[0] = Some(caps_features(&caps));
                        break;
                    }
                }
            }
            P::Custom(c) if c.name.as_ref() == "font-variant-numeric" => {
                self.features[1] = Some(numeric_features(&crate::css::value_text(p)))
            }
            P::Custom(c) if c.name.as_ref() == "font-feature-settings" => {
                self.features[2] = Some(feature_settings(&crate::css::value_text(p)))
            }
            P::TextOverflow(o, _) => {
                self.text().text_overflow = match o {
                    CssTextOverflow::Ellipsis => Some(self.truncation("…")),
                    CssTextOverflow::Clip => None,
                }
            }

            P::AnimationName(names, _) => {
                self.animation.name = names.first().and_then(|n| match n {
                    AnimationName::None => None,
                    AnimationName::Ident(i) => Some(i.0.to_string()),
                    AnimationName::String(s) => Some(s.to_string()),
                })
            }
            P::AnimationDuration(times, _) => self.animation.duration = times.first().map(seconds),
            P::AnimationDelay(times, _) => self.animation.delay = times.first().map(seconds),
            P::AnimationTimingFunction(fns, _) => self.animation.easing = fns.first().map(easing),
            P::AnimationIterationCount(counts, _) => {
                self.animation.iterations = counts.first().map(|c| match c {
                    AnimationIterationCount::Number(n) => n.max(0.0),
                    AnimationIterationCount::Infinite => f32::INFINITY,
                })
            }
            P::AnimationDirection(dirs, _) => {
                self.animation.direction = dirs.first().map(|d| match d {
                    AnimationDirection::Normal => Direction::Normal,
                    AnimationDirection::Reverse => Direction::Reverse,
                    AnimationDirection::Alternate => Direction::Alternate,
                    AnimationDirection::AlternateReverse => Direction::AlternateReverse,
                })
            }
            P::AnimationFillMode(modes, _) => self.animation.fill_mode = modes.first().copied(),
            P::AnimationPlayState(states, _) => {
                self.animation.paused = states.first() == Some(&AnimationPlayState::Paused)
            }
            // Scroll/view timelines and composition have no meaning without them; time it is.
            P::AnimationTimeline(..) | P::AnimationComposition(..) | P::AnimationRangeStart(..)
            | P::AnimationRangeEnd(..) => {}
            P::TextTransform(t) => {
                self.ctx.case = match t.case {
                    TextTransformCase::None => TextCase::None,
                    TextTransformCase::Uppercase => TextCase::Upper,
                    TextTransformCase::Lowercase => TextCase::Lower,
                    TextTransformCase::Capitalize => TextCase::Capitalize,
                }
            }
            P::Filter(list, _) => {
                let filters = match list {
                    FilterList::Filters(fs) => fs.as_slice(),
                    FilterList::None => &[],
                };
                let mut out = GpuiFilter::IDENTITY;
                for f in filters {
                    match f {
                        Filter::Blur(l) => out.blur += px(self.length(l).unwrap_or(0.0).max(0.0)),
                        Filter::DropShadow(shadow) => {
                            if out.drop_shadow.is_none() {
                                let color = self
                                    .color(&shadow.color)
                                    .unwrap_or_else(|| gpui::black().into());
                                out.drop_shadow = Some(gpui::DropShadowSpec {
                                    offset: [
                                        self.length(&shadow.x_offset).unwrap_or(0.0),
                                        self.length(&shadow.y_offset).unwrap_or(0.0),
                                    ],
                                    blur: px(self.length(&shadow.blur).unwrap_or(0.0).max(0.0)),
                                    color,
                                });
                            }
                        }
                        Filter::Url(_) => warn_once("filter: url()"),
                        f => out.matrix = compose(&color_matrix(f), &out.matrix),
                    }
                }
                // Kept even when it changes nothing: a state's `filter: none` must replace the
                // base's filter (`grayscale hover:grayscale-0`); gpui skips identity filters.
                self.s.filter = Some(out);
            }
            // `blur()` blurs what is behind the box (on macOS); other functions are skipped.
            P::BackdropFilter(list, _) => {
                let filters = match list {
                    FilterList::Filters(fs) => fs.as_slice(),
                    FilterList::None => &[],
                };
                let mut blur = None;
                for f in filters {
                    match f {
                        Filter::Blur(l) => blur = self.length(l).filter(|&r| r > 0.0).map(|r| px(r).into()),
                        _ => warn_once("backdrop-filter other than blur()"),
                    }
                }
                self.s.backdrop_blur = blur;
            }
            // Rotation and scaling (SVG only) turn about the center, which is what Radix's
            // transform-origins describe closely enough for an animation's few frames.
            P::TransformOrigin(pos, _) => {
                let x = origin_axis(self, &pos.x, |k| *k == HorizontalPositionKeyword::Right);
                let y = origin_axis(self, &pos.y, |k| *k == VerticalPositionKeyword::Bottom);
                let center = Some(Lp::Fraction(0.5));
                self.s.transform_origin = match (x, y) {
                    (Some(x), Some(y)) if (Some(x), Some(y)) != (center, center) => Some(point(x.into(), y.into())),
                    _ => None,
                };
            }
            // `inset(50%)` or more clips the whole box away (Tailwind's sr-only): as if hidden.
            // Other shapes ride the element's gpui group, clipped as it composites.
            P::ClipPath(shape, _) => {
                let text = crate::css::value_text(p);
                let fully_inset = text
                    .strip_prefix("inset(")
                    .and_then(|r| r.trim_end_matches(')').trim().strip_suffix('%'))
                    .and_then(|n| n.parse::<f32>().ok())
                    .is_some_and(|n| n >= 50.0);
                self.s.clip_path = None;
                self.clip_polygon = None;
                if fully_inset {
                    self.s.visibility = Some(Visibility::Hidden);
                } else if matches!(shape, CssClipPath::None) {
                    // Kept as a full-box inset, so it clears a base shape in a state style
                    // (the way `filter: none` keeps an identity filter).
                    self.s.clip_path = Some(GpuiClipPath::Inset {
                        top: DefiniteLength::Fraction(0.0),
                        right: DefiniteLength::Fraction(0.0),
                        bottom: DefiniteLength::Fraction(0.0),
                        left: DefiniteLength::Fraction(0.0),
                        radii: [DefiniteLength::Fraction(0.0); 4],
                    });
                } else if let Some(shape) = self.clip_path(shape, &text) {
                    self.s.clip_path = Some(shape);
                } else if text != "none" {
                    warn_once("clip-path");
                }
            }
            P::MixBlendMode(mode) => {
                self.s.mix_blend_mode = Some(match mode {
                    CssBlendMode::Normal => GpuiBlendMode::Normal,
                    CssBlendMode::Multiply => GpuiBlendMode::Multiply,
                    CssBlendMode::Screen => GpuiBlendMode::Screen,
                    CssBlendMode::Overlay => GpuiBlendMode::Overlay,
                    CssBlendMode::Darken => GpuiBlendMode::Darken,
                    CssBlendMode::Lighten => GpuiBlendMode::Lighten,
                    CssBlendMode::ColorDodge => GpuiBlendMode::ColorDodge,
                    CssBlendMode::ColorBurn => GpuiBlendMode::ColorBurn,
                    CssBlendMode::HardLight => GpuiBlendMode::HardLight,
                    CssBlendMode::SoftLight => GpuiBlendMode::SoftLight,
                    CssBlendMode::Difference => GpuiBlendMode::Difference,
                    CssBlendMode::Exclusion => GpuiBlendMode::Exclusion,
                    CssBlendMode::Hue => GpuiBlendMode::Hue,
                    CssBlendMode::Saturation => GpuiBlendMode::Saturation,
                    CssBlendMode::Color => GpuiBlendMode::Color,
                    CssBlendMode::Luminosity => GpuiBlendMode::Luminosity,
                    CssBlendMode::PlusDarker | CssBlendMode::PlusLighter => {
                        warn_once("mix-blend-mode: plus-darker/plus-lighter");
                        GpuiBlendMode::Normal
                    }
                });
            }
            P::OverflowWrap(w) | P::WordWrap(w) => {
                self.text().word_break = Some(match w {
                    OverflowWrap::Normal => WordBreak::Normal,
                    OverflowWrap::BreakWord => WordBreak::BreakWord,
                    OverflowWrap::Anywhere => WordBreak::Anywhere,
                })
            }
            // shortcut: `normal` and `keep-all` leave `overflow-wrap`'s choice alone; CJK text
            // breaks as gpui breaks it either way.
            P::WordBreak(w) => {
                if matches!(w, CssWordBreak::BreakAll | CssWordBreak::BreakWord) {
                    self.text().word_break = Some(WordBreak::Anywhere);
                }
            }
            P::TextIndent(indent) => {
                use lightningcss::values::percentage::DimensionPercentage as Dp;
                match &indent.value {
                    Dp::Dimension(v) => {
                        if let Some(pxv) = self.length_value(v, self.ctx.font_px) {
                            self.text().text_indent = Some(gpui::px(pxv));
                        }
                    }
                    // A percentage of the containing block's width, unknown here; calc mixing one
                    // the same. Px/em/rem indents are the common case.
                    _ => warn_once("text-indent in percentages"),
                }
                // `each-line` and `hanging` keywords are not supported either.
            }
            P::LetterSpacing(Spacing::Normal) => self.text().letter_spacing = Some(px(0.0)),
            P::LetterSpacing(Spacing::Length(l)) => {
                if let Some(v) = self.length(l) {
                    self.text().letter_spacing = Some(px(v));
                }
            }
            P::WordSpacing(Spacing::Normal) => self.text().word_spacing = Some(px(0.0)),
            P::WordSpacing(Spacing::Length(l)) => {
                if let Some(v) = self.length(l) {
                    self.text().word_spacing = Some(px(v));
                }
            }
            // Only meaningful with `display: -webkit-box`, which is the line-clamp idiom.
            P::BoxOrient(..) => {}
            P::Custom(c) if c.name.as_ref() == "float" => {
                self.float = match crate::css::value_text(p).trim() {
                    "left" | "inline-start" => Some(Float::Left),
                    "right" | "inline-end" => Some(Float::Right),
                    _ => None,
                };
            }
            // shortcut: one string (or none); counters, attr() and images generate nothing.
            P::Custom(c) if c.name.as_ref() == "content" => self.content = content_text(&crate::css::value_text(p)),
            // shortcut: `counter-set` starts a counter over, as `counter-reset` does.
            P::Custom(c) if matches!(c.name.as_ref(), "counter-reset" | "counter-set" | "counter-increment") => {
                let reset = c.name.as_ref() != "counter-increment";
                let mut list = Vec::new();
                for word in crate::css::value_text(p).split_whitespace() {
                    match (word.parse::<i32>(), list.last_mut()) {
                        (Ok(n), Some((_, v))) => *v = n,
                        (Ok(_), None) => {}
                        (Err(_), _) if word == "none" => {}
                        (Err(_), _) => list.push((word.to_owned(), if reset { 0 } else { 1 })),
                    }
                }
                let counters = self.counters.get_or_insert_with(Default::default);
                *(if reset { &mut counters.reset } else { &mut counters.increment }) = list;
            }
            // shortcut: `none` or not; the SVG-only values (`visiblePainted`, `stroke`...) count as `auto`.
            // SVG text placement, unknown to lightningcss; drawn as attributes (see `presentation`).
            P::Custom(c) if matches!(c.name.as_ref(), "text-anchor" | "dominant-baseline") => {
                let name = match c.name.as_ref() {
                    "text-anchor" => "text-anchor",
                    _ => "dominant-baseline",
                };
                self.presentation.retain(|(k, _)| *k != name);
                self.presentation.push((name, crate::css::value_text(p)));
            }
            P::Custom(c) if matches!(c.name.as_ref(), "app-region" | "-webkit-app-region") => {
                self.app_region = match crate::css::value_text(p).trim() {
                    "drag" => Some(AppRegion::Drag),
                    "no-drag" => Some(AppRegion::NoDrag),
                    _ => None,
                };
            }
            // `scrollbar-width` and `scrollbar-color` are unknown to lightningcss; both inherit,
            // so the context is seeded with the parent's and only a recognized keyword replaces it.
            P::Custom(c) if c.name.as_ref() == "scrollbar-width" => {
                match crate::css::value_text(p).trim().to_ascii_lowercase().as_str() {
                    "thin" => self.ctx.scrollbar_width = ScrollbarWidth::Thin,
                    "none" => self.ctx.scrollbar_width = ScrollbarWidth::None,
                    "auto" | "initial" | "revert" | "revert-layer" => {
                        self.ctx.scrollbar_width = ScrollbarWidth::Auto
                    }
                    _ => {}
                }
            }
            P::Custom(c) if c.name.as_ref() == "scrollbar-color" => {
                let text = crate::css::value_text(p);
                match text.trim().to_ascii_lowercase().as_str() {
                    "auto" | "initial" | "revert" | "revert-layer" => self.ctx.scrollbar_color = None,
                    "inherit" | "unset" => {}
                    _ => {
                        let words = top_level_words(text.trim());
                        let color = |w: &str| {
                            CssColor::parse_string(w)
                                .ok()
                                .and_then(|c| self.color(&c))
                        };
                        if words.len() == 2
                            && let (Some(thumb), Some(track)) = (color(words[0]), color(words[1]))
                        {
                            self.ctx.scrollbar_color = Some((thumb, track));
                        }
                    }
                }
            }
            P::Custom(c) if c.name.as_ref() == crate::css::cascade::OKLAB_GRADIENT => self.bg_space = gpui::ColorSpace::Oklab,
            P::Custom(c) if c.name.as_ref() == crate::css::cascade::OKLCH_GRADIENT => self.bg_space = gpui::ColorSpace::Oklch,
            // A control without its native look keeps none of the UA sheet's drawing of it (the
            // checkbox tick); author images set after this still apply.
            // shortcut: an author image from a rule cascading before `appearance: none` goes too.
            P::Appearance(a, _) => {
                self.native_appearance = !matches!(a, lightningcss::properties::ui::Appearance::None);
                if !self.native_appearance {
                    self.bg_url = None;
                    self.bg_layers.clear();
                }
            }
            // shortcut: applies to the underline set on the same element, not one it inherits.
            P::Custom(c) if c.name.as_ref() == "text-underline-offset" => {
                let text = crate::css::value_text(p);
                self.decoration.4 = CssLength::parse_string(text.trim()).ok().and_then(|l| self.length(&l));
            }
            // `text-wrap` is `-mode` (Tailwind's `text-nowrap`) and `-style` together.
            // shortcut: `pretty` wraps as `wrap` does.
            P::Custom(c) if matches!(c.name.as_ref(), "text-wrap" | "text-wrap-mode" | "text-wrap-style") => {
                for word in crate::css::value_text(p).split_whitespace() {
                    match word {
                        "nowrap" => self.text().white_space = Some(WhiteSpace::Nowrap),
                        "wrap" => self.text().white_space = Some(WhiteSpace::Normal),
                        "balance" => self.text().balance = Some(true),
                        "auto" | "pretty" | "stable" => self.text().balance = Some(false),
                        _ => {}
                    }
                }
            }
            P::Custom(c) if c.name.as_ref() == "field-sizing" => {
                self.field_grows = crate::css::value_text(p).trim() == "content";
            }
            P::Custom(c) if c.name.as_ref() == "pointer-events" => {
                self.ctx.no_pointer = crate::css::value_text(p).trim() == "none";
            }
            P::Custom(c) if matches!(c.name.as_ref(), "-webkit-line-clamp" | "line-clamp") => {
                let n = crate::css::value_text(p).trim().parse().ok();
                self.text().line_clamp = n;
                // A clamped block ends in an ellipsis, as browsers draw it.
                if n.is_some() {
                    let truncation = self.truncation("…");
                    self.text().text_overflow.get_or_insert(truncation);
                }
            }
            P::ZIndex(z) => {
                self.z_index = match z {
                    ZIndex::Integer(i) => Some(*i),
                    ZIndex::Auto => None,
                }
            }
            P::Fill(paint) => self.fill = self.paint(paint),
            // Drawn as the attributes they also are, which CSS overrides (MUI X Charts' dashed grid
            // lines and translucent hover band).
            P::FillOpacity(..)
            | P::FillRule(..)
            | P::StrokeOpacity(..)
            | P::StrokeWidth(..)
            | P::StrokeLinecap(..)
            | P::StrokeLinejoin(..)
            | P::StrokeDasharray(..)
            | P::StrokeDashoffset(..)
            | P::ShapeRendering(..) => {
                let name = match p {
                    P::FillOpacity(..) => "fill-opacity",
                    P::FillRule(..) => "fill-rule",
                    P::StrokeOpacity(..) => "stroke-opacity",
                    P::StrokeWidth(..) => "stroke-width",
                    P::StrokeLinecap(..) => "stroke-linecap",
                    P::StrokeLinejoin(..) => "stroke-linejoin",
                    P::StrokeDasharray(..) => "stroke-dasharray",
                    P::ShapeRendering(..) => "shape-rendering",
                    _ => "stroke-dashoffset",
                };
                self.presentation.retain(|(k, _)| *k != name);
                self.presentation.push((name, crate::css::value_text(p)));
            }
            P::Stroke(paint) => self.stroke = self.paint(paint),
            P::Rotate(r) => {
                self.rotate_none = matches!(r, Rotate::None);
                self.rotate_property = match r {
                    Rotate::None => None,
                    // Only rotation in the screen plane; a 3D axis has no 2D meaning.
                    Rotate::XYZ { x, y, angle, .. } if *x == 0.0 && *y == 0.0 => Some(angle.to_degrees()),
                    Rotate::XYZ { .. } => {
                        warn_once("rotate about an x or y axis");
                        None
                    }
                }
            }
            P::Scale(sc) => {
                self.scale_none = matches!(sc, Scale::None);
                self.scale_property = match sc {
                    Scale::None => None,
                    Scale::XYZ { x, y, .. } => Some(point(number(x), number(y))),
                }
            }
            P::TransitionProperty(ids, _) => {
                self.transition.properties = Some(ids.iter().map(|id| id.name().to_owned()).collect())
            }
            P::TransitionDuration(times, _) => self.transition.duration = times.first().map(seconds),
            P::TransitionDelay(times, _) => self.transition.delay = times.first().map(seconds),
            P::TransitionTimingFunction(fns, _) => self.transition.easing = fns.first().map(easing),
            P::OutlineWidth(w) => self.outline.0 = self.border_width(w).unwrap_or(0.0),
            P::OutlineStyle(s) => {
                self.outline.1 = matches!(s, OutlineStyle::LineStyle(LineStyle::None | LineStyle::Hidden))
            }
            P::OutlineColor(c) => self.outline.2 = self.color(c),
            P::Custom(c) if c.name.as_ref() == "outline-offset" => {
                let text = crate::css::value_text(p);
                self.outline_offset = CssLength::parse_string(text.trim()).ok().and_then(|l| self.length(&l)).unwrap_or(0.0);
            }

            // Effectively always true here, or purely cosmetic hints with no gpui equivalent.
            P::Translate(t) => {
                self.translate_seen = true;
                self.translate_property = match t {
                    Translate::None => [(0.0, 0.0); 2],
                    Translate::XYZ { x, y, .. } => {
                        let (lengths, extra) = self.translation(x, y);
                        let mut out = [(0.0, 0.0); 2];
                        if let Some(t) = lengths {
                            let (x, y) = (length_parts(t.x), length_parts(t.y));
                            out = [
                                (x.0 + out[0].0, x.1 + out[0].1),
                                (y.0 + out[1].0, y.1 + out[1].1),
                            ];
                        }
                        if let Some(t) = extra {
                            out[0].1 += f32::from(t.x);
                            out[1].1 += f32::from(t.y);
                        }
                        out
                    }
                };
            }
            // Only the translate parts of a transform list; other functions are reported.
            P::Transform(list, _) => self.transform_list(list),
            P::ContainerType(t) => {
                self.contain_inline = matches!(t, ContainerType::InlineSize | ContainerType::Size)
            }
            P::ContainerName(names) => {
                self.container_names = match names {
                    ContainerNameList::Names(n) => n.iter().map(|n| n.0.0.to_string()).collect(),
                    ContainerNameList::None => Vec::new(),
                }
            }
            // What `font: inherit` expands to; other values have no gpui equivalent.
            P::FontStretch(..) if matches!(crate::css::value_text(p).as_str(), "normal" | "100%") => {}
            P::BorderSpacing(s) => {
                self.table.spacing = Some((self.length(&s.0).unwrap_or(0.0), self.length(&s.1).unwrap_or(0.0)))
            }
            P::VerticalAlign(v) => {
                use lightningcss::properties::font::{VerticalAlign as CssVAlign, VerticalAlignKeyword as K};
                self.table.valign = Some(match v {
                    CssVAlign::Keyword(K::Top | K::TextTop) => VAlign::Top,
                    CssVAlign::Keyword(K::Middle) => VAlign::Middle,
                    CssVAlign::Keyword(K::Bottom | K::TextBottom) => VAlign::Bottom,
                    CssVAlign::Keyword(K::Sub) => VAlign::Sub,
                    CssVAlign::Keyword(K::Super) => VAlign::Super,
                    CssVAlign::Length(l) => VAlign::Raise(match l {
                        DimensionPercentage::Dimension(v) => self.length_value(v, self.ctx.font_px).unwrap_or(0.0),
                        // A percentage of the line height; 1.2x the font size approximates it.
                        DimensionPercentage::Percentage(p) => p.0 * self.ctx.font_px * 1.2,
                        _ => 0.0,
                    }),
                    _ => VAlign::Baseline,
                })
            }
            P::Custom(c) if c.name.as_ref() == "border-collapse" => {
                self.table.collapse = Some(crate::css::value_text(p).trim() == "collapse")
            }
            P::Custom(c) if c.name.as_ref() == "table-layout" => {
                self.table.fixed = crate::css::value_text(p).trim() == "fixed"
            }
            // shortcut: border-box is the default (Tailwind's and MUI's); only a declared
            // content-box is honored, as `box-sizing: inherit` isn't resolved.
            P::BoxSizing(b, _) => {
                self.s.content_box = Some(*b == lightningcss::properties::size::BoxSizing::ContentBox)
            }
            P::Resize(r) => self.resize = Some(*r),
            // Old flexbox spellings Emotion writes beside the standard properties, which are applied.
            | P::BoxFlex(..)
            | P::BoxFlexGroup(..)
            | P::BoxOrdinalGroup(..)
            | P::BoxAlign(..)
            | P::BoxPack(..)
            | P::BoxDirection(..)
            | P::BoxLines(..)
            | P::FlexPositive(..)
            | P::FlexNegative(..)
            | P::FlexPreferredSize(..)
            | P::FlexOrder(..)
            | P::FlexPack(..)
            | P::FlexAlign(..)
            | P::FlexItemAlign(..)
            | P::FlexLinePack(..)
            // Only native widgets follow these.
            | P::PrintColorAdjust(..)
            // shortcut: the last line is aligned as the others; MUI sets it on one-line selects.
            | P::TextAlignLast(..)
            | P::TextSizeAdjust(..)
            | P::TabSize(..)
            | P::TextRendering(..)
            | P::ListStyleImage(..)
            | P::UserSelect(..)
            // shortcut: where scrolling into view stops; elements scroll flush to the edge.
            | P::ScrollMarginTop(..)
            | P::ScrollMarginBottom(..)
            | P::ScrollMarginLeft(..)
            | P::ScrollMarginRight(..)
            | P::ScrollMarginBlockStart(..)
            | P::ScrollMarginBlockEnd(..)
            | P::ScrollMarginInlineStart(..)
            | P::ScrollMarginInlineEnd(..)
            | P::ScrollPaddingTop(..)
            | P::ScrollPaddingBottom(..)
            | P::ScrollPaddingLeft(..)
            | P::ScrollPaddingRight(..)
            | P::ScrollPaddingBlockStart(..)
            | P::ScrollPaddingBlockEnd(..)
            | P::ScrollPaddingInlineStart(..)
            | P::ScrollPaddingInlineEnd(..)
            // Longhands every `background:` shorthand expands into that aren't drawn.
            | P::BackgroundAttachment(..)
            // Cascade order already applied the reset; the surviving `all` marker itself draws nothing.
            | P::All(..)
            | P::FontSize(..)
            | P::Color(..)
            | P::Custom(..)
            | P::Unparsed(..) => {}
            P::ListStyleType(t) => {
                self.list.marker = Some(match t {
                    ListStyleType::None => Marker::None,
                    ListStyleType::String(s) => Marker::Text(s.to_string()),
                    ListStyleType::CounterStyle(CounterStyle::Predefined(p)) => match p {
                        PredefinedCounterStyle::Disc => Marker::Disc,
                        PredefinedCounterStyle::Circle => Marker::Circle,
                        PredefinedCounterStyle::Square => Marker::Square,
                        PredefinedCounterStyle::DecimalLeadingZero => Marker::DecimalLeadingZero,
                        PredefinedCounterStyle::LowerRoman => Marker::LowerRoman,
                        PredefinedCounterStyle::UpperRoman => Marker::UpperRoman,
                        PredefinedCounterStyle::LowerAlpha | PredefinedCounterStyle::LowerLatin => Marker::LowerAlpha,
                        PredefinedCounterStyle::UpperAlpha | PredefinedCounterStyle::UpperLatin => Marker::UpperAlpha,
                        PredefinedCounterStyle::DisclosureOpen => Marker::Text("▼\u{a0}".into()),
                        PredefinedCounterStyle::DisclosureClosed => Marker::Text("▶\u{a0}".into()),
                        _ => Marker::Decimal,
                    },
                    ListStyleType::CounterStyle(_) => {
                        warn_once("custom counter styles (decimal)");
                        Marker::Decimal
                    }
                })
            }
            // shortcut: the first shadow, unblurred.
            P::TextShadow(shadows) => {
                self.text_shadow = Some(shadows.first().and_then(|t| {
                    Some((self.color(&t.color)?, self.length(&t.x_offset)?, self.length(&t.y_offset)?))
                }))
            }
            P::ListStylePosition(p) => self.list.inside = Some(*p == ListStylePosition::Inside),
            P::BackgroundRepeat(repeats) => {
                let on = |k: &BackgroundRepeatKeyword| *k != BackgroundRepeatKeyword::NoRepeat;
                self.bg_repeats = repeats.iter().map(|r| [on(&r.x), on(&r.y)]).collect();
            }
            P::BackgroundOrigin(origins) => {
                if let Some(origin) = origins.first() {
                    self.bg_origin = match origin {
                        BackgroundOrigin::BorderBox => crate::css::props::BgBox::BorderBox,
                        BackgroundOrigin::PaddingBox => crate::css::props::BgBox::PaddingBox,
                        BackgroundOrigin::ContentBox => crate::css::props::BgBox::ContentBox,
                    };
                }
            }
            P::BackgroundClip(clips, _) => {
                self.clip_text = clips.contains(&BackgroundClip::Text);
                if let Some(clip) = clips.iter().find(|c| **c != BackgroundClip::Text) {
                    self.bg_clip = match clip {
                        BackgroundClip::PaddingBox | BackgroundClip::Border => crate::css::props::BgBox::PaddingBox,
                        BackgroundClip::ContentBox => crate::css::props::BgBox::ContentBox,
                        _ => crate::css::props::BgBox::BorderBox,
                    };
                }
            }
            other => warn_once(other.property_id().name()),
        }
    }
}
