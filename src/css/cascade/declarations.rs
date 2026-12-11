use gpui::{Hsla, Rgba};
use lightningcss::declaration::DeclarationBlock;
use lightningcss::properties::custom::{CustomProperty, CustomPropertyName, TokenList};
use lightningcss::properties::{Property, PropertyId};
use lightningcss::stylesheet::{ParserOptions, StyleAttribute};
use lightningcss::values::color::{CssColor, RGBA};
use lightningcss::values::string::CowArcStr;
use static_self::IntoOwned;

use crate::css::value_text;

use super::{OKLAB_GRADIENT, OKLCH_GRADIENT};
use super::substitute;

pub(super) fn parse_inline(text: &str) -> DeclarationBlock<'static> {
    match StyleAttribute::parse(text, ParserOptions::default()) {
        Ok(attr) => attr.declarations.into_owned(),
        Err(e) => {
            eprintln!("[gpuijs] invalid inline style {text:?}: {e}");
            DeclarationBlock::default()
        }
    }
}

/// Declarations in cascade order, `var()`s substituted and shorthands expanded to longhands.
/// `parent_bg` is what `background: inherit` takes.
pub(super) fn resolve<'a>(
    decls: impl Iterator<Item = &'a Property<'static>>,
    lookup: &dyn Fn(&str) -> Option<&'a str>,
    parent_bg: Hsla,
) -> Vec<Property<'static>> {
    let mut resolved = Vec::new();
    for d in decls {
        match d {
            // Unknown to lightningcss, but how Tailwind's `line-clamp-*` limits lines, what lets
            // presses through an overlay, what makes a custom title bar draggable, and how tables
            // lay out.
            Property::Custom(c)
                if matches!(
                    c.name.as_ref(),
                    "-webkit-line-clamp"
                        | "line-clamp"
                        | "pointer-events"
                        | "app-region"
                        | "-webkit-app-region"
                        | "text-anchor"
                        | "dominant-baseline"
                        | "border-collapse"
                        | "table-layout"
                        | "field-sizing"
                        | "float"
                        | "zoom"
                ) =>
            {
                resolved.push(d.clone())
            }
            // Unknown to lightningcss, so not an unparsed `var()` either: Tailwind's `before:` and
            // `after:` give `content: var(--tw-content)`, and `tabular-nums` a list of `var()`s.
            // `scrollbar-width`/`scrollbar-color` (`scrollbar-color: var(--border) transparent`)
            // get their `var()`s substituted here too, as every other property's are.
            Property::Custom(c)
                if c.name.as_ref().eq_ignore_ascii_case("scroll-behavior") || matches!(
                    c.name.as_ref(),
                    "scrollbar-width"
                        | "scrollbar-color"
                        | "content"
                        | "font-variant"
                        | "font-variant-numeric"
                        | "font-feature-settings"
                        | "object-fit"
                        | "object-position"
                        | "outline-offset"
                        | "text-underline-offset"
                        | "text-wrap"
                        | "text-wrap-mode"
                        | "text-wrap-style"
                        | "counter-reset"
                        | "counter-set"
                        | "counter-increment"
                ) =>
            {
                if let Some(text) = substitute(&value_text(d), lookup, 0)
                    && let Ok(p) =
                        Property::parse_string(d.property_id(), &text, ParserOptions::default())
                {
                    resolved.push(p.into_owned());
                } else {
                    // Invalid at computed-value time: behaves as `unset` (see below).
                    let mut ids = Vec::new();
                    leaf_ids(d.property_id(), &mut ids);
                    resolved.retain(|p: &Property| !ids.contains(&p.property_id()));
                }
            }
            // Unknown to lightningcss and not drawn, but changing what a page looks like: reported.
            Property::Custom(c)
                if matches!(
                    c.name.as_ref(),
                    "columns"
                        | "column-count"
                        | "column-width"
                        | "writing-mode"
                        | "zoom"
                        | "shape-outside"
                        | "initial-letter"
                        | "-webkit-text-stroke"
                        | "background-blend-mode"
                ) =>
            {
                crate::css::warn_once(c.name.as_ref())
            }
            Property::Custom(_) => {}
            // `all` resets every ordinary longhand declared so far in cascade order; declarations
            // after it still apply. Inherited properties then naturally behave as `unset`/`inherit`
            // because builders start from the inherited values. shortcut: `initial` keeps those
            // inherited values too, and `revert(-layer)` does not roll back origins exactly.
            Property::All(_) => {
                resolved.clear();
            }
            Property::Unparsed(u) => {
                let Some(text) = substitute(&value_text(d), lookup, 0) else {
                    // Invalid at computed-value time (unresolvable `var()`): behaves as
                    // `unset`, cancelling earlier declarations of the property instead of
                    // dropping out of the cascade and letting a lower-priority one through.
                    let mut ids = Vec::new();
                    leaf_ids(u.property_id.clone(), &mut ids);
                    resolved.retain(|p: &Property| !ids.contains(&p.property_id()));
                    continue;
                };
                // shortcut: CSS-wide keywords cancel earlier declarations, so the property falls back to
                // inheriting (inherited props) or its initial value; exact for preflight's `color: inherit`.
                if matches!(
                    text.trim(),
                    "inherit" | "initial" | "unset" | "revert" | "revert-layer"
                ) {
                    let mut ids = Vec::new();
                    leaf_ids(u.property_id.clone(), &mut ids);
                    resolved.retain(|p: &Property| !ids.contains(&p.property_id()));
                    // `background: inherit` (vaul's drawer `::after` extends the drawer so).
                    // shortcut: the opaque color behind the parent's children stands in for the
                    // parent's background color, which it is when that is opaque.
                    if text.trim() == "inherit"
                        && matches!(
                            u.property_id,
                            PropertyId::Background | PropertyId::BackgroundColor
                        )
                    {
                        let c = Rgba::from(parent_bg);
                        let byte = |v: f32| (v * 255.0).round() as u8;
                        let color = CssColor::RGBA(RGBA::new(byte(c.r), byte(c.g), byte(c.b), c.a));
                        resolved.push(Property::BackgroundColor(color));
                    }
                    // `color-scheme: initial`/`revert` is `normal` (neither scheme, so
                    // used light), not the parent's: an inherited `dark`-only ancestor
                    // must not survive it.
                    if matches!(u.property_id, PropertyId::ColorScheme)
                        && matches!(text.trim(), "initial" | "revert" | "revert-layer")
                    {
                        resolved.push(Property::ColorScheme(
                            lightningcss::properties::ui::ColorScheme::empty(),
                        ));
                    }
                    // `height: inherit` (Base UI's progress indicator fills its track so).
                    // shortcut: 100% stands in for the parent's size; the same for a definite one.
                    if text.trim() == "inherit"
                        && matches!(
                            u.property_id,
                            PropertyId::Height | PropertyId::Width | PropertyId::BlockSize | PropertyId::InlineSize
                        )
                        && let Ok(p) =
                            Property::parse_string(u.property_id.clone(), "100%", ParserOptions::default())
                    {
                        resolved.push(p.into_owned());
                    }
                    continue;
                }
                // lightningcss leaves `box-shadow: none` unparsed; no shadows is an empty list to it
                // (MUI's contained buttons drop their hover shadow with one).
                if let PropertyId::BoxShadow(prefix) = &u.property_id
                    && text.trim() == "none"
                {
                    resolved.push(Property::BoxShadow(Default::default(), *prefix));
                    continue;
                }
                // `dense` alone means `row dense`, which lightningcss doesn't take.
                let text = match (&u.property_id, text.trim()) {
                    (PropertyId::GridAutoFlow, "dense") => "row dense".into(),
                    _ => text,
                };
                if u.property_id == PropertyId::TextShadow && text.trim() == "none" {
                    resolved.push(Property::TextShadow(Default::default()));
                    continue;
                }
                // Still unparsed after substitution means invalid at computed-value time:
                // the declaration cancels earlier ones (`unset`), handled below.
                let parse = |text: &str| {
                    Property::parse_string(u.property_id.clone(), text, ParserOptions::default())
                        .ok()
                        .filter(|p| !matches!(p, Property::Unparsed(_)))
                        .map(|p| p.into_owned())
                };
                if let Some(p) = parse(&text) {
                    expand(p, &mut resolved);
                } else if let Some((text, space)) = without_interpolation(&text)
                    && let Some(p) = parse(&text)
                {
                    // Read by the gradient that follows it (see `Builder::background_image`).
                    if let Some(space) = space {
                        resolved.push(Property::Custom(CustomProperty {
                            name: CustomPropertyName::from(CowArcStr::from(space)),
                            value: TokenList(Vec::new()),
                        }));
                    }
                    expand(p, &mut resolved);
                } else {
                    let mut ids = Vec::new();
                    leaf_ids(u.property_id.clone(), &mut ids);
                    resolved.retain(|p: &Property| !ids.contains(&p.property_id()));
                }
            }
            p => expand(p.clone(), &mut resolved),
        }
    }
    resolved
}

/// `text` with gradients' interpolation color spaces removed (`linear-gradient(to top in oklab, …)`
/// becomes `linear-gradient(to top, …)`): lightningcss can't parse them, and Tailwind v4 writes one
/// into every gradient. `None` when there are none; else the interpolation space's marker property.
// shortcut: mixed spaces in one declaration use the last one seen, and other spaces count as sRGB.
fn without_interpolation(text: &str) -> Option<(String, Option<&'static str>)> {
    let mut space = None;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("gradient(") {
        let (head, args) = rest.split_at(i + "gradient(".len());
        out.push_str(head);
        // The interpolation is in the first argument, before any color stop.
        let first = args.find([',', ')']).unwrap_or(args.len());
        let line = &args[..first];
        let kept = match line
            .find(" in ")
            .map(|j| j + 1)
            .or(line.starts_with("in ").then_some(0))
        {
            Some(j) => {
                if line[j..].contains("oklch") {
                    space = Some(OKLCH_GRADIENT);
                } else if line[j..].contains("oklab") {
                    space = Some(OKLAB_GRADIENT);
                }
                line[..j].trim_end()
            }
            None => line,
        };
        out.push_str(kept);
        rest = &args[first..];
        // Nothing left of the first argument (`in oklab,`): its comma goes too.
        if kept.trim().is_empty() && rest.starts_with(',') {
            rest = rest[1..].trim_start();
        }
    }
    out.push_str(rest);
    (out != text).then_some((out, space))
}

/// Shorthands become longhands so the mapping only handles one spelling of each property.
fn expand(p: Property<'static>, out: &mut Vec<Property<'static>>) {
    match p.property_id().longhands() {
        Some(ids) if !ids.is_empty() => {
            for id in ids {
                // lightningcss doesn't hand out the thickness of `text-decoration`.
                let thickness = || match &p {
                    Property::TextDecoration(d, _) if id == PropertyId::TextDecorationThickness => {
                        Some(Property::TextDecorationThickness(d.thickness.clone()))
                    }
                    _ => None,
                };
                if let Some(l) = p.longhand(&id).or_else(thickness) {
                    expand(l, out);
                }
            }
        }
        _ => out.push(p),
    }
}

/// The longhands a property expands to, as `expand` would push them.
fn leaf_ids(id: PropertyId<'static>, out: &mut Vec<PropertyId<'static>>) {
    match id.longhands() {
        Some(ids) if !ids.is_empty() => ids.into_iter().for_each(|l| leaf_ids(l, out)),
        _ => out.push(id),
    }
}
