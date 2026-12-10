use std::collections::HashMap;

use gpui::{AbsoluteLength, CursorStyle, DefiniteLength, Display, Hsla, Length, Rgba, TextOverflow, px};

use super::cascade::{Changes, Computed, StyleCache, compute, restyle};
use super::props::{AppRegion, Disp, Float, Paint, ScrollbarWidth};
use super::{Env, Stylesheet, media_matches};
use crate::protocol::{Op, Props};
use crate::transition::Look;
use crate::tree::{BODY, IdMap, Tree};
use gpui::StyleRefinement;

const WIDE: Env = Env {
    width: 1024.0,
    height: 768.0,
    dark: false,
};

/// Lays out `<body>` > div#2 > div#3 with the given classes and inline style on #3.
fn styles(
    css: &str,
    outer: &str,
    inner: &str,
    inner_style: Option<&str>,
    env: Env,
) -> IdMap<std::rc::Rc<Computed>> {
    let sheet = Stylesheet::parse(css).unwrap();
    compute(&tree(outer, inner, inner_style), &sheet, &env, &|_| Some(0.5))
}

fn tree(outer: &str, inner: &str, inner_style: Option<&str>) -> Tree {
    let mut tree = Tree::default();
    let el = |id, class: &str, style: Option<&str>| {
        Op::El(
            id,
            "div".into(),
            Props {
                class: class.into(),
                style: style.map(Into::into),
                ..Default::default()
            },
        )
    };
    for op in [
        el(2, outer, None),
        el(3, inner, inner_style),
        Op::Append(BODY, 2),
        Op::Append(2, 3),
    ] {
        tree.apply(op);
    }
    tree
}

fn inner(css: &str, class: &str) -> Computed {
    std::rc::Rc::unwrap_or_clone(styles(css, "", class, None, WIDE).remove(&3).unwrap())
}

/// Nodes that take a twin's style get exactly what styling them alone gives.
#[test]
fn shared_styles_match_styling_each_node() {
    let css = "
        .list .row { padding-top: 1px } .other .row { padding-top: 2px }
        .row.odd { margin-top: 3px } .row span { padding-left: 4px } .other span { padding-left: 5px }
        .group:hover .g { opacity: .5 } [data-x='1'] { margin-left: 6px } input:disabled { margin-right: 1px }
        .c { container-type: inline-size } @container (min-width: 1px) { .q { padding-right: 7px } }
        span:empty { margin-bottom: 2px }
    ";
    let sheet = Stylesheet::parse(css).unwrap();
    let mut alone = Stylesheet::parse(css).unwrap();
    alone.reads_siblings = true; // which turns sharing off
    let mut tree = Tree::default();
    let mut next = 2;
    let mut add = |tree: &mut Tree, parent: u64, tag: &str, class: &str, attrs: &[(&str, &str)]| {
        let id = next;
        next += 1;
        let props = Props {
            class: class.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            disabled: attrs.iter().any(|(k, _)| *k == "disabled"),
            ..Default::default()
        };
        tree.apply(Op::El(id, tag.into(), props));
        tree.apply(Op::Append(parent, id));
        id
    };
    for list in ["list", "other", "c"] {
        let l = add(&mut tree, BODY, "div", list, &[]);
        for i in 0..6 {
            let class = match i % 3 {
                0 => "row",
                1 => "row odd",
                _ => "row group q",
            };
            let attrs: &[(&str, &str)] = if i == 4 { &[("data-x", "1")] } else { &[] };
            let row = add(&mut tree, l, "div", class, attrs);
            let span = add(&mut tree, row, "span", "g", &[]);
            if i != 5 {
                tree.apply(Op::Txt(1000 + span, "t".into()));
                tree.apply(Op::Append(span, 1000 + span));
            }
            add(&mut tree, row, "input", "", if i == 3 { &[("disabled", "")] } else { &[] });
        }
    }
    let shared = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    assert_eq!(shared, compute(&tree, &alone, &WIDE, &|_| Some(0.5)));
}

#[test]
fn paint_only_differences_lay_out_the_same() {
    use super::cascade::same_layout;
    let css = ".a { color: red; background: blue; opacity: .5; box-shadow: 0 0 2px black; padding: 4px }
        .b { color: green; background: white; border-radius: 4px; padding: 4px }
        .c { color: red; padding: 5px } .d { color: red; padding: 4px; font-weight: 700 }";
    let (a, b) = (inner(css, "a"), inner(css, "b"));
    assert!(same_layout(&a, &b));
    assert!(!same_layout(&a, &inner(css, "c")));
    assert!(!same_layout(&a, &inner(css, "d")));
}

fn pxd(v: f32) -> Option<DefiniteLength> {
    Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(v))))
}

fn pxl(v: f32) -> Option<Length> {
    Some(Length::Definite(DefiniteLength::Absolute(
        AbsoluteLength::Pixels(px(v)),
    )))
}

fn rgb(r: f32, g: f32, b: f32) -> Option<Hsla> {
    Some(Rgba { r, g, b, a: 1.0 }.into())
}

fn text_color(c: &Computed) -> Option<Hsla> {
    c.base.text.as_ref()?.color
}

#[test]
fn specificity_then_source_order() {
    let c = inner(
        ".a { color: red } div.a { color: blue } .b { color: lime }",
        "a b",
    );
    assert_eq!(text_color(&c), rgb(0.0, 0.0, 1.0));
    let c = inner(".a { color: red } .b { color: lime }", "a b");
    assert_eq!(text_color(&c), rgb(0.0, 1.0, 0.0));
}

#[test]
fn layers_and_important() {
    let css = "
        @layer a, b;
        @layer b { .x { padding-left: 1px; padding-right: 2px !important } }
        @layer a { .x { padding-left: 2px; padding-right: 1px !important } }
        @layer a { .x { padding-top: 10px } }
        .x { padding-top: 5px }
    ";
    let c = inner(css, "x");
    assert_eq!(c.base.padding.left, pxd(1.0), "later layer wins");
    assert_eq!(
        c.base.padding.right,
        pxd(1.0),
        "!important: earlier layer wins"
    );
    assert_eq!(c.base.padding.top, pxd(5.0), "unlayered beats layers");
}

#[test]
fn injected_style_follows_the_app_sheet() {
    let app = Stylesheet::parse(".x { cursor: pointer }").unwrap();
    // react-resizable-panels while dragging: every element shows the resize cursor.
    let dragging = app
        .with_injected("*{cursor: ew-resize !important;}")
        .unwrap();
    let cursor = |sheet: &Stylesheet| {
        let mut c = compute(&tree("", "x", None), sheet, &WIDE, &|_| Some(0.5));
        (
            c.remove(&2).unwrap().base.mouse_cursor,
            c.remove(&3).unwrap().base.mouse_cursor,
        )
    };
    let resize = Some(CursorStyle::ResizeLeftRight);
    assert_eq!(cursor(&dragging), (resize, resize));
    assert_eq!(
        cursor(&app),
        (None, Some(CursorStyle::PointingHand)),
        "the app sheet is untouched"
    );
}

#[test]
fn inline_style_vs_important() {
    let c = styles(
        ".x { padding-top: 1px; padding-left: 9px !important }",
        "",
        "x",
        Some("padding-top: 2px; padding-left: 3px"),
        WIDE,
    )
    .remove(&3)
    .unwrap();
    assert_eq!(c.base.padding.top, pxd(2.0));
    assert_eq!(c.base.padding.left, pxd(9.0));
}

#[test]
fn vars_inherit_fallback_and_calc() {
    let css = ":root { --s: 0.25rem } .p { padding-bottom: calc(var(--s) * 4); margin-top: var(--missing, 3px) }";
    let c = inner(css, "p");
    assert_eq!(c.base.padding.bottom, pxd(16.0));
    assert_eq!(c.base.margin.top, pxl(3.0));
}

#[test]
fn accent_color_inherits_and_resolves_current_color() {
    let css = ".outer { accent-color: #f00 } .c { color: #00f; accent-color: currentColor }";
    let s = styles(css, "outer", "c", None, WIDE);
    assert_eq!(s[&2].accent, rgb(1.0, 0.0, 0.0));
    assert_eq!(s[&3].accent, rgb(0.0, 0.0, 1.0));
}

#[test]
fn scrollbar_width_and_color_inherit() {
    let css = ".outer { scrollbar-width: thin; scrollbar-color: #f00 rgb(0 0 255 / 50%) } \
               .c { color: #00f; scrollbar-width: none; scrollbar-color: currentColor #0f0 }";
    let s = styles(css, "outer", "c", None, WIDE);
    let track = Rgba { r: 0.0, g: 0.0, b: 1.0, a: 128.0 / 255.0 };
    assert_eq!(s[&2].scrollbar_width, ScrollbarWidth::Thin);
    assert_eq!(
        s[&2].scrollbar_color,
        Some((rgb(1.0, 0.0, 0.0).unwrap(), track.into()))
    );
    assert_eq!(s[&3].scrollbar_width, ScrollbarWidth::None);
    assert_eq!(
        s[&3].scrollbar_color,
        Some((rgb(0.0, 0.0, 1.0).unwrap(), rgb(0.0, 1.0, 0.0).unwrap()))
    );
    // Unset: the initial values, not a parent's.
    let s = styles(".outer { scrollbar-width: thin; scrollbar-color: red blue } .c { scrollbar-color: auto }", "outer", "c", None, WIDE);
    assert_eq!(s[&3].scrollbar_width, ScrollbarWidth::Thin, "width inherits");
    assert_eq!(s[&3].scrollbar_color, None, "`auto` resets the color");
    let c = inner(".x { scrollbar-width: bogus; scrollbar-color: red }", "x");
    assert_eq!(c.scrollbar_width, ScrollbarWidth::Auto);
    assert_eq!(c.scrollbar_color, None, "one color alone is invalid");
}

#[test]
fn scrollbar_width_and_color_resolve_var() {
    // The shadcn dashboard pattern: the thumb color is a custom property defined elsewhere
    // (`:root` here, a theme there), the track a plain keyword; both inherit down to `.c`.
    let css = ":root { --border: #123456; --w: thin; --track: rgb(0 0 255 / 50%) } \
               .c { scrollbar-width: var(--w); scrollbar-color: var(--border) var(--track) }";
    let c = inner(css, "c");
    assert_eq!(c.scrollbar_width, ScrollbarWidth::Thin);
    let track = Rgba { r: 0.0, g: 0.0, b: 1.0, a: 128.0 / 255.0 };
    assert_eq!(
        c.scrollbar_color,
        Some((rgb(0x12 as f32 / 255.0, 0x34 as f32 / 255.0, 0x56 as f32 / 255.0).unwrap(), track.into()))
    );
    // A fallback resolves too, and a transparent track is a real track color.
    let c = inner(".c { scrollbar-color: var(--missing, #0f0) transparent }", "c");
    assert_eq!(
        c.scrollbar_color,
        Some((
            rgb(0.0, 1.0, 0.0).unwrap(),
            Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }.into()
        ))
    );
    // An unresolvable `var()` drops the declaration, leaving the inherited initial values.
    let c = inner(".c { scrollbar-width: var(--missing); scrollbar-color: var(--missing) red }", "c");
    assert_eq!(c.scrollbar_width, ScrollbarWidth::Auto);
    assert_eq!(c.scrollbar_color, None);
}

#[test]
fn color_scheme_drives_light_dark_system_colors_and_ua_controls() {
    use super::props::ColorScheme;
    const DARK_MEDIA: Env = Env { width: 1024.0, height: 768.0, dark: true };
    let bg = |css: &str, env: Env| {
        let s = styles(css, "outer", "c", None, env);
        (
            fill_color(&s[&3].base.background),
            s[&3].dark,
            s[&3].color_scheme,
        )
    };
    let shades = ".c { background-color: light-dark(white, black) }";
    // The element's own scheme, declared after the color that uses it.
    assert_eq!(
        bg(".c { color: light-dark(black, white); background-color: light-dark(white, black); color-scheme: dark }", WIDE),
        (Some(gpui::black()), true, ColorScheme { light: false, dark: true }),
        "dark-only in a light system: the dark shade, even for `color` written first"
    );
    assert_eq!(text_color(&inner(".c { color: light-dark(black, white); color-scheme: dark }", "c")), rgb(1.0, 1.0, 1.0));
    // Inherited: the parent's scheme is the child's used scheme.
    assert_eq!(
        bg(&format!(".outer {{ color-scheme: dark }} {shades}"), WIDE),
        (Some(gpui::black()), true, ColorScheme { light: false, dark: true })
    );
    // A lone light scheme holds in a dark system.
    assert_eq!(
        bg(&format!(".c {{ color-scheme: light }} {shades}"), DARK_MEDIA),
        (Some(gpui::white()), false, ColorScheme { light: true, dark: false })
    );
    // Both schemes: the media preference decides.
    assert_eq!(bg(&format!(".outer {{ color-scheme: light dark }} {shades}"), DARK_MEDIA).0, Some(gpui::black()));
    assert_eq!(bg(&format!(".outer {{ color-scheme: light dark }} {shades}"), WIDE).0, Some(gpui::white()));
    // `normal` and `initial` reset an inherited scheme to no schemes: light in any system.
    assert_eq!(bg(&format!(".outer {{ color-scheme: dark }} .c {{ color-scheme: normal }} {shades}"), WIDE).0, Some(gpui::white()));
    assert_eq!(bg(&format!(".outer {{ color-scheme: dark }} .c {{ color-scheme: initial }} {shades}"), WIDE).0, Some(gpui::white()));
    assert_eq!(bg(&format!(".outer {{ color-scheme: dark }} .c {{ color-scheme: normal }} {shades}"), DARK_MEDIA).0, Some(gpui::white()), "`normal` never follows the system into dark");
    // No scheme at all (`normal` by default) likewise stays light under a dark system:
    // opted-in `light dark` above flips, a hardcoded light surface keeps light text.
    assert_eq!(
        bg(shades, DARK_MEDIA),
        (Some(gpui::white()), false, ColorScheme::default()),
        "a dark system alone does not flip `light-dark()` for `normal`"
    );
    let c = styles(".c { background-color: white }", "", "c", None, DARK_MEDIA).remove(&3).unwrap();
    assert_eq!(fill_color(&c.base.background), Some(gpui::white()));
    assert_eq!(c.color, gpui::black(), "default text on an author light background stays black under a dark system");
    assert!(!c.dark);
    // Through a variable, as theme scaffolds write it.
    assert_eq!(bg(&format!(":root {{ --s: dark }} .c {{ color-scheme: var(--s) }} {shades}"), WIDE).0, Some(gpui::black()));
    // System colors follow the used scheme too.
    let c = inner(".c { color-scheme: dark; background-color: Canvas; color: CanvasText }", "c");
    assert_eq!(fill_color(&c.base.background), rgb(0x12 as f32 / 255.0, 0x12 as f32 / 255.0, 0x12 as f32 / 255.0));
    assert_eq!(c.color, gpui::white());
    // The UA sheet's unstyled controls: light in a light scheme, dark under `color-scheme: dark`.
    let sheet = Stylesheet::parse("body { color-scheme: dark }").unwrap();
    let mut tree = Tree::default();
    tree.apply(Op::El(2, "input".into(), Props::default()));
    tree.apply(Op::Append(BODY, 2));
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    assert_eq!(fill_color(&out[&2].base.background), rgb(0x3b as f32 / 255.0, 0x3b as f32 / 255.0, 0x3b as f32 / 255.0), "a dark-scheme field");
    assert_eq!(out[&2].color, gpui::white());
    let out = compute(&tree, &Stylesheet::parse("").unwrap(), &WIDE, &|_| Some(0.5));
    assert_eq!(fill_color(&out[&2].base.background), Some(gpui::white()), "unchanged in a light scheme");
    assert_eq!(out[&2].color, gpui::black());
    // A dark system alone must not flip the UA controls: with no opt-in they stay light.
    let out = compute(&tree, &Stylesheet::parse("").unwrap(), &DARK_MEDIA, &|_| Some(0.5));
    assert_eq!(fill_color(&out[&2].base.background), Some(gpui::white()), "no opt-in: light controls under a dark system");
    assert_eq!(out[&2].color, gpui::black());
    assert!(!out[&2].dark);
    // Opting the document in (`light dark`) is the author's choice, and then they flip.
    let out = compute(&tree, &Stylesheet::parse("body { color-scheme: light dark }").unwrap(), &DARK_MEDIA, &|_| Some(0.5));
    assert_eq!(fill_color(&out[&2].base.background), rgb(0x3b as f32 / 255.0, 0x3b as f32 / 255.0, 0x3b as f32 / 255.0), "opted in: dark controls under a dark system");
    assert_eq!(out[&2].color, gpui::white());
}

#[test]
fn winning_color_scheme_resolves_early_color_and_background() {
    use super::props::ColorScheme;
    // Inline `dark` beats the rule's `light`: both the early `color` and the later
    // `background` must resolve dark (white on black), not `color` against the loser.
    let css = ".c { color-scheme: light; color: light-dark(black, white); background: light-dark(white, black) }";
    let s = styles(css, "", "c", Some("color-scheme: dark"), WIDE);
    let c = &s[&3];
    assert_eq!(c.color_scheme, ColorScheme { light: false, dark: true });
    assert!(c.dark);
    assert_eq!(c.color, gpui::white(), "white text under the winning dark scheme");
    assert_eq!(text_color(c), rgb(1.0, 1.0, 1.0));
    assert_eq!(fill_color(&c.base.background), Some(gpui::black()), "black background under the winning dark scheme");
    // The reverse: inline `light` beats a rule's `dark`, in a dark system.
    let css = ".c { color-scheme: dark; color: light-dark(black, white); background: light-dark(white, black) }";
    let dark = Env { width: 1024.0, height: 768.0, dark: true };
    let s = styles(css, "", "c", Some("color-scheme: light"), dark);
    let c = &s[&3];
    assert_eq!(c.color_scheme, ColorScheme { light: true, dark: false });
    assert!(!c.dark);
    assert_eq!(c.color, gpui::black(), "black text under the winning light scheme");
    assert_eq!(fill_color(&c.base.background), Some(gpui::white()), "white background under the winning light scheme");
}

#[test]
fn rtl_direction_makes_ellipsis_truncate_from_the_start() {
    let css = ".outer { direction: rtl } .c { text-overflow: ellipsis }";
    let s = styles(css, "outer", "c", None, WIDE);
    let overflow = s[&3]
        .base
        .text
        .as_ref()
        .and_then(|text| text.text_overflow.clone());
    assert_eq!(overflow, Some(TextOverflow::TruncateStart("…".into())));
    assert!(s[&3].rtl);
}

#[test]
fn calc_mixing_percentages_and_lengths_keeps_both() {
    // TailAdmin's language submenu: `md:inset-e-[calc(100%+14px)]` beside its menu.
    let css =
        ".p { position: absolute; inset-inline-end: calc(100% + 14px); width: calc(50% - 2rem) }";
    let c = inner(css, "p");
    let calc = |f, p| Some(Length::Definite(DefiniteLength::Calc(f, px(p))));
    assert_eq!(c.base.inset.right, calc(1.0, 14.0));
    assert_eq!(c.base.size.width, calc(0.5, -32.0));
}

#[test]
fn registered_non_inherited_property_uses_initial() {
    let css = r#"
        @property --t { syntax: "*"; inherits: false; initial-value: 7px }
        .parent { --t: 20px; padding-top: var(--t) }
        .child { padding-top: var(--t) }
    "#;
    let s = styles(css, "parent", "child", None, WIDE);
    assert_eq!(s[&2].base.padding.top, pxd(20.0));
    assert_eq!(s[&3].base.padding.top, pxd(7.0));
}

#[test]
fn inherited_custom_properties_keep_their_declaring_elements_resolved_value() {
    // GitHub Desktop's app menu: the pane aliases `--background-color` to a variable whose own
    // resolution at `:root` already used the root `--background-color`. Re-resolving the inherited
    // chain in the pane makes a cycle and loses the menu background.
    let css = ":root { --background-color: white; --toolbar-active: var(--background-color); --menu-bg: var(--toolbar-active) } .menu { --background-color: var(--menu-bg); background: var(--background-color) }";
    let c = inner(css, "menu");
    assert_eq!(fill_color(&c.base.background), Some(gpui::white()));
}

#[test]
fn custom_properties_in_one_declaration_block_are_order_independent() {
    let c = inner(".x { background: var(--c); --c: white }", "x");
    assert_eq!(fill_color(&c.base.background), Some(gpui::white()));
}

#[test]
fn failed_custom_property_override_does_not_fall_back_to_the_parent_value() {
    let c = inner(":root { --x: red } .x { --x: var(--missing); background: var(--x, blue) }", "x");
    assert_eq!(fill_color(&c.base.background), rgb(0.0, 0.0, 1.0));
}

#[test]
fn custom_properties_resolve_forward_references_on_the_declaring_element() {
    let c = inner(".x { --a: var(--b); --b: white; background: var(--a) }", "x");
    assert_eq!(fill_color(&c.base.background), Some(gpui::white()));
}

#[test]
fn svg_mask_image_replaces_the_solid_icon_background() {
    let css = ".x { --icon: url('data:image/svg+xml;utf8,<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0h10v10z\"/></svg>'); background-color: red; mask-image: var(--icon) }";
    let c = inner(css, "x");
    assert!(c.mask_image.is_some());
    assert_eq!(c.base.background, None);
}


#[test]
fn float_blockifies_to_inline_level_for_float_column_layouts() {
    let c = inner(".x { float: left; width: 31% }", "x");
    assert_eq!(c.float, Some(Float::Left));
    assert_eq!(c.disp, Disp::InlineBlock);
}


#[test]
fn percentage_clip_path_polygons_are_kept_for_replaced_images() {
    let c = inner(".x { clip-path: polygon(50% 0, 100% 0%, 100% 100%, 50% 100%) }", "x");
    assert_eq!(c.clip_polygon, Some(vec![(0.5, 0.0), (1.0, 0.0), (1.0, 1.0), (0.5, 1.0)]));
}

#[test]
fn zoom_scales_absolute_lengths_and_text_units() {
    let css = ".outer { zoom: 125%; width: 100px } .c { padding-left: 10px; margin-left: 1em }";
    let s = styles(css, "outer", "c", None, WIDE);
    assert_eq!(s[&2].base.size.width, pxl(125.0));
    assert_eq!(s[&3].base.padding.left, pxd(12.5));
    assert_eq!(s[&3].base.margin.left, Some(px(20.0).into()));
}

#[test]
fn current_color_and_em() {
    let css = ".outer { font-size: 10px; color: #f00 } .c { font-size: 2em; border-top: 1px solid currentColor; padding-left: 2em }";
    let s = styles(css, "outer", "c", None, WIDE);
    let c = &s[&3];
    assert_eq!(c.base.border_color, rgb(1.0, 0.0, 0.0));
    assert_eq!(c.base.padding.left, pxd(40.0));
    assert_eq!(
        c.base.border_widths.top,
        Some(AbsoluteLength::Pixels(px(1.0)))
    );
}

#[test]
fn border_width_needs_a_style() {
    let c = inner(".b { border-width: 2px }", "b");
    assert_eq!(
        c.base.border_widths.top,
        Some(AbsoluteLength::Pixels(px(0.0)))
    );
}

#[test]
fn media_queries_follow_the_window() {
    let css = "@media (width >= 48rem) { .m { display: flex } }";
    let wide = styles(css, "", "m", None, WIDE).remove(&3).unwrap();
    let narrow = styles(
        css,
        "",
        "m",
        None,
        Env {
            width: 500.0,
            ..WIDE
        },
    )
    .remove(&3)
    .unwrap();
    assert_eq!(wide.disp, Disp::Flex);
    assert_eq!(narrow.disp, Disp::Block);
    assert_eq!(narrow.base.display, Some(Display::Block));
}

#[test]
fn hover_rules_keep_svg_paints() {
    // TailAdmin's map regions: the highlight comes from CSS `:hover` over an `!important` fill.
    let css = ".r { fill: #d0d5dd !important } @media (hover: hover) { .r:hover { fill: #465fff !important } }";
    let c = inner(css, "r");
    let color = |p: Option<Paint>| match p {
        Some(Paint::Color(c)) => Some(Rgba::from(c)),
        _ => None,
    };
    assert!(close(
        color(c.fill).map(Hsla::from),
        rgb(208.0 / 255.0, 213.0 / 255.0, 221.0 / 255.0).unwrap()
    ));
    let (fill, _) = c.hover_paints.expect("hover paints");
    assert!(close(
        color(fill).map(Hsla::from),
        rgb(70.0 / 255.0, 95.0 / 255.0, 1.0).unwrap()
    ));
}

#[test]
fn hover_rules_become_state_styles() {
    let c = inner(".h { color: blue } .h:hover { background-color: red }", "h");
    assert!(c.base.background.is_none());
    let hover = c.hover.expect("hover style");
    assert!(hover.background.is_some());
    assert_eq!(
        hover.text.as_ref().unwrap().color,
        rgb(0.0, 0.0, 1.0),
        "hover style keeps base declarations"
    );
    assert!(c.focus.is_none());
}

#[test]
fn tailwind_group_hover_keys_to_the_group() {
    // Tailwind v4's output; the group rule wins over `md:opacity-0` on specificity.
    let css = r".group-hover\/item\:opacity-100 { &:is(:where(.group\/item):hover *) {
        @media (hover: hover) { opacity: 100% } } }
        .md\:opacity-0 { @media (width >= 48rem) { opacity: 0% } }";
    let c = styles(
        css,
        "group/item",
        "group-hover/item:opacity-100 md:opacity-0",
        None,
        WIDE,
    )
    .remove(&3)
    .map(std::rc::Rc::unwrap_or_clone)
    .unwrap();
    assert_eq!(c.base.opacity, Some(0.0));
    let (group, style) = c.group.expect("group hover style");
    assert_eq!((group, style.opacity), (2, Some(1.0)));
    assert_eq!(c.hover.expect("hover style").opacity, Some(1.0));
}

#[test]
fn sibling_hover_makes_a_group() {
    // `#a:hover + #b` and `#c:hover ~ #d`: the trigger is a preceding sibling, not an
    // ancestor. The subject's group style keys to the trigger; hovering the subject
    // itself must not fold the sibling's rule into its own hover style.
    let sibling_styles = |css: &str, classes: &[&str]| -> IdMap<std::rc::Rc<Computed>> {
        let sheet = Stylesheet::parse(css).unwrap();
        let mut tree = Tree::default();
        let el = |id, class: &str| {
            Op::El(
                id,
                "div".into(),
                Props {
                    class: class.into(),
                    ..Default::default()
                },
            )
        };
        let mut ops: Vec<Op> = classes
            .iter()
            .enumerate()
            .map(|(i, c)| el(2 + i as u64, c))
            .collect();
        for id in 2..2 + classes.len() as u64 {
            ops.push(Op::Append(BODY, id));
        }
        for op in ops {
            tree.apply(op);
        }
        compute(&tree, &sheet, &WIDE, &|_| Some(0.5))
    };
    let blue = rgb(0.0, 0.0, 1.0);
    let red = rgb(1.0, 0.0, 0.0);

    let styles = sibling_styles(".b { color: blue } .a:hover + .b { color: red }", &["a", "b"]);
    let c = styles.get(&3).unwrap();
    assert_eq!(
        c.base.text.as_ref().unwrap().color,
        blue,
        "base keeps its own declarations"
    );
    let (group, style) = c.group.as_ref().expect("sibling hover group style");
    assert_eq!(*group, 2, "the group is the preceding sibling");
    assert_eq!(style.text.as_ref().unwrap().color, red);
    assert!(c.hover.is_none(), "hovering the subject must not trigger the sibling rule");

    let styles = sibling_styles(
        ".trigger:hover ~ .b { color: red }",
        &["trigger", "spacer", "b"],
    );
    let c = styles.get(&4).unwrap();
    let (group, style) = c.group.as_ref().expect("general-sibling hover group style");
    assert_eq!(*group, 2);
    assert_eq!(style.text.as_ref().unwrap().color, red);
}

#[test]
fn undefined_var_unsets_instead_of_falling_through() {
    // `background: var(--undefined)` is invalid at computed-value time: it behaves as
    // `unset` and cancels the earlier background instead of letting it through
    // (Desktop's diff context rows rely on this: `--diff-background-color` is undefined,
    // so context rows are transparent, not painted like deleted rows).
    let c = styles(
        ".a .b { background: var(--undefined-var) } .b { background-color: red }",
        "a",
        "b",
        None,
        WIDE,
    )
    .remove(&3)
    .map(std::rc::Rc::unwrap_or_clone)
    .unwrap();
    assert!(c.base.background.is_none(), "undefined var unsets the background");
}

#[test]
fn hover_scale_becomes_a_state_style() {
    let c = inner(".t:hover { scale: 1.05 }", "t");
    assert_eq!(c.base.scale, None);
    assert_eq!(
        c.hover.expect("hover style").scale,
        Some(gpui::point(1.05, 1.05))
    );
}

#[test]
fn tailwind_hover_scale_in_a_fixed_translated_box() {
    let css = "@property --tw-scale-x { syntax: \"*\"; inherits: false; initial-value: 1 }
        @property --tw-scale-y { syntax: \"*\"; inherits: false; initial-value: 1 }
        .f { position: fixed; --tw-translate-x: -50%; translate: var(--tw-translate-x) var(--tw-translate-y); transition-property: all; transition-duration: 300ms; transition-delay: 100ms }
        @media (hover: hover) { .h:hover { --tw-scale-x: 105%; --tw-scale-y: 105%; scale: var(--tw-scale-x) var(--tw-scale-y) } }";
    let c = inner(css, "f h");
    assert_eq!(
        c.hover.expect("hover style").scale,
        Some(gpui::point(1.05, 1.05))
    );
}

#[test]
fn nesting_and_shorthands() {
    let css = ".n { padding: 1px 2px; .outer & { margin: auto } }";
    let c = styles(css, "outer", "n", None, WIDE).remove(&3).unwrap();
    assert_eq!(c.base.padding.top, pxd(1.0));
    assert_eq!(c.base.padding.right, pxd(2.0));
    assert_eq!(c.base.margin.left, Some(Length::Auto));
}

#[test]
fn substitute_handles_nesting_fallbacks_and_cycles() {
    use super::cascade::substitute;
    let vars: HashMap<&str, &str> = HashMap::from([
        ("--a", "1px"),
        ("--b", "var(--a)"),
        ("--loop", "var(--loop)"),
    ]);
    let lookup = |n: &str| vars.get(n).copied();
    assert_eq!(
        substitute("calc(var(--b) + var(--x, var(--a)))", &lookup, 0).as_deref(),
        Some("calc(1px + 1px)")
    );
    assert_eq!(substitute("var(--x,)", &lookup, 0).as_deref(), Some(""));
    assert_eq!(substitute("var(--x)", &lookup, 0), None);
    assert_eq!(substitute("var(--loop)", &lookup, 0), None);
}

/// Real Tailwind v4 output: `tailwindcss -i examples/shadcn-demo/src/app.css -o tests/fixtures/tailwind.css`.
const TAILWIND: &str = include_str!("../../tests/fixtures/tailwind.css");

const BUTTON: &str = "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-all disabled:pointer-events-none disabled:opacity-50 shrink-0 outline-none focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px] bg-primary text-primary-foreground hover:bg-primary/90 h-9 px-4 py-2";
const INPUT: &str = "dark:bg-input/30 border-input h-9 w-full min-w-0 rounded-md border bg-transparent px-3 py-1 text-base shadow-xs transition-[color,box-shadow] md:text-sm focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px]";

fn close(a: Option<Hsla>, b: Hsla) -> bool {
    a.is_some_and(|a| {
        let (a, b) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
        (a.r - b.r).abs() < 0.01
            && (a.g - b.g).abs() < 0.01
            && (a.b - b.b).abs() < 0.01
            && (a.a - b.a).abs() < 0.01
    })
}

fn fill_color(fill: &Option<gpui::Fill>) -> Option<Hsla> {
    match fill.as_ref()? {
        gpui::Fill::Color(bg) => bg.solid_color(),
    }
}

#[test]
fn tailwind_shadcn_button() {
    let c = inner(TAILWIND, BUTTON);
    assert_eq!(c.disp, Disp::InlineFlex);
    assert_eq!(c.base.size.height, pxl(36.0));
    assert_eq!(
        c.base.padding.left,
        pxd(16.0),
        "px-4 via padding-inline + calc(var(--spacing) * 4)"
    );
    assert_eq!(c.base.padding.top, pxd(8.0));
    assert_eq!(
        c.base.corner_radii.top_left,
        Some(AbsoluteLength::Pixels(px(8.0))),
        "--radius - 2px"
    );
    // oklch(0.205 0 0) is sRGB #171717.
    let primary = Rgba {
        r: 23.0 / 255.0,
        g: 23.0 / 255.0,
        b: 23.0 / 255.0,
        a: 1.0,
    }
    .into();
    assert!(
        close(fill_color(&c.base.background), primary),
        "{:?}",
        c.base.background
    );
    let text = c.base.text.as_ref().unwrap();
    assert_eq!(text.font_size, Some(AbsoluteLength::Pixels(px(14.0))));
    assert_eq!(text.font_weight, Some(gpui::FontWeight(500.0)));
    let hover = c.hover.expect("hover:bg-primary/90");
    let faded = Hsla { a: 0.9, ..primary };
    assert!(
        close(fill_color(&hover.background), faded),
        "{:?}",
        hover.background
    );
}

#[test]
fn tailwind_shadcn_input_media_dark_and_shadow() {
    let wide = inner(TAILWIND, INPUT);
    let narrow = styles(
        TAILWIND,
        "",
        INPUT,
        None,
        Env {
            width: 500.0,
            ..WIDE
        },
    )
    .remove(&3)
    .unwrap();
    let size = |c: &Computed| c.base.text.as_ref().and_then(|t| t.font_size);
    assert_eq!(
        size(&wide),
        Some(AbsoluteLength::Pixels(px(14.0))),
        "md:text-sm at 1024px"
    );
    assert_eq!(
        size(&narrow),
        Some(AbsoluteLength::Pixels(px(16.0))),
        "text-base below md"
    );
    assert_eq!(
        wide.base.border_widths.top,
        Some(AbsoluteLength::Pixels(px(1.0)))
    );

    let visible = |c: &gpui::StyleRefinement| -> Vec<gpui::BoxShadow> {
        let all = c.box_shadow.clone().unwrap_or_default();
        assert_eq!(
            all.len(),
            5,
            "Tailwind's five shadow slots are kept so states line up for transitions"
        );
        all.into_iter().filter(|s| s.color.a > 0.0).collect()
    };
    let shadows = visible(&wide.base);
    assert_eq!(shadows.len(), 1, "{shadows:?}");
    assert!((shadows[0].color.a - 0.05).abs() < 0.01);

    // focus-visible:ring-[3px] ring-ring/50: a 3px spread ring at half opacity, plus the shadow.
    let focused = visible(wide.focus_visible.as_ref().expect("focus-visible ring"));
    let ring = focused
        .iter()
        .find(|s| s.spread_radius == px(3.0))
        .expect("ring");
    assert!((ring.color.a - 0.5).abs() < 0.01, "{ring:?}");
    assert_eq!(focused.len(), 2);

    // transition-[color,box-shadow] with Tailwind's default 150ms ease.
    let t = wide.transition.as_ref().expect("transition");
    assert_eq!(t.properties, ["color", "box-shadow"]);
    assert!((t.duration - 0.15).abs() < 1e-4);
    assert_eq!(
        t.easing,
        crate::transition::Easing::CubicBezier(0.4, 0.0, 0.2, 1.0)
    );
    // bg-transparent + shadow-xs: filled with the white page behind it so gpui's shadow stays outside.
    assert_eq!(fill_color(&wide.base.background), Some(white_hsla()));
}

fn white_hsla() -> Hsla {
    Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    }
    .into()
}

#[test]
fn tailwind_dark_variant_follows_root_class() {
    let mut tree = Tree::default();
    tree.apply(Op::Set(
        crate::tree::HTML,
        Props {
            class: "dark".into(),
            ..Default::default()
        },
    ));
    tree.apply(Op::El(
        2,
        "input".into(),
        Props {
            class: INPUT.into(),
            ..Default::default()
        },
    ));
    tree.apply(Op::Append(BODY, 2));
    let sheet = Stylesheet::parse(TAILWIND).unwrap();
    let s = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    // .dark --input is oklch(1 0 0 / 15%); dark:bg-input/30 makes it 4.5% white, composited over the
    // #0a0a0a page because the input has a shadow.
    let bg = fill_color(&s[&2].base.background).expect("dark background");
    assert!(bg.a == 1.0 && (bg.l - 0.081).abs() < 0.005, "{bg:?}");
    // body picks up bg-background from the .dark variables.
    let body = fill_color(&s[&BODY].base.background).unwrap();
    assert!(
        close(
            Some(body),
            Rgba {
                r: 10.0 / 255.0,
                g: 10.0 / 255.0,
                b: 10.0 / 255.0,
                a: 1.0
            }
            .into()
        ),
        "{body:?}"
    );
}

#[test]
fn selectors_the_matcher_cannot_handle_are_skipped() {
    let c = inner(
        ".x:nth-child(1 of .x) { color: red } .p:has(.x) .x { color: red } .x { color: blue }",
        "x",
    );
    assert_eq!(text_color(&c), rgb(0.0, 0.0, 1.0));
}

#[test]
fn browser_system_font_names_map_to_the_ui_font() {
    let c = inner(
        ".f { font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif }",
        "f",
    );
    assert_eq!(
        c.base.text.unwrap().font_family.map(|f| f.to_string()),
        Some(".SystemUIFont".to_string())
    );
}

#[test]
fn grid_track_lists_are_mapped() {
    use gpui::GridTrack as T;
    let c = inner(
        ".g { display: grid; grid-template-rows: auto auto; grid-template-columns: 1fr auto repeat(2, minmax(0, 1fr)) 10px; grid-auto-rows: min-content }",
        "g",
    );
    assert_eq!(c.base.grid_template_rows, Some(vec![T::Auto, T::Auto]));
    let zero = AbsoluteLength::Pixels(px(0.0));
    assert_eq!(
        c.base.grid_template_columns,
        Some(vec![
            T::Fr(1.0),
            T::Auto,
            T::Repeat(
                2,
                vec![T::MinMax(Box::new(T::Length(zero)), Box::new(T::Fr(1.0)))]
            ),
            T::Length(AbsoluteLength::Pixels(px(10.0))),
        ])
    );
    assert_eq!(c.base.grid_auto_rows, Some(vec![T::MinContent]));
}

#[test]
fn auto_repeated_tracks_are_mapped() {
    use gpui::GridTrack as T;
    let c = inner(".g { display: grid; grid-template-columns: repeat(auto-fill, minmax(30px, 1fr)) }", "g");
    let track = T::MinMax(Box::new(T::Length(AbsoluteLength::Pixels(px(30.0)))), Box::new(T::Fr(1.0)));
    assert_eq!(c.base.grid_template_columns, Some(vec![T::RepeatAuto(false, vec![track.clone()])]));
    let c = inner(".g { display: grid; grid-template-columns: repeat(auto-fit, minmax(30px, 1fr)) }", "g");
    assert_eq!(c.base.grid_template_columns, Some(vec![T::RepeatAuto(true, vec![track])]));
}

#[test]
fn see_through_boxes_with_shadows_are_filled_with_their_backdrop() {
    let css = ".bg { background-color: #f00 } .s { box-shadow: 0 1px 2px #0000000d; background-color: #0000ff80 }";
    let s = styles(css, "bg", "s", None, WIDE);
    let fill = fill_color(&s[&3].base.background).unwrap();
    // 50% blue over red, made opaque so gpui's under-the-box shadow stays hidden.
    assert!(
        close(
            Some(fill),
            Rgba {
                r: 0.5,
                g: 0.0,
                b: 0.5,
                a: 1.0
            }
            .into()
        ),
        "{fill:?}"
    );
}

#[test]
fn grid_areas_place_items_by_name() {
    use gpui::GridPlacement::{Auto, Line};
    let css = r#".g { display: grid; grid-template-areas: "toolbar toolbar" "chart legend" "chart ." }
        .chart { grid-area: chart } .nope { grid-area: nope }"#;
    let loc = |inner: &str| styles(css, "g", inner, None, WIDE)[&3].base.grid_location.clone().unwrap();
    let chart = loc("chart");
    assert_eq!((chart.row.start, chart.row.end), (Line(2), Line(4)));
    assert_eq!((chart.column.start, chart.column.end), (Line(1), Line(2)));
    let nope = loc("nope");
    assert_eq!((nope.row.start, nope.column.end), (Auto, Auto));
    // Outside a grid with areas the name places nothing.
    let outside = styles(css, "", "chart", None, WIDE)[&3].base.grid_location.clone().unwrap();
    assert_eq!(outside.row.start, Auto);
}

#[test]
fn has_matches_children_descendants_and_siblings() {
    let color_of = |css: &str| text_color(&styles(css, "p", "c", None, WIDE)[&2]);
    let red = rgb(1.0, 0.0, 0.0);
    assert_eq!(color_of(".p:has(> .c) { color: red }"), red);
    assert_eq!(
        color_of(".p:has(.nope, .c) { color: red }"),
        red,
        "any argument may match"
    );
    assert_eq!(color_of("div:has(*[class=c]) { color: red }"), red);
    assert_eq!(color_of(".p:has(.nope) { color: red }"), None);
    assert_eq!(
        color_of(".p:has(+ .c) { color: red }"),
        None,
        ".c is a child, not a sibling"
    );
    // Arguments with more combinators (MUI's `:has(> .select ~ .adornment)`) anchor at the subject.
    let body = |css: &str| text_color(&styles(css, "p", "c", None, WIDE)[&BODY]);
    assert_eq!(body("body:has(> .p > .c) { color: red }"), red);
    assert_eq!(body("body:has(.p .c) { color: red }"), red);
    assert_eq!(body("body:has(> .c > .p) { color: red }"), None);
    assert_eq!(color_of(".p:has(> .c ~ .nope) { color: red }"), None);
}

#[test]
fn tailwind_card_header_grid_with_action() {
    use gpui::GridTrack as T;
    let header = "@container/card-header grid auto-rows-min grid-rows-[auto_auto] items-start gap-2 px-6 has-data-[slot=card-action]:grid-cols-[1fr_auto] [.border-b]:pb-6";
    let action = "col-start-2 row-span-2 row-start-1 self-start justify-self-end";
    let mut tree = Tree::default();
    tree.apply(Op::El(
        2,
        "div".into(),
        Props {
            class: header.into(),
            ..Default::default()
        },
    ));
    let mut attrs = HashMap::new();
    attrs.insert("data-slot".to_string(), "card-action".to_string());
    tree.apply(Op::El(
        3,
        "div".into(),
        Props {
            class: action.into(),
            attrs,
            ..Default::default()
        },
    ));
    tree.apply(Op::Append(BODY, 2));
    tree.apply(Op::Append(2, 3));
    let s = compute(&tree, &Stylesheet::parse(TAILWIND).unwrap(), &WIDE, &|_| Some(0.5));
    assert_eq!(
        s[&2].base.grid_template_columns,
        Some(vec![T::Fr(1.0), T::Auto]),
        "has-data-[slot=card-action]"
    );
    assert_eq!(s[&2].base.grid_template_rows, Some(vec![T::Auto, T::Auto]));
    assert_eq!(s[&2].base.grid_auto_rows, Some(vec![T::MinContent]));
    assert_eq!(
        s[&3].base.justify_self,
        Some(gpui::AlignItems::FlexEnd),
        "Tailwind emits flex-end"
    );
}

#[test]
fn fit_content_width_stops_stretching() {
    let fit = ".fit { width: fit-content }";
    let in_grid = styles(
        &format!("{fit} .p {{ display: grid }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(in_grid[&3].base.justify_self, Some(gpui::AlignItems::Start));
    let in_column = styles(
        &format!("{fit} .p {{ display: flex; flex-direction: column }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(in_column[&3].base.align_self, Some(gpui::AlignItems::Start));
    let centered = styles(
        &format!("{fit} .p {{ display: flex; flex-direction: column; align-items: center }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(centered[&3].base.align_self, None, "already not stretched");
    let in_flow = styles(fit, "p", "fit", None, WIDE);
    assert!(in_flow[&3].fit_block);
}

#[test]
fn gradient_parents_give_shadowed_children_their_midpoint_backdrop() {
    let css = ".p { background: linear-gradient(to right, #f00, #00f) } .s { box-shadow: 0 1px 2px #0000000d }";
    let s = styles(css, "p", "s", None, WIDE);
    let fill = fill_color(&s[&3].base.background).unwrap();
    assert!(
        close(
            Some(fill),
            Rgba {
                r: 0.5,
                g: 0.0,
                b: 0.5,
                a: 1.0
            }
            .into()
        ),
        "{fill:?}"
    );
}

#[test]
fn outlines_paint_as_a_ring() {
    let c = inner(".o { color: #f00; outline: 2px solid }", "o");
    let shadows = c.base.box_shadow.unwrap();
    assert_eq!(shadows.len(), 1);
    assert_eq!(shadows[0].spread_radius, px(2.0));
    assert_eq!(
        Some(shadows[0].color),
        rgb(1.0, 0.0, 0.0),
        "currentColor by default"
    );
    let none = inner(".o { outline-color: red; outline-width: 4px }", "o");
    assert!(
        none.base.box_shadow.is_none(),
        "outline-style defaults to none"
    );
}

#[test]
fn container_properties_are_accepted_and_container_rules_apply() {
    let c = inner(
        ".c { container-type: inline-size; padding-top: 1px } @container (width > 1px) { .c { padding-top: 9px } }",
        "c",
    );
    // A container's own rules query its ancestors, and it has none.
    assert_eq!(c.base.padding.top, pxd(1.0));
    // Size containment: content can't widen an inline-size container (shadcn's `@container/content` inset).
    assert_eq!(c.base.min_size.width, pxl(0.0));
}

#[test]
fn css_wide_keywords_cancel_earlier_declarations() {
    // Tailwind preflight: `a { color: inherit; text-decoration: inherit }` over the UA's blue underline.
    let css = ".ua { color: blue; text-decoration: underline } .reset { color: inherit; text-decoration: inherit }";
    let c = inner(css, "ua reset");
    assert_eq!(text_color(&c), None);
    assert!(c.base.text.as_ref().is_none_or(|t| t.underline.is_none()));
}

#[test]
fn container_queries_use_the_window_size_before_layout() {
    // Tailwind's `@container/content`, `@2xl/content:hidden` and `@max-3xl/content:hidden`.
    let css = ".content { container: content / inline-size } @container content (width >= 42rem) { .a { display: none } } @container content (width < 48rem) { .b { display: none } }";
    let disp = |class| {
        styles(css, "content", class, None, WIDE)
            .remove(&3)
            .unwrap()
            .disp
    };
    assert_eq!(disp("a"), Disp::None);
    assert_eq!(disp("b"), Disp::Block);
}

#[test]
fn translate_from_property_and_transform() {
    let c = inner(".t { translate: -50% 4px }", "t");
    assert_eq!(
        c.base.translate,
        Some(gpui::point(
            DefiniteLength::Fraction(-0.5),
            pxd(4.0).unwrap()
        ))
    );
    let c = inner(
        ".t { transform: translateY(2px) translateX(1rem) translateY(3px) }",
        "t",
    );
    assert_eq!(
        c.base.translate,
        Some(gpui::point(pxd(16.0).unwrap(), pxd(5.0).unwrap()))
    );
}

#[test]
fn translate_after_rotate_moves_along_the_rotated_axes() {
    // sonner's spinner bars: the % translate needs the box size, so the renderer resolves it.
    let bar = inner(".b { transform: rotate(30deg) translate(146%) }", "b");
    assert!((bar.base.rotate.unwrap() - 30.0).abs() < 1e-4);
    assert_eq!(bar.base.translate, None);
    let after = bar.base.translate_after.expect("kept for the renderer");
    assert_eq!(
        (Some(after.x), Some(after.y)),
        (Some(DefiniteLength::Fraction(1.46)), pxd(0.0))
    );
    // In px it folds into the plain translate, rotated: 10px along a 90° turn points down.
    let px_after = inner(
        ".b { transform: translateX(2px) rotate(90deg) translateX(10px) }",
        "b",
    );
    let t = px_after.base.translate.expect("translate");
    assert_eq!(px_after.base.translate_after, None);
    let (
        DefiniteLength::Absolute(AbsoluteLength::Pixels(x)),
        DefiniteLength::Absolute(AbsoluteLength::Pixels(y)),
    ) = (t.x, t.y)
    else {
        panic!("px translate, got {t:?}");
    };
    assert!((f32::from(x) - 2.0).abs() < 1e-4 && (f32::from(y) - 10.0).abs() < 1e-4);
}

#[test]
fn matrix_transforms_decompose_to_the_renderer_transform() {
    let px_len = |l: DefiniteLength| match l {
        DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => f32::from(p),
        other => panic!("px length, got {other:?}"),
    };
    let t = inner(".m { transform: matrix(1, 0, 0, 1, 10, 20) }", "m");
    let translate = t.base.translate.expect("matrix translation");
    assert_eq!((px_len(translate.x), px_len(translate.y)), (10.0, 20.0));
    assert_eq!(t.base.translate_after, None);

    // rotate(30deg) and translate(10px, 0) as one matrix: the translation is the matrix's final
    // 10px offset, untransformed by its rotation.
    let r30 = 30.0_f32.to_radians();
    let (cos, sin) = (r30.cos(), r30.sin());
    let css = format!(".m {{ transform: matrix({cos}, {sin}, {}, {cos}, 10, 0) }}", -sin);
    let m = inner(&css, "m");
    assert!((m.base.rotate.unwrap() - 30.0).abs() < 1e-4);
    let translate = m.base.translate.expect("matrix translation");
    assert!((px_len(translate.x) - 10.0).abs() < 1e-4);
    assert!(px_len(translate.y).abs() < 1e-4);
    assert_eq!(m.base.translate_after, None);

    // Transform-list order decides whether a matrix's translation is scaled.
    let before = inner(".m { transform: matrix(1, 0, 0, 1, 10, 0) scale(2) }", "m");
    assert!((px_len(before.base.translate.unwrap().x) - 10.0).abs() < 1e-4);
    let after_scale = inner(".m { transform: scale(2) matrix(1, 0, 0, 1, 10, 0) }", "m");
    assert!((px_len(after_scale.base.translate.unwrap().x) - 20.0).abs() < 1e-4);

    // An arbitrary invertible matrix reconstructs its four linear coefficients from rotate,
    // skewX and scale in the renderer's order (rotate · skew · scale).
    let m = inner(".m { transform: matrix(2, 0.5, 1, 1.5, 0, 0) }", "m");
    let deg = m.base.rotate.unwrap().to_radians();
    let (sin, cos) = deg.sin_cos();
    let kx = m.base.skew.unwrap().x.to_radians().tan();
    let s = m.base.scale.unwrap();
    let a = [(cos) * s.x, (cos * kx - sin) * s.y, (sin) * s.x, (sin * kx + cos) * s.y];
    let want = [2.0, 1.0, 0.5, 1.5];
    for (got, want) in a.into_iter().zip(want) {
        assert!((got - want).abs() < 1e-4, "{got} != {want}");
    }
}


#[test]
fn a_keyframed_full_turn_keeps_its_winding() {
    let c = inner(
        "@keyframes spin { to { transform: rotate(360deg) } } .s { animation: spin 1s linear infinite }",
        "s",
    );
    let a = c.animation.expect("animation");
    let mut halfway = StyleRefinement::default();
    a.sample(&Look::of(&halfway), 0.5).unwrap().apply(&mut halfway);
    assert!((halfway.rotate.unwrap() - 180.0).abs() < 1e-3, "got {:?}", halfway.rotate);
}



#[test]
fn independent_rotation_turns_transform_translations() {
    let px_len = |l: DefiniteLength| match l {
        DefiniteLength::Absolute(AbsoluteLength::Pixels(p)) => f32::from(p),
        _ => f32::NAN,
    };
    for css in [
        ".a { rotate: 90deg; transform: translate(10px, 0) }",
        ".a { transform: translate(10px, 0); rotate: 90deg }",
    ] {
        let c = inner(css, "a");
        let t = c.base.translate.expect("translation");
        assert!(px_len(t.x).abs() < 1e-4, "x in {css}");
        assert!((px_len(t.y) - 10.0).abs() < 1e-4, "y in {css}");
    }

    // A percentage at the end stays in the rotated local axes for the renderer to resolve.
    let percent = inner(".a { rotate: 90deg; transform: translate(100%, 0) }", "a");
    assert_eq!(percent.base.translate, None);
    assert_eq!(
        percent.base.translate_after,
        Some(gpui::point(DefiniteLength::Fraction(1.0), pxd(0.0).unwrap()))
    );
}


#[test]
fn singular_independent_scale_collapses() {
    // scale: 0 must collapse the element even though the matrix has no exact decomposition.
    let zero = inner(".a { scale: 0 }", "a");
    assert_eq!(zero.base.scale, Some(gpui::point(0.0, 0.0)));
    let partial = inner(".a { rotate: 90deg; scale: 0 1 }", "a");
    assert_eq!(partial.base.scale, Some(gpui::point(0.0, 1.0)));
    assert!((partial.base.rotate.unwrap() - 90.0).abs() < 1e-4);
}

#[test]
fn independent_scale_folds_leading_percentage_translation() {
    // scale(2,1) before a leading translate(100%,0): the x percentage doubles exactly.
    let c = inner(".a { scale: 2 1; transform: translate(100%, 0) }", "a");
    assert_eq!(
        c.base.translate,
        Some(gpui::point(DefiniteLength::Fraction(2.0), pxd(0.0).unwrap()))
    );
    assert_eq!(c.base.translate_after, None);
}

#[test]
fn independent_full_turn_keeps_winding_with_scale() {
    // rotate: 360deg with a constant non-uniform scale must still spin halfway.
    let c = inner(
        "@keyframes rs { to { rotate: 360deg; scale: 2 1 } } .s { animation: rs 1s linear infinite }",
        "s",
    );
    let a = c.animation.expect("animation");
    let mut halfway = StyleRefinement::default();
    a.sample(&Look::of(&halfway), 0.5).unwrap().apply(&mut halfway);
    assert!(
        (halfway.rotate.unwrap_or(0.0) - 180.0).abs() < 1e-3,
        "got {:?}",
        halfway.rotate
    );
}


#[test]
fn negative_scale_reflects_over_the_right_axis() {
    // rotate: 30deg with scale: -1 1: recompose the renderer's rotate·skewX·scale and compare
    // with R30 · S(-1, 1); a wrongly restored angle reflects over the other axis.
    let c = inner(".a { rotate: 30deg; scale: -1 1 }", "a");
    let deg = c.base.rotate.unwrap_or(0.0).to_radians();
    let kx = c.base.skew.unwrap_or_default().x.to_radians().tan();
    let sc = c.base.scale.unwrap_or(gpui::point(1.0, 1.0));
    let (sin, cos) = deg.sin_cos();
    let got = [
        [cos * sc.x, (cos * kx - sin) * sc.y],
        [sin * sc.x, (sin * kx + cos) * sc.y],
    ];
    let r30 = 30f32.to_radians();
    let (s30, c30) = r30.sin_cos();
    let want = [[-c30, -s30], [-s30, c30]];
    for (got, want) in got.into_iter().flatten().zip(want.into_iter().flatten()) {
        assert!((got - want).abs() < 1e-4, "{got} != {want}");
    }
}



#[test]
fn keyframe_none_resets_rotation_and_scale() {
    // A translation-only matrix with `rotate: none; scale: none`: the frame overrides the base
    // transform's rotation and scale, interpolating them to zero and one.
    let c = inner(
        "@keyframes out { to { transform: matrix(1, 0, 0, 1, 10, 0); rotate: none; scale: none } } .a { transform: rotate(45deg) scale(2); animation: out 1s linear forwards }",
        "a",
    );
    let a = c.animation.expect("animation");
    let mut end = StyleRefinement::default();
    a.sample(&Look::of(&c.base), 1.0).unwrap().apply(&mut end);
    assert_eq!(end.rotate, Some(0.0));
    assert_eq!(end.scale, Some(gpui::point(1.0, 1.0)));
}

#[test]
fn rotate_and_scale_none_are_no_transform_at_all() {
    // `none` is the absence of a transform: no value, so no fixed containing block either.
    // A cascade overwriting a real value with `none` clears it, while an explicit zero or one
    // is a real (identity) transform.
    let none = inner(".a { rotate: none; scale: none }", "a");
    assert_eq!((none.base.rotate, none.base.scale), (None, None));
    let cleared = inner(".a { rotate: 30deg; rotate: none; scale: 2; scale: none }", "a");
    assert_eq!((cleared.base.rotate, cleared.base.scale), (None, None));
    let identity = inner(".a { rotate: 0deg; scale: 1 }", "a");
    assert_eq!(identity.base.rotate, Some(0.0));
    assert_eq!(identity.base.scale, Some(gpui::point(1.0, 1.0)));
}

#[test]
fn keyframes_can_return_rotate_and_scale_to_zero_and_one() {
    let c = inner(
        "@keyframes back { to { rotate: 0deg; scale: 1 } } .a { rotate: 45deg; scale: 2; animation: back 1s linear forwards }",
        "a",
    );
    let a = c.animation.expect("animation");
    let mut end = StyleRefinement::default();
    a.sample(&Look::of(&c.base), 1.0).unwrap().apply(&mut end);
    assert_eq!(end.rotate, Some(0.0));
    assert_eq!(end.scale, Some(gpui::point(1.0, 1.0)));
}

#[test]
fn winding_survives_a_nonuniform_transform_scale() {
    let c = inner(
        "@keyframes r { to { rotate: 360deg; transform: scale(2, 1) } } .s { animation: r 1s linear infinite }",
        "s",
    );
    let a = c.animation.expect("animation");
    let mut halfway = StyleRefinement::default();
    a.sample(&Look::of(&halfway), 0.5).unwrap().apply(&mut halfway);
    assert!(
        (halfway.rotate.unwrap_or(0.0) - 180.0).abs() < 1e-3,
        "got {:?}",
        halfway.rotate
    );
}

#[test]
fn independent_rotate_scale_and_transform_compose() {
    let scaled = inner(".a { transform: scale(2); scale: 3 }", "a");
    assert_eq!(scaled.base.scale, Some(gpui::point(6.0, 6.0)));
    let rotated = inner(".a { transform: rotate(20deg); rotate: 30deg }", "a");
    assert!((rotated.base.rotate.unwrap() - 50.0).abs() < 1e-4);

    // Composition is multiplicative, not last-wins, including when a matrix carries the transform's side.
    let matrix = inner(".a { scale: 3 2; transform: matrix(2, 0, 0, 4, 0, 0) }", "a");
    assert_eq!(matrix.base.scale, Some(gpui::point(6.0, 8.0)));

    // A full independent turn also keeps its winding for keyframes.
    let wound = inner(".a { rotate: 360deg }", "a");
    assert!((wound.base.rotate.unwrap() - 360.0).abs() < 1e-4);
}

#[test]
fn a_keyframe_can_animate_translate_to_zero() {
    let c = inner(
        "@keyframes out { to { translate: 0 0 } } .a { translate: 100px 0; animation: out 1s linear forwards }",
        "a",
    );
    let a = c.animation.expect("animation");
    let mut end = StyleRefinement::default();
    a.sample(&Look::of(&c.base), 1.0).unwrap().apply(&mut end);
    assert_eq!(
        end.translate,
        Some(gpui::point(pxd(0.0).unwrap(), pxd(0.0).unwrap()))
    );
}

#[test]
fn keyframe_transform_composes_with_the_translate_property() {
    // tw-animate-css's `enter` keyframe as `animate-in zoom-in-95 fade-in-0` plays it, over a
    // dialog centered by Tailwind v4's `translate` property (not by `transform`).
    let c = inner(
        "
        @keyframes enter { from { opacity: 0; transform: translate3d(0,0,0) scale3d(.95,.95,.95) rotate(0) } }
        .d { translate: -50% -50%; animation: enter .15s ease both; --tw-enter-opacity: 0; --tw-enter-scale: .95 }
        ",
        "d",
    );
    let a = c.animation.as_ref().expect("animation resolved");
    let look = |elapsed: f32| {
        let mut s = StyleRefinement::default();
        a.sample(&Look::of(&c.base), elapsed)
            .expect("runs at once")
            .apply(&mut s);
        s
    };
    let (from, to) = (look(0.0), look(1.0));
    let centered = gpui::point(
        DefiniteLength::Fraction(-0.5),
        DefiniteLength::Fraction(-0.5),
    );
    assert_eq!(
        from.translate,
        Some(centered),
        "the keyframe's zero translate must not replace the element's centering"
    );
    assert_eq!(from.scale, Some(gpui::point(0.95, 0.95)));
    assert_eq!(from.opacity, Some(0.0));
    assert_eq!(to.translate, Some(centered));
}

#[test]
fn static_ignores_insets_and_one_clipped_axis_clips_both() {
    let c = inner(
        ".a { position: absolute; left: 100% } .s { position: static } .o { overflow-y: hidden }",
        "a s o",
    );
    assert_eq!(c.base.inset.left, None);
    assert_eq!(c.base.overflow.x, Some(gpui::Overflow::Scroll));
}

#[test]
fn small_and_dynamic_viewport_units_are_the_window() {
    let c = inner(
        ".s { min-height: 100svh; height: 50dvh; width: 10lvw }",
        "s",
    );
    assert_eq!(c.base.min_size.height, pxl(768.0));
    assert_eq!(c.base.size.height, pxl(384.0));
    assert_eq!(c.base.size.width, pxl(102.4));
}

#[test]
fn calc_of_only_percentages_is_a_percentage() {
    // Tailwind v4's `-translate-y-1/2`.
    let c = inner(
        ".t { --y: calc(calc(1 / 2 * 100%) * -1); translate: 0 var(--y) }",
        "t",
    );
    assert_eq!(
        c.base.translate.map(|t| t.y),
        Some(DefiniteLength::Fraction(-0.5))
    );
}

/// After any change, the incremental restyle must equal a restyle from scratch.
#[test]
fn incremental_restyle_matches_full_restyle() {
    use super::cascade::{Changes, StyleCache, restyle};
    let css = "
        .a { color: red } .a.on { color: blue }
        [data-open] .b { padding-top: 3px }
        .c:last-child { padding-left: 5px }
        .on + .c { padding-bottom: 2px }
        .p:has(.on) { margin-top: 7px }
        .p:has(.on) > .c { margin-right: 4px }
        .v { --x: 9px } .u { padding-right: var(--x) }
        .x { margin-left: 1px }
    ";
    let sheet = Stylesheet::parse(css).unwrap();
    let el = |id, class: &str| {
        Op::El(
            id,
            "div".into(),
            Props {
                class: class.into(),
                ..Default::default()
            },
        )
    };
    let mut tree = Tree::default();
    // body > p#2 > (a#3 > b#4, c#5, c#6), v#7 > u#8
    for op in [
        el(2, "p"),
        el(3, "a"),
        el(4, "b"),
        el(5, "c"),
        el(6, "c"),
        el(7, "v"),
        el(8, "u"),
    ] {
        tree.apply(op);
    }
    for (parent, child) in [(BODY, 2), (2, 3), (3, 4), (2, 5), (2, 6), (BODY, 7), (7, 8)] {
        tree.apply(Op::Append(parent, child));
    }
    let cache = StyleCache::default();
    let all = Changes {
        all: true,
        ..Default::default()
    };
    let mut styles = restyle(
        &tree,
        &sheet,
        &WIDE,
        &|_| Some(0.5),
        &cache,
        &IdMap::default(),
        IdMap::default(),
        &all,
    );
    let set = |class: &str, attrs: &[(&str, &str)]| Props {
        class: class.into(),
        attrs: attrs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    };
    let steps: Vec<(Vec<Op>, Changes)> = vec![
        // A grandchild's class reaches its grandparent's other children through `.p:has(.on) > .c`.
        (
            vec![Op::Set(4, set("b on", &[]))],
            Changes {
                props: vec![4],
                ..Default::default()
            },
        ),
        (
            vec![Op::Set(4, set("b", &[]))],
            Changes {
                props: vec![4],
                ..Default::default()
            },
        ),
        // Own class: .a.on, and the ancestor's :has(.on).
        (
            vec![Op::Set(3, set("a on", &[]))],
            Changes {
                props: vec![3],
                ..Default::default()
            },
        ),
        // An ancestor attribute changes a descendant's match.
        (
            vec![Op::Set(2, set("p", &[("data-open", "")]))],
            Changes {
                props: vec![2],
                ..Default::default()
            },
        ),
        // A sibling's class reaches the next sibling (`+`); repeated ids, as a bulk commit sends.
        (
            vec![Op::Set(5, set("c on", &[]))],
            Changes {
                props: vec![5, 5],
                children: vec![2, 2],
                ..Default::default()
            },
        ),
        // Removing the last child makes its sibling the last child.
        (
            vec![Op::Remove(2, 6)],
            Changes {
                children: vec![2],
                gone: vec![6],
                ..Default::default()
            },
        ),
        // A subtree leaves, changes while out of the document, and comes back.
        (
            vec![Op::Detach(BODY, 7)],
            Changes {
                children: vec![BODY],
                gone: vec![7, 8],
                ..Default::default()
            },
        ),
        (
            vec![Op::Set(8, set("u x", &[]))],
            Changes {
                props: vec![8],
                ..Default::default()
            },
        ),
        (
            vec![Op::Append(BODY, 7)],
            Changes {
                children: vec![BODY],
                ..Default::default()
            },
        ),
        // A variable from an ancestor reaches a descendant through inheritance.
        (
            vec![Op::Set(7, set("", &[]))],
            Changes {
                props: vec![7],
                ..Default::default()
            },
        ),
    ];
    for (ops, changes) in steps {
        for op in ops {
            tree.apply(op);
        }
        styles = restyle(
            &tree,
            &sheet,
            &WIDE,
            &|_| Some(0.5),
            &cache,
            &IdMap::default(),
            styles,
            &changes,
        );
        let full = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
        assert_eq!(styles, full);
    }
}

/// Without sibling selectors only changed and attached nodes restyle; a node moved under another
/// ancestor still rematches descendant selectors below it.
#[test]
fn incremental_restyle_without_sibling_selectors() {
    use super::cascade::{Changes, StyleCache, restyle};
    let sheet = Stylesheet::parse(".a .b { padding-top: 3px } .p > .b { margin-top: 1px }").unwrap();
    assert!(!sheet.reads_siblings);
    let el = |id, class: &str| {
        Op::El(
            id,
            "div".into(),
            Props {
                class: class.into(),
                ..Default::default()
            },
        )
    };
    let mut tree = Tree::default();
    // body > a#2 > x#3 > b#4, p#5 > b#6
    for op in [el(2, "a"), el(3, "x"), el(4, "b"), el(5, "p"), el(6, "b")] {
        tree.apply(op);
    }
    for (parent, child) in [(BODY, 2), (2, 3), (3, 4), (BODY, 5), (5, 6)] {
        tree.apply(Op::Append(parent, child));
    }
    let cache = StyleCache::default();
    let all = Changes {
        all: true,
        ..Default::default()
    };
    let mut styles = restyle(&tree, &sheet, &WIDE, &|_| Some(0.5), &cache, &IdMap::default(), IdMap::default(), &all);
    let steps: Vec<(Op, Changes)> = vec![
        // x (with b inside) moves from under .a to under .p: b loses `.a .b`.
        (
            Op::Append(5, 3),
            Changes {
                children: vec![5],
                attached: vec![3],
                ..Default::default()
            },
        ),
        // A new b straight under .p.
        (el(7, "b"), Changes::default()),
        (
            Op::Insert(5, 7, 6),
            Changes {
                children: vec![5],
                attached: vec![7],
                ..Default::default()
            },
        ),
        // Removing a sibling restyles nothing else.
        (
            Op::Remove(5, 6),
            Changes {
                children: vec![5],
                gone: vec![6],
                ..Default::default()
            },
        ),
    ];
    for (op, changes) in steps {
        tree.apply(op);
        styles = restyle(&tree, &sheet, &WIDE, &|_| Some(0.5), &cache, &IdMap::default(), styles, &changes);
        assert_eq!(styles, compute(&tree, &sheet, &WIDE, &|_| Some(0.5)));
    }
}

#[test]
fn keyframes_resolve_through_the_elements_variables() {
    // tw-animate-css: `.animate-in` runs `enter`, whose `from` reads variables set by other classes.
    let css = "
        @keyframes enter { from { opacity: var(--tw-enter-opacity, 1); transform: translate3d(0, var(--tw-enter-translate-y, 0), 0) scale3d(var(--tw-enter-scale, 1), var(--tw-enter-scale, 1), var(--tw-enter-scale, 1)) rotate(var(--tw-enter-rotate, 0)) } }
        .animate-in { animation: enter .2s ease-out 0s 1 normal both }
        .fade-in-0 { --tw-enter-opacity: 0 } .zoom-in-95 { --tw-enter-scale: .95 } .slide { --tw-enter-translate-y: -8px }
    ";
    let c = inner(css, "animate-in fade-in-0 zoom-in-95 slide");
    let a = c.animation.expect("animation");
    assert_eq!(
        (a.name.as_str(), a.duration, a.frames.len()),
        ("enter", 0.2, 1)
    );
    assert!(a.fill_backwards && a.fill_forwards);
    let mut start = StyleRefinement::default();
    a.sample(&Look::of(&start), 0.0).unwrap().apply(&mut start);
    assert_eq!(start.opacity, Some(0.0));
    assert_eq!(start.scale, Some(gpui::point(0.95, 0.95)));
    // `rotate(0)` and a zero translate are no-ops that compose with the element's own
    // `rotate`/`translate` properties, not values that replace them; a real translate stays.
    assert_eq!(start.rotate, None);
    assert_eq!(start.translate.map(|t| t.y), pxd(-8.0));
    assert!(
        inner(css, "fade-in-0").animation.is_none(),
        "no animation without animation-name"
    );
}

#[test]
fn rotate_scale_z_index_and_svg_paint() {
    let c = inner(
        ".r { rotate: 90deg; scale: .5 2; z-index: 50; fill: currentColor; stroke: none; color: #00f }",
        "r",
    );
    assert_eq!(c.base.rotate, Some(90.0));
    assert_eq!(c.base.scale, Some(gpui::point(0.5, 2.0)));
    assert_eq!(c.z_index, Some(50));
    assert_eq!(c.fill, Some(Paint::Color(rgb(0.0, 0.0, 1.0).unwrap())));
    assert_eq!(c.stroke, Some(Paint::None));
    let tick = ".t { background-image: url(data:image/png;base64,YWJj) }";
    assert!(inner(tick, "t").bg_image.is_some());
    // (Distinct selectors: lightningcss merges adjacent rules with the same one.)
    assert!(inner(&format!("{tick} div.t {{ appearance: none }}"), "t").bg_image.is_none());
    assert!(inner(&format!(".t {{ appearance: none }} div{tick}"), "t").bg_image.is_some());
    let link = inner(".u { text-underline-offset: 4px; text-decoration-line: underline }", "u");
    assert_eq!(link.base.text.and_then(|t| t.underline).and_then(|u| u.offset), Some(px(4.0)));
    let dense = inner(".d { grid-auto-flow: dense }", "d");
    assert_eq!(dense.base.grid_auto_flow, Some(gpui::GridAutoFlow::RowDense));
    let wrap = |v: &str| inner(&format!(".t {{ text-wrap: {v} }}"), "t").base.text.unwrap_or_default();
    assert_eq!((wrap("balance").balance, wrap("nowrap").white_space), (Some(true), Some(gpui::WhiteSpace::Nowrap)));
    let content = |v: &str| inner(&format!(".x::before {{ content: {v} }}"), "x").content;
    assert_eq!(content(r#""a" attr(data-x) " \\201C""#), None, "the element itself has no content");
    let css = r#".x::before { content: "(" counter(step, upper-roman) ") \201C" open-quote / "alt" }"#;
    let out = styles(css, "", "x", None, WIDE);
    let text = out[&super::cascade::pseudo_id(3, super::Pseudo::Before)].content.clone().unwrap();
    assert_eq!(text, "(\u{E000}counter step upper-roman\u{E001}) \u{201C}\u{201C}");
    let canvas = inner(".s { background-color: Canvas; color: CanvasText }", "s");
    assert_eq!((fill_color(&canvas.base.background), canvas.color), (Some(gpui::white()), gpui::black()));
    let k = inner(".k { transform: skew(10deg, 5deg) skewX(5deg) }", "k");
    // Combined skews don't add as angles: recompose the renderer's rotate·skewX·scale and
    // compare it with the two CSS skew matrices multiplied in transform-list order.
    let deg = k.base.rotate.unwrap_or(0.0).to_radians();
    let kx = k.base.skew.unwrap_or_default().x.to_radians().tan();
    let sc = k.base.scale.unwrap_or(gpui::point(1.0, 1.0));
    let (sin, cos) = deg.sin_cos();
    let got = [
        [cos * sc.x, (cos * kx - sin) * sc.y],
        [sin * sc.x, (sin * kx + cos) * sc.y],
    ];
    let (x1, y1, x2) = (10f32.to_radians().tan(), 5f32.to_radians().tan(), 5f32.to_radians().tan());
    let want = [[1.0, x1 + x2], [y1, y1 * x2 + 1.0]];
    for (got, want) in got.into_iter().flatten().zip(want.into_iter().flatten()) {
        assert!((got - want).abs() < 1e-4, "{got} != {want}");
    }
    let t = inner(".t { transform: rotate(45deg) scale(2) }", "t");
    assert!((t.base.rotate.unwrap() - 45.0).abs() < 1e-4);
    let scale = t.base.scale.unwrap();
    assert!((scale.x - 2.0).abs() < 1e-4 && (scale.y - 2.0).abs() < 1e-4);
}

#[test]
fn text_transform_inherits_and_line_clamp_applies() {
    use super::props::TextCase;
    let s = styles(
        ".o { text-transform: capitalize } .c { -webkit-line-clamp: 2; display: -webkit-box }",
        "o",
        "c",
        None,
        WIDE,
    );
    assert_eq!(
        s[&3].case,
        TextCase::Capitalize,
        "inherited from the parent"
    );
    assert_eq!(
        TextCase::Capitalize.apply("hello  wide-world"),
        "Hello  Wide-world"
    );
    assert_eq!(s[&3].base.text.as_ref().and_then(|t| t.line_clamp), Some(2));
    assert_eq!(s[&3].disp, Disp::Block);
}

#[test]
fn sr_only_clip_hides() {
    let c = inner(".sr-only { clip-path: inset(50%) }", "sr-only");
    assert_eq!(c.base.visibility, Some(gpui::Visibility::Hidden));
    assert_eq!(inner(".v { clip-path: none }", "v").base.visibility, None);
}

#[test]
fn clip_path_shapes_resolve_to_gpui_shapes() {
    let pxd = |v: f32| DefiniteLength::Absolute(AbsoluteLength::Pixels(px(v)));
    let c = inner(".x { clip-path: circle(40%) }", "x");
    assert_eq!(
        c.base.clip_path,
        Some(gpui::ClipPath::Circle {
            center: gpui::point(DefiniteLength::Fraction(0.5), DefiniteLength::Fraction(0.5)),
            radius: gpui::ClipRadius::Length(DefiniteLength::Fraction(0.4)),
        })
    );
    let e = inner(".x { clip-path: ellipse(50% 30% at 25% 75%) }", "x");
    assert_eq!(
        e.base.clip_path,
        Some(gpui::ClipPath::Ellipse {
            center: gpui::point(DefiniteLength::Fraction(0.25), DefiniteLength::Fraction(0.75)),
            radius_x: gpui::ClipRadius::Length(DefiniteLength::Fraction(0.5)),
            radius_y: gpui::ClipRadius::Length(DefiniteLength::Fraction(0.3)),
        })
    );
    let p = inner(".x { clip-path: polygon(50% 0, 100px 100%, 0 100%) }", "x");
    let gpui::ClipPath::Polygon { points, evenodd } = p.base.clip_path.clone().unwrap() else {
        panic!("polygon clip-path");
    };
    assert!(!evenodd);
    assert_eq!(points.len(), 3);
    assert_eq!(points[0], gpui::point(DefiniteLength::Fraction(0.5), pxd(0.0)));
    assert_eq!(points[1], gpui::point(pxd(100.0), DefiniteLength::Fraction(1.0)));
    // A px point is not a percentage polygon for the SVG-image baking path.
    assert_eq!(p.clip_polygon, None);
    let i = inner(".x { clip-path: inset(8px 16px round 10px) }", "x");
    assert_eq!(
        i.base.clip_path,
        Some(gpui::ClipPath::Inset {
            top: pxd(8.0),
            right: pxd(16.0),
            bottom: pxd(8.0),
            left: pxd(16.0),
            radii: [pxd(10.0); 4],
        })
    );
    // `none` stays set (as a full-box inset), so it can clear a base shape.
    assert!(inner(".x { clip-path: none }", "x").base.clip_path.is_some());
}

#[test]
fn mix_blend_mode_maps_to_gpui_blend() {
    for (css, want) in [
        ("multiply", gpui::BlendMode::Multiply),
        ("screen", gpui::BlendMode::Screen),
        ("overlay", gpui::BlendMode::Overlay),
        ("difference", gpui::BlendMode::Difference),
        ("normal", gpui::BlendMode::Normal),
    ] {
        let c = inner(&format!(".x {{ mix-blend-mode: {css} }}"), "x");
        assert_eq!(c.base.mix_blend_mode, Some(want), "{css}");
    }
}

#[test]
fn mask_image_linear_gradient_is_a_group_mask_not_an_icon() {
    let c = inner(
        ".x { background-color: #111827; mask-image: linear-gradient(to right, #000, transparent) }",
        "x",
    );
    // Not the icon path: the element's own background stays for the mask to fade.
    assert!(c.mask_image.is_none());
    assert!(c.base.background.is_some());
    let m = c.base.mask_gradient.clone().expect("gradient mask");
    assert_eq!(m.angle, 90.0);
    assert_eq!(m.stops.len(), 2);
    assert_eq!(m.stops[0].at, DefiniteLength::Fraction(0.0));
    assert_eq!(m.stops[1].at, DefiniteLength::Fraction(1.0));
    assert_eq!(m.stops[1].color.a, 0.0);
    assert!(!m.luminance);
    // The default direction is to the bottom, and `mask-mode` composes in either order.
    let c = inner(
        ".x { mask-mode: luminance; mask-image: linear-gradient(#000, #fff) }",
        "x",
    );
    let m = c.base.mask_gradient.clone().expect("gradient mask");
    assert_eq!(m.angle, 180.0);
    assert!(m.luminance);
    // `none` stays set (stop-less), so it can clear a base mask.
    let c = inner(".x { mask-image: none }", "x");
    assert!(c.base.mask_gradient.is_some_and(|m| m.stops.is_empty()));
}

#[test]
fn tw_animate_css_minified_enter_animation() {
    // Verbatim from tw-animate-css as Tailwind emits it: `var()`s back to back, no spaces.
    let css = "
        .animate-in { animation: enter var(--tw-animation-duration,var(--tw-duration,.15s))var(--tw-ease,ease)var(--tw-animation-delay,0s)var(--tw-animation-iteration-count,1)var(--tw-animation-direction,normal)var(--tw-animation-fill-mode,none); }
        .fade-in-0 { --tw-enter-opacity: calc(0/100); --tw-enter-opacity: 0; }
        .zoom-in-95 { --tw-enter-scale: calc(95*1%); --tw-enter-scale: .95; }
        @keyframes enter { from {
            opacity: var(--tw-enter-opacity,1);
            transform: translate3d(var(--tw-enter-translate-x,0),var(--tw-enter-translate-y,0),0)scale3d(var(--tw-enter-scale,1),var(--tw-enter-scale,1),var(--tw-enter-scale,1))rotate(var(--tw-enter-rotate,0));
            filter: blur(var(--tw-enter-blur,0));
        } }
    ";
    let a = inner(css, "animate-in fade-in-0 zoom-in-95")
        .animation
        .expect("animation parses");
    assert_eq!((a.duration, a.iterations), (0.15, 1.0));
    let mut s = StyleRefinement::default();
    a.sample(&Look::of(&s), 0.0).unwrap().apply(&mut s);
    assert_eq!(
        (s.opacity, s.scale),
        (Some(0.0), Some(gpui::point(0.95, 0.95)))
    );
}

#[test]
fn dir_follows_the_nearest_dir_attribute_and_defaults_to_ltr() {
    let css = ".a:dir(ltr) { opacity: 0.5 } .a:dir(rtl) { opacity: 0.25 }";
    assert_eq!(inner(css, "a").base.opacity, Some(0.5));
    let mut tree = Tree::default();
    let mut attrs = HashMap::new();
    attrs.insert("dir".to_string(), "RTL".to_string());
    tree.apply(Op::El(
        2,
        "div".into(),
        Props {
            attrs,
            ..Default::default()
        },
    ));
    tree.apply(Op::El(
        3,
        "div".into(),
        Props {
            class: "a".into(),
            ..Default::default()
        },
    ));
    tree.apply(Op::Append(BODY, 2));
    tree.apply(Op::Append(2, 3));
    let s = compute(&tree, &Stylesheet::parse(css).unwrap(), &WIDE, &|_| Some(0.5));
    assert_eq!(s[&3].base.opacity, Some(0.25));
}

#[test]
fn translate_property_and_transform_translations_compose() {
    let both = inner(".a { translate: -50% 4px; transform: translateX(10px) translateY(2px) }", "a");
    assert_eq!(
        both.base.translate,
        Some(gpui::point(
            DefiniteLength::Calc(-0.5, px(10.0)),
            pxd(6.0).unwrap(),
        ))
    );
    assert_eq!(both.base.translate_px, None);

    // Declaration order does not matter: these are different properties, which CSS composes.
    let reverse = inner(".a { transform: translateX(10px) translateY(2px); translate: -50% 4px }", "a");
    assert_eq!(reverse.base.translate, both.base.translate);

    // A matrix's translation composes with the independent property too.
    let matrix = inner(".a { translate: 5px 6px; transform: matrix(1, 0, 0, 1, 10, 20) }", "a");
    assert_eq!(
        matrix.base.translate,
        Some(gpui::point(pxd(15.0).unwrap(), pxd(26.0).unwrap()))
    );

    // Cancelling parts are an explicit zero, which a keyframe can animate towards.
    let cancel = inner(".a { translate: 50% 10px; transform: translate(-50%, -10px) }", "a");
    assert_eq!(
        cancel.base.translate,
        Some(gpui::point(pxd(0.0).unwrap(), pxd(0.0).unwrap()))
    );

    // A rotated percentage translation remains separate: it is along the rotated axes, while the
    // independent translate stays final and axis-aligned.
    let rotated = inner(".a { translate: -50% 4px; transform: rotate(30deg) translate(146%) }", "a");
    assert_eq!(
        rotated.base.translate,
        Some(gpui::point(DefiniteLength::Fraction(-0.5), pxd(4.0).unwrap()))
    );
    assert_eq!(
        rotated.base.translate_after,
        Some(gpui::point(DefiniteLength::Fraction(1.46), pxd(0.0).unwrap()))
    );
}

#[test]
fn mixed_calc_translate_keeps_both_parts() {
    // shadcn's tooltip arrow: `translate-y-[calc(-50%-2px)]`.
    let c = inner(".a { translate: 0 calc(-50% - 2px) }", "a");
    assert_eq!(
        c.base.translate,
        Some(gpui::point(
            pxd(0.0).unwrap(),
            DefiniteLength::Calc(-0.5, px(-2.0)),
        ))
    );
    assert_eq!(c.base.translate_px, None);
    let plain = inner(".a { translate: 4px 50% }", "a");
    assert_eq!(plain.base.translate_px, None);
}

#[test]
fn transform_origin_keywords_lengths_and_percentages() {
    let origin = |v: &str| {
        inner(&format!(".a {{ transform-origin: {v} }}"), "a")
            .base
            .transform_origin
    };
    let f = DefiniteLength::Fraction;
    assert_eq!(
        origin("0 0"),
        Some(gpui::point(pxd(0.0).unwrap(), pxd(0.0).unwrap()))
    );
    assert_eq!(
        origin("100% 0"),
        Some(gpui::point(f(1.0), pxd(0.0).unwrap()))
    );
    assert_eq!(
        origin("center 0"),
        Some(gpui::point(f(0.5), pxd(0.0).unwrap()))
    );
    assert_eq!(origin("right bottom"), Some(gpui::point(f(1.0), f(1.0))));
    assert_eq!(origin("center"), None, "the default");
}

#[test]
fn tailwind_gradients_survive_their_interpolation_color_space() {
    // Tailwind v4's `bg-gradient-to-t from-primary/5 to-card`, as compiled.
    let css = r#"
      :root { --primary: oklch(0.205 0 0); --card: oklch(1 0 0); }
      .g { --tw-gradient-position: to top in oklab; background-image: linear-gradient(var(--tw-gradient-stops)); }
      .f { --tw-gradient-from: var(--primary);
           @supports (color: color-mix(in lab, red, red)) { --tw-gradient-from: color-mix(in oklab, var(--primary) 5%, transparent); }
           --tw-gradient-stops: var(--tw-gradient-via-stops, var(--tw-gradient-position), var(--tw-gradient-from) var(--tw-gradient-from-position), var(--tw-gradient-to) var(--tw-gradient-to-position)); }
      .t { --tw-gradient-to: var(--card); }
      @property --tw-gradient-from-position { syntax: "<length-percentage>"; inherits: false; initial-value: 0%; }
      @property --tw-gradient-to-position { syntax: "<length-percentage>"; inherits: false; initial-value: 100%; }
    "#;
    let bg = format!("{:?}", inner(css, "g f t").base.background);
    assert!(bg.contains("LinearGradient(0,") && bg.contains("Oklab"), "{bg}");
    let plain = format!("{:?}", inner(".g { background-image: linear-gradient(red, blue) }", "g").base.background);
    assert!(plain.contains("sRGB"), "{plain}");
    // Primary at 5% over the white behind it: opaque, so gpui's straight-alpha blend matches a browser's.
    assert!(bg.contains("l: 0.953") && bg.contains("a: 1.0"), "{bg}");
    let radial = inner(".g { background-image: radial-gradient(in oklab, red, blue) }", "g");
    assert!(format!("{:?}", radial.base.background).contains("RadialGradient"));
}

#[test]
fn container_queries_read_the_named_containers_size() {
    // Tailwind v4's `@container/main` and `@xl/main:grid-cols-2`.
    let css = r#"
      .main { container-type: inline-size; container-name: main; }
      @container main (width >= 36rem) { .x { color: red } }
      @container card (width >= 1px) { .x { background-color: red } }
    "#;
    let sheet = Stylesheet::parse(css).unwrap();
    let tree = tree("main", "x", None);
    let all = Changes {
        all: true,
        ..Default::default()
    };
    let at = |width: Option<f32>| {
        let sizes: IdMap<(f32, f32)> = width.map(|w| (2, (w, 100.0))).into_iter().collect();
        let cache = StyleCache::default();
        let out = restyle(
            &tree,
            &sheet,
            &WIDE,
            &|_| Some(0.5),
            &cache,
            &sizes,
            IdMap::default(),
            &all,
        );
        assert!(out[&2].container);
        // No container named `card`: that query never matches.
        assert!(out[&3].base.background.is_none());
        text_color(&out[&3])
    };
    assert_eq!(at(Some(600.0)), rgb(1.0, 0.0, 0.0));
    assert_ne!(at(Some(500.0)), rgb(1.0, 0.0, 0.0));
    // Before the first layout, the window (1024px) stands in.
    assert_eq!(at(None), rgb(1.0, 0.0, 0.0));
}

#[test]
fn placeholder_cascade_carries_color_opacity_and_font() {
    use gpui::{FontStyle, FontWeight};
    // A rule setting color, opacity and font: all three reach the placeholder style, and the
    // font refinement carries only what the rule set.
    let out = styles(
        ".t { color: rgb(255, 0, 0) } .t::placeholder { color: rgb(0, 0, 255); opacity: .25; font-size: 20px; font-weight: bold; font-style: italic }",
        "",
        "t",
        None,
        WIDE,
    );
    let ph = out[&3].placeholder.clone().expect("a ::placeholder rule");
    assert_eq!(ph.color, rgb(0.0, 0.0, 1.0).unwrap());
    assert_eq!(ph.opacity, Some(0.25));
    let text = ph.text.expect("the rule sets font properties");
    assert_eq!(text.font_size, Some(AbsoluteLength::Pixels(px(20.0))));
    assert_eq!(text.font_weight, Some(FontWeight::BOLD));
    assert_eq!(text.font_style, Some(FontStyle::Italic));
    assert_eq!(text.color, Some(rgb(0.0, 0.0, 1.0).unwrap()));

    // A rule setting only a font: the color is the field's, dimmed to half opacity.
    let out = styles(".t { color: rgb(255, 0, 0) } .t::placeholder { font-size: 9px }", "", "t", None, WIDE);
    let ph = out[&3].placeholder.clone().expect("a ::placeholder rule");
    assert_eq!(ph.color, rgb(1.0, 0.0, 0.0).unwrap(), "inherits the field's color");
    assert_eq!(ph.opacity, Some(0.5), "dimmed by default, as browsers draw it");

    // A rule setting only opacity: that opacity over the field's color, no extra dimming.
    let out = styles(".t { color: rgb(255, 0, 0) } .t::placeholder { opacity: .1 }", "", "t", None, WIDE);
    let ph = out[&3].placeholder.clone().expect("a ::placeholder rule");
    assert_eq!((ph.color, ph.opacity), (rgb(1.0, 0.0, 0.0).unwrap(), Some(0.1)));

    // No rule: no placeholder style (the host's own default applies).
    let out = styles(".t { color: red }", "", "t", None, WIDE);
    assert_eq!(out[&3].placeholder, None);
}

#[test]
fn before_and_after_boxes_cascade_from_their_element() {
    use super::Pseudo;
    use super::cascade::pseudo_id;
    // Tailwind's `after:absolute` (content via its @property default), vaul's drawer `::after`,
    // and a `::before` whose `content: none` makes no box.
    let css = r#"
      @property --tw-content { syntax: "*"; inherits: false; initial-value: ""; }
      .o { color: red }
      .t { background-color: rgb(0, 0, 255) }
      .t::after { content: var(--tw-content); position: absolute; width: 10px; background: inherit }
      [data-vaul-drawer]::after { content: ''; background: inherit }
      .t::before { content: none }
      .t::placeholder { color: blue }
    "#;
    let out = styles(css, "o", "t", None, WIDE);
    let after = &out[&pseudo_id(3, Pseudo::After)];
    assert_eq!(out[&3].placeholder.as_ref().map(|p| p.color), Some(rgb(0.0, 0.0, 1.0).unwrap()));
    assert_eq!(out[&3].placeholder.as_ref().and_then(|p| p.opacity), None, "a rule that sets a color is not dimmed");
    assert_eq!(out[&1].placeholder, None);
    assert_eq!(after.content.as_deref(), Some(""));
    assert_eq!(after.base.position, Some(gpui::Position::Absolute));
    assert_eq!(after.base.size.width, pxl(10.0));
    assert_eq!(
        after.color,
        rgb(1.0, 0.0, 0.0).unwrap(),
        "inherits from its element"
    );
    let bg = fill_color(&after.base.background);
    assert_eq!(
        bg,
        rgb(0.0, 0.0, 1.0),
        "background: inherit takes the element's"
    );
    assert!(!out.contains_key(&pseudo_id(3, Pseudo::Before)));
    // The element itself is untouched.
    assert_ne!(out[&3].base.position, Some(gpui::Position::Absolute));
}

#[test]
fn selection_colors_cascade_and_inherit() {
    let blue = rgb(0.0, 0.0, 1.0).unwrap();
    let red = rgb(1.0, 0.0, 0.0).unwrap();
    let green = rgb(0.0, 128.0 / 255.0, 0.0).unwrap();
    // A rule on the outer element: its own blue-on-red, inherited by a rule-less inner one.
    let css = ".t::selection { color: blue; background-color: rgb(255, 0, 0) }";
    let out = styles(css, "t", "", None, WIDE);
    assert_eq!(out[&2].selection, Some((Some(blue), Some(red))));
    assert_eq!(out[&3].selection, Some((Some(blue), Some(red))), "inherited");
    // No rule anywhere: the platform highlight.
    let out = styles("", "t", "u", None, WIDE);
    assert_eq!(out[&3].selection, None);
    // A background-only rule on the inner element: its background wins, and its text color
    // is its own (black here), not the ancestor rule's.
    let css = ".t::selection { color: blue; background-color: rgb(255, 0, 0) } .u::selection { background-color: rgb(0, 128, 0) }";
    let out = styles(css, "t", "u", None, WIDE);
    assert_eq!(out[&3].selection, Some((Some(gpui::black()), Some(green))));
    // An app-wide rule reaches every element.
    let out = styles("::selection { background-color: rgb(255, 0, 0) }", "", "", None, WIDE);
    assert_eq!(out[&3].selection, Some((Some(gpui::black()), Some(red))));
}

#[test]
fn marker_pseudo_styles_the_marker_text() {
    let out = styles(
        r#"div::marker { color: rgb(255, 0, 0); font-size: 24px; content: "\2192 " }"#,
        "",
        "",
        None,
        WIDE,
    );
    let marker = out[&3].marker.as_ref().expect("::marker style");
    assert_eq!(marker.content.as_deref(), Some("\u{2192}"));
    let text = marker.text.as_ref().expect("text refinement");
    assert_eq!(text.color, rgb(1.0, 0.0, 0.0));
    assert!(text.font_size.is_some());
}

#[test]
fn hidden_border_sides_keep_the_drawn_sides_color() {
    // FullCalendar: gray borders, with the sides it hides reset by a shorthand (to currentColor).
    let css = ".c { color: #000; border: 1px solid #ddd } .h { border-left: 0 !important; border-right: 0 !important }";
    let c = inner(css, "c h");
    assert_eq!(
        c.base.border_color,
        rgb(
            0xdd as f32 / 255.0,
            0xdd as f32 / 255.0,
            0xdd as f32 / 255.0
        )
    );
    assert_eq!(
        c.base.border_widths.left,
        Some(AbsoluteLength::Pixels(px(0.0)))
    );
}

#[test]
fn checked_inputs_style_their_siblings() {
    let css = ".r:checked ~ span { color: #f00 }";
    let red = |checked: bool| {
        let mut tree = Tree::default();
        let attrs = if checked {
            HashMap::from([("checked".to_string(), String::new())])
        } else {
            HashMap::new()
        };
        let input = Props {
            class: "r".into(),
            attrs,
            ..Default::default()
        };
        for op in [
            Op::El(2, "input".into(), input),
            Op::El(3, "span".into(), Props::default()),
            Op::Append(BODY, 2),
            Op::Append(BODY, 3),
        ] {
            tree.apply(op);
        }
        let s = compute(&tree, &Stylesheet::parse(css).unwrap(), &WIDE, &|_| Some(0.5));
        text_color(&s[&3]) == rgb(1.0, 0.0, 0.0)
    };
    assert!(red(true));
    assert!(!red(false));
}

#[test]
fn backdrop_blur_from_tailwind() {
    // Tailwind v4's `backdrop-blur-[32px]`, unset siblings and the -webkit- copy included.
    let css = ".b { --tw-backdrop-blur: blur(32px); -webkit-backdrop-filter: var(--tw-backdrop-blur,) var(--tw-backdrop-brightness,); backdrop-filter: var(--tw-backdrop-blur,) var(--tw-backdrop-brightness,) } .n { backdrop-filter: none }";
    assert_eq!(inner(css, "b").base.backdrop_blur, Some(px(32.0).into()));
    assert_eq!(inner(css, "n").base.backdrop_blur, None);
}

#[test]
fn pointer_events_none_inherits_and_auto_restores() {
    let s = styles(".o { pointer-events: none }", "o", "", None, WIDE);
    assert!(s[&2].no_pointer && s[&3].no_pointer, "inherited from the parent");
    let s = styles(".o { pointer-events: none } .c { pointer-events: auto }", "o", "c", None, WIDE);
    assert!(!s[&3].no_pointer);
}

#[test]
fn focus_visible_rules_apply_only_to_the_visible_focus_style() {
    let s = styles(".c:focus { opacity: .5 } .c:focus-visible { margin-left: 3px }", "", "c", None, WIDE);
    let c = &s[&3];
    let focus = c.focus.as_deref().expect("a :focus style");
    assert_eq!(focus.opacity, Some(0.5));
    assert_eq!(focus.margin.left, None, ":focus-visible isn't plain focus");
    let visible = c.focus_visible.as_deref().expect("a :focus-visible style");
    assert_eq!(visible.opacity, Some(0.5), "plain :focus rules hold too");
    assert!(visible.margin.left.is_some());
}

#[test]
fn ch_is_the_width_of_the_fonts_zero() {
    let fonts = |f: &str| match f {
        "Inter" => Some(0.625),
        ".SystemUIFont" => Some(0.5),
        _ => None,
    };
    let css = ".o { font-family: Missing, Inter; font-size: 10px } .c { width: 25ch; font-size: 16px }";
    let sheet = Stylesheet::parse(css).unwrap();
    let s = compute(&tree("o", "c", None), &sheet, &WIDE, &fonts);
    // The inner box inherits Inter: 25 × 0.625 × its own 16px.
    assert_eq!(s[&3].base.size.width, Some(px(250.0).into()));
    let s = compute(&tree("", "c", None), &sheet, &WIDE, &fonts);
    assert_eq!(s[&3].base.size.width, Some(px(200.0).into()), "the system font's zero");
}

#[test]
fn svg_presentation_properties_pass_through_as_attributes() {
    let c = inner(".c { fill-opacity: 0.1; stroke-dasharray: 5 2; stroke-width: 2px }", "c");
    let get = |name| c.presentation.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str());
    assert_eq!(get("fill-opacity"), Some(".1"));
    assert_eq!(get("stroke-dasharray"), Some("5 2"));
    assert_eq!(get("stroke-width"), Some("2px"));
}

#[test]
fn box_shadow_none_overrides_an_earlier_shadow() {
    // MUI's contained button: its theme drops the hover shadow MUI gives it.
    let css = ":root { --s4: 0 4px 8px black }
        .b { box-shadow: 0 1px 2px red } .b:hover { box-shadow: var(--s4) }
        @media (hover: none) { .b:hover { box-shadow: 0 0 red } }
        .b:hover { background-image: none; box-shadow: none }";
    let c = inner(css, "b");
    assert_eq!(c.base.box_shadow.as_ref().map(Vec::len), Some(1));
    let hover = c.hover.as_deref().expect("a hover style");
    assert_eq!(hover.box_shadow, Some(vec![]));
}

#[test]
fn inset_shadows_are_kept_apart_and_leave_see_through_boxes_alone() {
    // MUI's dashboard cards: two inset highlights and an outer shadow.
    let css = ".card { box-shadow: inset 0 1px 0 1px #fff9, inset 0 -1px 0 1px #ddd, 0 2px 4px #0003 }
        .flat { box-shadow: inset 0 1px 0 1px #fff9 }";
    let card = inner(css, "card");
    let inset = card.base.inset_shadow.clone().unwrap();
    assert_eq!(inset.len(), 2);
    assert_eq!((inset[0].offset.y, inset[0].spread_radius), (px(1.0), px(1.0)));
    assert_eq!(card.base.box_shadow.as_ref().map(Vec::len), Some(1));
    // Only an outer shadow needs the box filled to hide what gpui draws under it.
    let flat = inner(css, "flat");
    assert_eq!(flat.base.box_shadow, Some(vec![]));
    assert!(flat.base.background.is_none());
}

#[test]
fn only_hover_on_an_ancestor_can_make_a_group() {
    let css = r".a:hover { color: red } .group:hover .b { color: red } .c:is(:where(.group):hover *) { color: red }";
    let sheet = Stylesheet::parse(css).unwrap();
    // After the UA stylesheet's.
    let flags: Vec<(bool, bool)> = sheet.entries[sheet.entries.len() - 3..]
        .iter()
        .map(|e| (e.states != 0, e.ancestor_states != 0))
        .collect();
    assert_eq!(flags, [(true, false), (true, true), (true, true)]);
}

#[test]
fn app_region_marks_title_bar_parts() {
    // Electron's `-webkit-app-region` too; not inherited: the press decides by the innermost box.
    let css = ".bar { app-region: drag } .btn { -webkit-app-region: no-drag }";
    let s = styles(css, "bar", "btn", None, WIDE);
    assert_eq!(s[&2].app_region, Some(AppRegion::Drag));
    assert_eq!(s[&3].app_region, Some(AppRegion::NoDrag));
    let s = styles(css, "bar", "", None, WIDE);
    assert_eq!(s[&3].app_region, None);
}

#[test]
fn text_decoration_parts_refine_the_line() {
    let css = ".c { text-decoration: underline wavy red 2px }";
    let c = inner(css, "c");
    let u = c.base.text.as_ref().and_then(|t| t.underline).unwrap();
    assert!(u.wavy);
    assert_eq!(u.thickness, px(2.0));
    assert_eq!(u.color, Some(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into()));
}

#[test]
fn numeric_variants_and_feature_settings_become_font_features() {
    // Tailwind v4's `tabular-nums`, then a setting that overrides one of its features.
    let css = ".c { --tw-numeric-spacing: tabular-nums; font-variant-numeric: var(--tw-ordinal,) var(--tw-numeric-spacing,); font-feature-settings: \"tnum\" 0, \"ss01\" }";
    let c = inner(css, "c");
    let f = c.base.text.as_ref().and_then(|t| t.font_features.clone()).unwrap();
    assert_eq!(f.tag_value_list(), [("tnum".to_owned(), 0), ("ss01".to_owned(), 1)]);
}

#[test]
fn white_space_inherits() {
    use super::props::Ws;
    let s = styles(".o { white-space: pre-line }", "o", "", None, WIDE);
    assert_eq!(s[&3].ws, Ws::Lines);
    let s = styles(".o { white-space: pre-wrap } .c { white-space: normal }", "o", "c", None, WIDE);
    assert_eq!((s[&2].ws, s[&3].ws), (Ws::Preserve, Ws::Collapse));
}

#[test]
fn object_fit_and_background_url_place_images() {
    use gpui::ObjectFit;
    let c = inner(".c { object-fit: cover; object-position: right 25% }", "c");
    assert_eq!((c.image.fit, c.image.at), (ObjectFit::Cover, (1.0, 0.25)));
    let c = inner("", "c");
    assert_eq!((c.image.fit, c.image.at), (ObjectFit::Fill, (0.5, 0.5)), "CSS's initial values");
    let c = inner(".c { background: red url(/images/a.png) center / contain no-repeat }", "c");
    let (url, at) = c.bg_image.unwrap();
    assert_eq!((url.as_str(), at.fit, at.at), ("/images/a.png", ObjectFit::Contain, (0.5, 0.5)));
    assert!(c.base.background.is_some(), "the color is still drawn under it");
    let c = inner(".c { background-image: url(a.png); background-image: linear-gradient(red, blue) }", "c");
    assert!(c.bg_image.is_none(), "a later background-image replaces the url");
}

#[test]
fn gradients_one_fill_cannot_draw_become_layers() {
    use super::props::{BgShape, Lp};
    let c = inner(".c { background: linear-gradient(90deg, red, blue) }", "c");
    assert!(c.bg_layers.is_empty() && c.base.background.is_some(), "a plain gradient is the Fill");
    let c = inner(".c { background: radial-gradient(blue 2px, transparent 3px) 0 0 / 12px 12px, white }", "c");
    let [l] = &c.bg_layers[..] else { panic!("{:?}", c.bg_layers) };
    assert_eq!((l.size, l.repeat), ([Some(Lp::Px(12.0)), Some(Lp::Px(12.0))], [true, true]));
    assert_eq!(l.stops[0].1, Some(Lp::Px(2.0)));
    assert!(c.base.background.is_some(), "the color stays the Fill under the layer");
    let c = inner(".c { background: linear-gradient(white, transparent), conic-gradient(red, blue) }", "c");
    assert_eq!(c.bg_layers.len(), 2);
    assert!(matches!(c.bg_layers[1].shape, BgShape::Conic { .. }));
    let c = inner(".c { background: repeating-linear-gradient(45deg, #000 0 4px, #fff 4px 8px) }", "c");
    assert!(c.bg_layers[0].repeating);
}

#[test]
fn table_properties_are_kept() {
    use super::props::VAlign;
    let c = inner(".c { border-collapse: collapse; table-layout: fixed; vertical-align: bottom }", "c");
    assert_eq!((c.table.collapse, c.table.fixed, c.table.valign), (Some(true), true, Some(VAlign::Bottom)));
    let c = inner(".c { border-spacing: 6px 2px }", "c");
    assert_eq!(c.table.spacing, Some((6.0, 2.0)));
}

#[test]
fn text_shadow_keeps_its_first_shadow() {
    let c = inner(".c { text-shadow: 2px 3px 0 #ff0000, 1px 1px blue }", "c");
    let (color, x, y) = c.text_shadow.flatten().unwrap();
    assert_eq!((x, y, color.to_rgb()), (2.0, 3.0, gpui::rgb(0xff0000).into()));
    assert_eq!(inner(".c { text-shadow: none }", "c").text_shadow, Some(None));
}

#[test]
fn border_sides_of_different_colors_are_split() {
    let c = inner(".c { border-style: solid; border-width: 5px 5px 0 5px; border-color: red transparent transparent transparent }", "c");
    let sides = c.border_sides.expect("a triangle's sides differ");
    assert_eq!(sides[0], gpui::red());
    assert!(sides[1].is_transparent() && sides[2].is_transparent());
    assert!(c.base.border_color.is_some_and(|c| c.is_transparent()), "the box's own border is clear");
    let c = inner(".c { border-bottom: 1px solid red }", "c");
    assert!(c.border_sides.is_none(), "one side, one color");
    let c = inner(".c { border: 2px solid; border-color: red blue; border-radius: 4px }", "c");
    assert!(c.border_sides.is_none(), "rounded boxes keep one color");
}

#[test]
fn order_is_kept_per_item() {
    assert_eq!(inner(".c { order: -1 }", "c").order, -1);
    assert_eq!(inner(".c { order: 9999 }", "c").order, 9999);
}

#[test]
fn grid_auto_flow_maps_to_taffy_flows() {
    use gpui::GridAutoFlow;
    let flow = |css: &str| inner(css, "c").base.grid_auto_flow;
    assert_eq!(flow(".c { grid-auto-flow: column }"), Some(GridAutoFlow::Column));
    assert_eq!(flow(".c { grid-auto-flow: dense }"), Some(GridAutoFlow::RowDense));
    assert_eq!(flow(".c { grid-auto-flow: column dense }"), Some(GridAutoFlow::ColumnDense));
}

#[test]
fn outline_offset_leaves_a_gap_in_the_backdrop_color() {
    let c = inner(".c { outline: 2px solid red; outline-offset: 3px }", "c");
    let spreads: Vec<f32> = c.base.box_shadow.iter().flatten().map(|s| f32::from(s.spread_radius)).collect();
    assert_eq!(spreads, [5.0, 3.0], "the ring, then the gap painted over it");
    let gap = c.base.box_shadow.unwrap()[1].color;
    assert_eq!(gap, Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }.into(), "the white page behind");
}

#[test]
fn word_breaking_and_letter_spacing_reach_the_text_style() {
    use gpui::WordBreak;
    let text = |css: &str| inner(css, "c").base.text.unwrap();
    assert_eq!(text(".c { overflow-wrap: break-word }").word_break, Some(WordBreak::BreakWord));
    assert_eq!(text(".c { overflow-wrap: anywhere }").word_break, Some(WordBreak::Anywhere));
    assert_eq!(text(".c { word-break: break-all }").word_break, Some(WordBreak::Anywhere));
    // Tailwind's `tracking-wide` at `text-sm`: em resolves against the element's own font size.
    let t = text(".c { font-size: 14px; letter-spacing: 0.025em }");
    assert_eq!(t.letter_spacing, Some(px(0.35)));
}

#[test]
fn gradient_stop_positions_are_filled_in_as_css_does() {
    use super::props::fill_positions;
    let filled = |mut at: Vec<Option<f32>>| {
        fill_positions(&mut at);
        at.into_iter().map(Option::unwrap).collect::<Vec<_>>()
    };
    assert_eq!(filled(vec![None, None, None]), [0.0, 0.5, 1.0]);
    assert_eq!(filled(vec![None, Some(0.2), None, None, Some(0.8)]), [0.0, 0.2, 0.4, 0.6, 0.8]);
    assert_eq!(filled(vec![Some(0.5), Some(0.3), None]), [0.5, 0.5, 1.0], "never backwards");
}

#[test]
fn three_stop_and_radial_gradients_are_drawn() {
    let c = inner(".c { background-image: linear-gradient(to right, red, lime, blue) }", "c");
    let Some(gpui::Fill::Color(bg)) = c.base.background else { panic!("no gradient") };
    let [from, to] = bg.gradient_stops().unwrap();
    assert_eq!((from.percentage, to.percentage), (0.0, 1.0));
    let c = inner(".c { background-image: radial-gradient(circle, red, blue) }", "c");
    let Some(gpui::Fill::Color(bg)) = c.base.background else { panic!("no gradient") };
    assert!(bg.gradient_stops().is_some());
}

#[test]
fn a_gradient_hint_expands_to_stops_with_the_midpoint_at_the_hint() {
    use super::props::{Lp, RawGradientItem, expand_hints};
    let red: Hsla = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into();
    let blue: Hsla = Rgba { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }.into();
    let stops = expand_hints(vec![
        RawGradientItem::Color(red, None),
        RawGradientItem::Hint(Some(Lp::Fraction(0.25))),
        RawGradientItem::Color(blue, None),
    ]);
    // Three sampled stops to the hint, three past it, plus the two written stops.
    assert_eq!(stops.len(), 7);
    assert_eq!(stops[0], (red, Some(Lp::Fraction(0.0))));
    assert_eq!(stops[6], (blue, Some(Lp::Fraction(1.0))));
    let at = |want: f32| {
        stops
            .iter()
            .find(|s| matches!(s.1, Some(Lp::Fraction(f)) if (f - want).abs() < 1e-6))
            .map(|s| Rgba::from(s.0))
    };
    let mid = at(0.25).expect("a stop at the hint");
    assert!((mid.r - 0.5).abs() < 1e-4 && (mid.g).abs() < 1e-4 && (mid.b - 0.5).abs() < 1e-4 && (mid.a - 1.0).abs() < 1e-4, "{mid:?}");
    // The curve reaches the midpoint early: by the hint the mix is half, before it less.
    assert!(at(0.25 / 3.0).unwrap().r > 0.5, "still reddish early");
    let mut last = f32::MIN;
    for s in &stops {
        let Some(Lp::Fraction(f)) = s.1 else { panic!("fraction stop") };
        assert!(f >= last, "stops stay in order");
        last = f;
    }
}

#[test]
fn a_px_stop_elsewhere_does_not_drop_a_percent_hint() {
    use super::props::{Lp, RawGradientItem, expand_hints};
    let red: Hsla = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into();
    let blue: Hsla = Rgba { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }.into();
    let lime: Hsla = Rgba { r: 0.0, g: 1.0, b: 0.0, a: 1.0 }.into();
    // The hint sits between two percent stops; the px stops after them must not drop it.
    // (Off the segment's midpoint, where the curve needs no sampled stops.)
    let stops = expand_hints(vec![
        RawGradientItem::Color(red, Some(Lp::Fraction(0.0))),
        RawGradientItem::Hint(Some(Lp::Fraction(0.125))),
        RawGradientItem::Color(blue, Some(Lp::Fraction(0.5))),
        RawGradientItem::Color(lime, Some(Lp::Px(100.0))),
        RawGradientItem::Color(red, Some(Lp::Px(200.0))),
    ]);
    // Five stops sampled into the hinted segment, plus the written stops around it.
    assert_eq!(stops.len(), 4 + 5, "{stops:?}");
    assert!(
        stops.iter().any(|s| s.1 == Some(Lp::Fraction(0.125))),
        "the midpoint lands at the hint: {stops:?}"
    );
    assert_eq!(stops[7].1, Some(Lp::Px(100.0)), "px stops keep their unit");
    assert_eq!(stops[8].1, Some(Lp::Px(200.0)));
    // And the mirror: a px hint between px stops survives a percent stop elsewhere.
    let stops = expand_hints(vec![
        RawGradientItem::Color(red, Some(Lp::Fraction(0.0))),
        RawGradientItem::Color(blue, Some(Lp::Px(0.0))),
        RawGradientItem::Hint(Some(Lp::Px(25.0))),
        RawGradientItem::Color(lime, Some(Lp::Px(100.0))),
    ]);
    assert_eq!(stops.len(), 3 + 5, "{stops:?}");
    assert!(stops.iter().any(|s| s.1 == Some(Lp::Px(25.0))), "the midpoint lands at the hint: {stops:?}");
}

#[test]
fn a_hint_between_stops_of_different_units_is_dropped() {
    use super::props::{Lp, RawGradientItem, expand_hints};
    let red: Hsla = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into();
    let blue: Hsla = Rgba { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }.into();
    // The hint's midpoint needs the line's length to place between a percent and a px stop.
    let stops = expand_hints(vec![
        RawGradientItem::Color(red, Some(Lp::Fraction(0.0))),
        RawGradientItem::Hint(Some(Lp::Fraction(0.25))),
        RawGradientItem::Color(blue, Some(Lp::Px(100.0))),
    ]);
    assert_eq!(stops, vec![(red, Some(Lp::Fraction(0.0))), (blue, Some(Lp::Px(100.0)))]);
}

#[test]
fn hinted_and_ten_stop_gradients_are_drawn() {
    use super::props::Lp;
    // Layers a `Fill` cannot draw (`conic`, repeating) keep theirs in `bg_layers`, expanded.
    let midpoint_at_hint = |c: &Computed| {
        c.bg_layers.first().is_some_and(|l| {
            l.stops.iter().any(|(color, at)| {
                *at == Some(Lp::Fraction(0.25)) && (Rgba::from(*color).r - 0.5).abs() < 0.01
            })
        })
    };
    let c = inner(".c { background-image: conic-gradient(red, 25%, blue) }", "c");
    assert!(midpoint_at_hint(&c), "conic hint: {:?}", c.bg_layers.first().map(|l| &l.stops));
    let c = inner(".c { background-image: repeating-linear-gradient(red, 25%, blue) }", "c");
    assert!(midpoint_at_hint(&c), "repeating hint: {:?}", c.bg_layers.first().map(|l| &l.stops));
    // A plain hinted linear gradient is one `Fill` (its expanded stops fit the sixteen).
    let c = inner(".c { background-image: linear-gradient(red, 25%, blue) }", "c");
    assert!(c.bg_layers.is_empty());
    let Some(gpui::Fill::Color(bg)) = c.base.background else { panic!("no gradient") };
    let [from, to] = bg.gradient_stops().unwrap();
    assert_eq!((from.percentage, to.percentage), (0.0, 1.0));
    // Ten stops are one `Fill` too, where eight was the limit.
    let c = inner(
        ".c { background-image: linear-gradient(90deg, red, orange, yellow, green, blue, purple, pink, brown, cyan, magenta) }",
        "c",
    );
    assert!(c.bg_layers.is_empty());
    assert!(matches!(c.base.background, Some(gpui::Fill::Color(_))));
}

#[test]
fn a_single_fill_gradient_composites_over_the_elements_own_background_color() {
    // Ten semi-transparent blue stops over the element's red: flattened over the red (what
    // `background-image` paints over), not over the parent backdrop (white here).
    let gradient = "linear-gradient(90deg, rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5), rgba(0,0,255,.5))";
    for css in [
        format!(".c {{ background-color: red; background-image: {gradient} }}"),
        format!(".c {{ background-image: {gradient}; background-color: red }}"),
    ] {
        let c = inner(&css, "c");
        assert!(c.bg_layers.is_empty(), "one Fill: {css}");
        let Some(gpui::Fill::Color(bg)) = c.base.background else { panic!("no gradient: {css}") };
        let stops = bg.gradient_stop_list().expect("gradient stops");
        assert_eq!(stops.len(), 10, "{css}");
        assert!(
            stops.iter().all(|s| close(Some(s.color), Rgba { r: 0.5, g: 0.0, b: 0.5, a: 1.0 }.into())),
            "half-transparent blue over red, in both declaration orders: {stops:?}"
        );
    }
}

#[test]
fn more_than_sixteen_gradient_stops_resample_keeping_ends_and_hard_stops() {
    use gpui::{LinearColorStop, linear_color_stop, linear_gradient_stops};
    // The struct sizes the WGSL and Metal `Background`s must match (see color.rs in gpui).
    assert_eq!(std::mem::size_of::<LinearColorStop>(), 20);
    assert_eq!(std::mem::size_of::<gpui::Background>(), 356);
    let gray = |i: u32| {
        let v = i * 255 / 18;
        linear_color_stop(
            Rgba { r: v as f32 / 255.0, g: v as f32 / 255.0, b: v as f32 / 255.0, a: 1.0 },
            i as f32 / 18.0,
        )
    };
    let (red, blue) = (linear_color_stop(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }, 0.5), linear_color_stop(Rgba { r: 0.0, g: 0.0, b: 1.0, a: 1.0 }, 0.5));
    let mut stops: Vec<_> = (0..=18).map(gray).collect();
    stops.insert(10, blue);
    stops.insert(10, red);
    // Ten stops are kept exactly; twenty-one are resampled to sixteen.
    assert_eq!(linear_gradient_stops(90.0, &stops[..10]).gradient_stop_list(), Some(&stops[..10]));
    let background = linear_gradient_stops(90.0, &stops);
    let kept = background.gradient_stop_list().unwrap();
    assert_eq!(kept.len(), gpui::MAX_GRADIENT_STOPS);
    assert_eq!(kept[0], stops[0]);
    assert_eq!(kept[kept.len() - 1], stops[stops.len() - 1]);
    assert!(kept.contains(&red) && kept.contains(&blue), "hard stop survives: {kept:?}");
}

#[test]
fn filters_compose_into_one_color_matrix() {
    use super::props::compose;
    let f = |css: &str| inner(css, "c").base.filter.unwrap();
    // Tailwind v4's `grayscale`, through its list of `var()`s.
    let g = f(".c { --tw-grayscale: grayscale(100%); filter: var(--tw-blur,) var(--tw-grayscale,) }");
    assert!((g.matrix[0][0] - 0.2126).abs() < 1e-6 && (g.matrix[1][0] - 0.2126).abs() < 1e-6);
    let b = f(".c { filter: blur(4px) brightness(0.5) }");
    assert_eq!((b.blur, b.matrix[0][0], b.matrix[3][3]), (px(4.0), 0.5, 1.0));
    assert_eq!(f(".c { filter: blur(0) }"), gpui::Filter::IDENTITY, "kept, so it can override");
    // Applied in order: invert(1) then brightness(0.5) maps black to half gray.
    let i = f(".c { filter: invert(1) brightness(0.5) }");
    assert_eq!((i.matrix[0][0], i.matrix[0][4]), (-0.5, 0.5));
    assert_eq!(compose(&gpui::Filter::IDENTITY.matrix, &i.matrix), i.matrix);
}

/// Base UI's progress indicator sets `height: inherit` over `h-full`; it fills its track.
#[test]
fn inherited_height_fills_the_parent() {
    let s = styles(".i { height: 0 }", "", "i", Some("height: inherit"), WIDE);
    assert_eq!(s[&3].base.size.height, Some(gpui::relative(1.).into()));
}

/// Tailwind's `supports-backdrop-filter:` variant asks with a `var()`, valid for a known property.
#[test]
fn supports_a_var_value_of_a_known_property() {
    let css = "@supports (backdrop-filter: var(--tw)) { .i { opacity: .5 } }
               @supports (not-a-property: var(--tw)) { .i { opacity: .25 } }";
    assert_eq!(inner(css, "i").base.opacity, Some(0.5));
}

/// The 404 page's `bg-clip-text text-transparent` gradient: the text shows, the box doesn't.
/// Opaque linear stops become a per-glyph text gradient; translucent ones (flattened opaque
/// here) too, while a background that is no linear gradient still falls to its middle color.
#[test]
fn text_clipped_to_a_linear_gradient_tints_per_glyph() {
    let c = inner(
        ".i { background-image: linear-gradient(90deg, red, blue); background-clip: text; color: transparent }",
        "i",
    );
    assert!(c.base.background.is_none());
    let g = c.base.text.as_ref().and_then(|t| t.text_gradient.clone()).expect("text gradient");
    assert_eq!(g.start, (0.0, 0.49999997));
    assert_eq!(g.end, (1.0, 0.5));
    assert_eq!(g.stops.len(), 2);
    assert_eq!(Some(g.stops[0].1), rgb(1.0, 0.0, 0.0));
    assert_eq!(Some(g.stops[1].1), rgb(0.0, 0.0, 1.0));

    // White over transparent flattens opaque: the gradient still applies, both stops white.
    let c = inner(
        ".i { background-image: linear-gradient(to bottom, white, transparent); background-clip: text; color: transparent }",
        "i",
    );
    assert!(c.base.background.is_none());
    let g = c.base.text.as_ref().and_then(|t| t.text_gradient.clone()).expect("text gradient");
    assert!(g.stops.iter().all(|(_, c)| Some(*c) == rgb(1.0, 1.0, 1.0)));

    // No linear gradient behind the text: the middle color shortcut, as before.
    let c = inner(
        ".i { background: green; background-clip: text; color: transparent }",
        "i",
    );
    assert!(c.base.background.is_none());
    assert!(c.base.text.as_ref().and_then(|t| t.text_gradient.clone()).is_none());
    assert_eq!(text_color(&c), rgb(0.0, 0.5019608, 0.0));
}

/// `:has()` away from the subject compound: on an ancestor (shadcn's `has-[>x]:[&>input]:pt-3`),
/// inside `:is()` (Tailwind's `group-has-*`), and under `:not()` (the last of a button group).
#[test]
fn has_matches_on_ancestors_and_inside_other_pseudo_classes() {
    let inner_color = |css: &str| text_color(&styles(css, "p", "c", None, WIDE)[&3]);
    let red = rgb(1.0, 0.0, 0.0);
    assert_eq!(inner_color(".p:has(> .c) > .c { color: red }"), red);
    assert_eq!(inner_color(".p:has(> .nope) > .c { color: red }"), None);
    assert_eq!(inner_color(".c:is(:where(.p):has(.c) *) { color: red }"), red);
    assert_eq!(inner_color(".c:is(:where(.p):has(.nope) *) { color: red }"), None);
    assert_eq!(inner_color(".p > .c:not(:has(~ *)) { color: red }"), red, "no later sibling");
    assert_eq!(inner_color(".p > .c:not(:has(*)) { color: red }"), red, "no children");
}

#[test]
fn min_max_and_clamp_mix_percentages_and_lengths() {
    let width = |decl: &str| match inner(&format!(".w {{ width: {decl} }}"), "w").base.size.width {
        Some(Length::Definite(DefiniteLength::Expr(e))) => e,
        other => panic!("{decl}: {other:?}"),
    };
    let min = width("min(100%, 200px)");
    assert_eq!((min.eval(300.0), min.eval(100.0)), (200.0, 100.0));
    let clamp = width("clamp(10px, 50%, 200px)");
    assert_eq!((clamp.eval(10.0), clamp.eval(100.0), clamp.eval(1000.0)), (10.0, 50.0, 200.0));
    // Sums and factors distribute over them; a negative factor turns min into max.
    let sum = width("calc(min(100%, 200px) - 2rem)");
    assert_eq!((sum.eval(1000.0), sum.eval(100.0)), (168.0, 68.0));
    let grid = inner(".g { grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr)) }", "g");
    assert!(format!("{:?}", grid.base.grid_template_columns).contains("MinMax(Calc(calc["), "{:?}", grid.base.grid_template_columns);
    let neg = width("calc(100% - 2 * max(10%, 20px))");
    assert_eq!((neg.eval(100.0), neg.eval(1000.0)), (60.0, 800.0));
}

#[test]
fn form_fields_match_required_and_read_only() {
    let css = "input:required { margin-top: 1px } input:optional { margin-top: 2px } input:read-only { margin-left: 3px } input:read-write { margin-left: 4px }";
    let sheet = Stylesheet::parse(css).unwrap();
    let mut tree = Tree::default();
    for (id, attrs) in [(2, vec![("required", "true")]), (3, vec![("readonly", "true")])] {
        let attrs = attrs.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        tree.apply(Op::El(id, "input".into(), Props { attrs, ..Default::default() }));
        tree.apply(Op::Append(BODY, id));
    }
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    let m = |id: u64| {
        let s = &out[&id].base.margin;
        (s.top, s.left)
    };
    let l = |p: f32| Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(p)))));
    assert_eq!(m(2), (l(1.0), l(4.0)));
    assert_eq!(m(3), (l(2.0), l(3.0)));
}

#[test]
fn editable_content_is_read_write() {
    let sheet = Stylesheet::parse("p:read-write { margin-left: 4px } p:read-only { margin-left: 3px }").unwrap();
    let mut tree = Tree::default();
    let editable = |v: &str| Props { attrs: [("contenteditable".to_string(), v.to_string())].into(), ..Default::default() };
    // <div contenteditable><p/><span contenteditable=false><p/></span></div><p/>
    tree.apply(Op::El(2, "div".into(), editable("true")));
    tree.apply(Op::El(3, "p".into(), Props::default()));
    tree.apply(Op::El(4, "span".into(), editable("false")));
    tree.apply(Op::El(5, "p".into(), Props::default()));
    tree.apply(Op::El(6, "p".into(), Props::default()));
    for (parent, child) in [(BODY, 2), (2, 3), (2, 4), (4, 5), (BODY, 6)] {
        tree.apply(Op::Append(parent, child));
    }
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    let l = |p: f32| Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(p)))));
    let left = |id: u64| out[&id].base.margin.left;
    assert_eq!([left(3), left(5), left(6)], [l(4.0), l(3.0), l(3.0)]);
}

#[test]
fn display_gives_table_roles() {
    use super::props::TableRole;
    let role = |d: &str| inner(&format!(".t {{ display: {d} }}"), "t").table.role;
    assert_eq!(
        ["table", "inline-table", "table-row-group", "table-row", "table-cell", "block"].map(role),
        [Some(TableRole::Table), Some(TableRole::Table), Some(TableRole::RowGroup), Some(TableRole::Row), Some(TableRole::Cell), None]
    );
}

#[test]
fn modal_dialogs_stay_fixed_when_an_author_class_positions_them() {
    let mut tree = Tree::default();
    let attrs = [("open".to_owned(), String::new())].into();
    tree.apply(Op::El(
        2,
        "dialog".into(),
        Props {
            class: "tooltip-host".into(),
            modal: true,
            attrs,
            ..Default::default()
        },
    ));
    tree.apply(Op::Append(BODY, 2));
    let sheet = Stylesheet::parse(".tooltip-host { position: relative }").unwrap();
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    assert!(out[&2].fixed);
    assert_eq!(out[&2].base.position, Some(gpui::Position::Absolute));
}

#[test]
fn modal_dialogs_match_modal_and_carry_their_backdrop() {
    let mut tree = Tree::default();
    let dialog = |id, modal| {
        let attrs = [("open".to_owned(), String::new())].into();
        Op::El(id, "dialog".into(), Props { modal, attrs, ..Default::default() })
    };
    for op in [dialog(2, true), dialog(3, false), Op::Append(BODY, 2), Op::Append(BODY, 3)] {
        tree.apply(op);
    }
    let css = "dialog:modal { z-index: 5 } dialog:open { order: 2 } dialog::backdrop { background: blue }";
    let sheet = Stylesheet::parse(css).unwrap();
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    assert_eq!((out[&2].z_index, out[&3].z_index), (Some(5), None));
    assert_eq!((out[&2].order, out[&3].order), (2, 2));
    let backdrop = out[&2].backdrop_box.as_ref().expect("::backdrop");
    assert_eq!(fill_color(&backdrop.base.background), rgb(0.0, 0.0, 1.0));
}

#[test]
fn font_face_extracts_family_src_weight_and_style() {
    let sheet = Stylesheet::parse(
        r#"@font-face { font-family: "My Font"; src: url(fonts/my.woff2) format("woff2"); font-weight: 700; font-style: italic }"#,
    )
    .unwrap();
    assert_eq!(sheet.fonts.len(), 1);
    let face = &sheet.fonts[0];
    assert_eq!(face.family, "My Font");
    assert_eq!(face.srcs, ["fonts/my.woff2"]);
    assert_eq!(face.weight, Some(700.0));
    assert_eq!(face.style, Some(gpui::FontStyle::Italic));
}

#[test]
fn font_face_keeps_every_weight_and_skips_faces_without_a_loadable_url() {
    let sheet = Stylesheet::parse(
        r#"
        @font-face { font-family: InterX; src: url(inter-400.woff2) format("woff2"); font-weight: 400 }
        @font-face { font-family: InterX; src: url(inter-700.woff2) format("woff2"); font-weight: bold }
        @font-face { font-family: Ranged; src: url(ranged.ttf); font-weight: 100 900 }
        @font-face { font-family: NoSrc; font-weight: 400 }
        @font-face { font-family: LocalOnly; src: local("Inter") }
        @font-face { font-family: EotFirst; src: url(a.eot) format("embedded-opentype"), url(a.woff2) format("woff2") }
        "#,
    )
    .unwrap();
    let faces: Vec<(&str, Vec<String>, Option<f32>)> = sheet
        .fonts
        .iter()
        .map(|f| (f.family.as_str(), f.srcs.clone(), f.weight))
        .collect();
    assert_eq!(
        faces,
        [
            ("InterX", vec!["inter-400.woff2".to_string()], Some(400.0)),
            ("InterX", vec!["inter-700.woff2".to_string()], Some(700.0)),
            (
                "Ranged",
                vec!["ranged.ttf".to_string()],
                Some(100.0)
            ),
            ("EotFirst", vec!["a.woff2".to_string()], None),
        ]
    );
}

#[test]
fn font_face_keeps_src_fallbacks_in_order() {
    let sheet = Stylesheet::parse(
        r#"@font-face { font-family: F; src: local("F"), url(f.eot) format("embedded-opentype"), url(f.woff2) format("woff2"), url(f.woff) format("woff"), url(f.ttf) format("truetype") }"#,
    )
    .unwrap();
    assert_eq!(
        sheet.fonts[0].srcs,
        ["f.woff2", "f.woff", "f.ttf"],
        "local/eot skipped, the rest kept in order for fallback at load time"
    );
}

#[test]
fn font_face_in_media_registers_only_when_the_window_matches() {
    let sheet = Stylesheet::parse(
        r#"
        @media print { @font-face { font-family: Printed; src: url(printed.ttf) } }
        @media (min-width: 600px) { @font-face { font-family: Wide; src: url(wide.ttf) } }
        @font-face { font-family: Always; src: url(always.ttf) }
        "#,
    )
    .unwrap();
    assert_eq!(sheet.fonts.len(), 3);
    let matches = |family: &str, env: &Env| {
        let face = sheet.fonts.iter().find(|f| f.family == family).unwrap();
        media_matches(&face.media, env)
    };
    assert!(!matches("Printed", &WIDE), "print never matches the screen env");
    assert!(matches("Wide", &WIDE));
    assert!(
        !matches(
            "Wide",
            &Env {
                width: 500.0,
                ..WIDE
            }
        )
    );
    assert!(matches("Always", &WIDE));
}

#[test]
fn font_face_survives_injection_without_duplicating() {
    let css = r#"@font-face { font-family: Injected; src: url(injected.woff2) format("woff2") }"#;
    let app = Stylesheet::parse(css).unwrap();
    // Re-parsing the same text (injected sheets restyle from the app sheet) names the face once.
    assert_eq!(app.with_injected(css).unwrap().fonts.len(), 1);
    let more = app
        .with_injected(r#"@font-face { font-family: Other; src: url(other.ttf) }"#)
        .unwrap();
    assert_eq!(more.fonts.len(), 2);
    assert_eq!(more.fonts[1].family, "Other");
}

#[test]
fn webkit_scrollbar_styles_are_read_per_part() {
    let css = r#"
        .scroller::-webkit-scrollbar { width: 8px; height: 12px }
        .scroller::-webkit-scrollbar-thumb { background: #f00; border-radius: 4px }
        .scroller::-webkit-scrollbar-track { background-color: rgb(0, 255, 0) }
    "#;
    let c = inner(css, "scroller");
    let ws = c.webkit_scrollbar.as_deref().expect("webkit_scrollbar");
    assert_eq!(ws.width, Some(8.0));
    assert_eq!(ws.height, Some(12.0));
    assert_eq!(ws.thumb_radius, Some(4.0));
    let red: Rgba = ws.thumb.expect("thumb color").into();
    assert!(red.r > 0.9 && red.g < 0.1 && red.b < 0.1, "red thumb, got {red:?}");
    let green: Rgba = ws.track.expect("track color").into();
    assert!(green.g > 0.9 && green.r < 0.1 && green.b < 0.1, "green track, got {green:?}");
}

#[test]
fn webkit_scrollbar_is_per_element_and_absent_without_rules() {
    let css = r#".a::-webkit-scrollbar { width: 4px }"#;
    let a = inner(css, "a");
    assert_eq!(a.webkit_scrollbar.as_deref().unwrap().width, Some(4.0));
    assert_eq!(a.webkit_scrollbar.as_deref().unwrap().thumb, None);
    // No rule matched: no overrides at all.
    let none = inner(css, "b");
    assert!(none.webkit_scrollbar.is_none());
}



