mod cascade;
mod layout;
mod motion;
mod paint;
mod tailwind;
mod typography;

use std::collections::HashMap;

use gpui::StyleRefinement;
use gpui::{
    AbsoluteLength, CursorStyle, DefiniteLength, Display, Hsla, Length, Rgba, TextOverflow, px,
};

use crate::protocol::{Op, Props};
use crate::transition::Look;
use crate::tree::{BODY, IdMap, Tree};

use super::cascade::{Changes, Computed, StyleCache, compute, restyle};
use super::props::{AppRegion, Disp, Float, Paint, ScrollbarWidth};
use super::{Env, Stylesheet, media_matches};

const WIDE: Env = Env {
    width: 1024.0,
    height: 768.0,
    dark: false,
    scale: 1.0,
};

#[test]
fn resolution_queries_use_the_window_scale_in_each_supported_unit() {
    let env = Env { scale: 1.5, ..WIDE };
    for query in [
        "(resolution: 1.5dppx)",
        "(min-resolution: 144dpi)",
        "(max-resolution: 60dpcm)",
        "(1dppx < resolution <= 1.5dppx)",
    ] {
        assert!(super::inspect_media(query, &env).1, "{query}");
    }
    assert!(!super::inspect_media("(resolution > 144dpi)", &env).1);
}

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

/// Real Tailwind v4 output: `tailwindcss -i examples/shadcn-demo/src/app.css -o tests/fixtures/tailwind.css`.
const TAILWIND: &str = include_str!("../../../tests/fixtures/tailwind.css");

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

fn white_hsla() -> Hsla {
    Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    }
    .into()
}
