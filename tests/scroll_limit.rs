//! Guards the vendored gpui scroll-limit fix (elements/div.rs): the content size is
//! measured from the content-box origin with Taffy-resolved padding/border widths,
//! and the scroll limit must add exactly those widths back and subtract the padding
//! box, not re-resolve percentage padding against the element's own size and not
//! subtract the borders. Each case draws a real scroll container in a 1000px-wide
//! parent and reads the limit gpui stored on its `ScrollHandle` during prepaint.

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, TestAppContext, Window, div, point, px, relative, size,
};

#[derive(Clone, Copy)]
struct Panel {
    /// Border-box size of the scroll container.
    bounds: (f32, f32),
    /// Padding on every side: absolute px, or a fraction when `percent`.
    padding: f32,
    percent: bool,
    border: f32,
    /// Size of the single in-flow child.
    child: (f32, f32),
}

struct View {
    handle: ScrollHandle,
    panel: Panel,
    /// The panel's Taffy-resolved padding/border widths (top/right/bottom/left),
    /// recorded by a 0x0 canvas at the padding-box corner, as in the host.
    edges: Rc<RefCell<Option<([f32; 4], [f32; 4])>>>,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let edges = self.edges.clone();
        let panel: Div = div()
            .w(px(self.panel.bounds.0))
            .h(px(self.panel.bounds.1))
            .child(
                div()
                    .w(px(self.panel.child.0))
                    .h(px(self.panel.child.1))
                    .flex_none(),
            )
            .child(
                gpui::canvas(
                    move |_, layout, window, _| {
                        *edges.borrow_mut() = window.layout_parent_edges(layout);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_0(),
            )
            .into();
        let mut panel = panel
            .id("panel")
            .track_scroll(&self.handle)
            .overflow_scroll()
            .border(px(self.panel.border))
            .border_color(gpui::black());
        if self.panel.percent {
            panel = panel.p(relative(self.panel.padding));
        } else {
            panel = panel.p(px(self.panel.padding));
        }
        div().w(px(1000.)).h(px(800.)).child(panel)
    }
}

type Edges = ([f32; 4], [f32; 4]);

/// Draws the panel once and returns its handle, the scroll limit gpui stored for
/// it, and the resolved edges the measurement used.
fn scroll_limit(
    cx: &mut TestAppContext,
    panel: Panel,
) -> (ScrollHandle, gpui::Size<gpui::Pixels>, Edges) {
    let cx = cx.add_empty_window();
    let handle = ScrollHandle::new();
    let edges: Rc<RefCell<Option<Edges>>> = Rc::default();
    cx.draw(point(px(0.), px(0.)), size(px(1200.), px(900.)), |_, cx| {
        cx.new(|_| View {
            handle: handle.clone(),
            panel,
            edges: edges.clone(),
        })
    });
    let max = handle.max_offset();
    let edges = edges
        .borrow()
        .expect("the probe canvas recorded the panel edges");
    (handle, max, edges)
}

#[gpui::test]
fn scroll_limit_without_padding_or_border_is_plain_overflow(cx: &mut TestAppContext) {
    // The common case, bit-identical to the previous formula: 500x1000 of content
    // in a 400x300 box scrolls by the plain overflow.
    let (_, max, _) = scroll_limit(
        cx,
        Panel {
            bounds: (400., 300.),
            padding: 0.,
            percent: false,
            border: 0.,
            child: (500., 1000.),
        },
    );
    assert_eq!(max, size(px(100.), px(700.)));
}

#[gpui::test]
fn scroll_limit_with_absolute_padding_is_unchanged(cx: &mut TestAppContext) {
    // 10px padding (content box 200x100 in a 220x120 box): absolute padding
    // re-resolved identically before, so the limit is the previous one.
    let (_, max, _) = scroll_limit(
        cx,
        Panel {
            bounds: (220., 120.),
            padding: 10.,
            percent: false,
            border: 0.,
            child: (1000., 1000.),
        },
    );
    assert_eq!(max, size(px(800.), px(900.)));
}

#[gpui::test]
fn scroll_limit_reaches_the_end_with_percent_padding_and_borders(cx: &mut TestAppContext) {
    // padding 10% in a 400x300 panel inside a 1000px-wide parent, with 4px
    // borders and a 500x1000 child. The horizontal padding resolves against the
    // containing block (100px a side, not the panel's own 400px width), and at
    // the maximum offset the child's end must sit exactly the trailing padding
    // inside the padding box — reachable, with the bottom/right padding showing
    // below/right of it, as in CSS. Re-resolving the percentage against the
    // panel's own size and subtracting the borders left the end short: by the
    // padding-basis difference plus the border widths on each axis.
    let panel = Panel {
        bounds: (400., 300.),
        padding: 0.1,
        percent: true,
        border: 4.,
        child: (500., 1000.),
    };
    let (handle, max, (padding, border)) = scroll_limit(cx, panel);
    assert_eq!(
        padding[3], 100.0,
        "left padding is 10% of the 1000px parent"
    );
    assert_eq!(
        padding[1], 100.0,
        "right padding is 10% of the 1000px parent"
    );
    assert_eq!(border, [4.0; 4]);

    let bounds = handle.bounds();
    let child = handle
        .bounds_for_item(0)
        .expect("the panel child was measured");
    assert_eq!(
        px(f32::from(child.right()) + padding[1]) - max.width,
        bounds.right() - px(border[1]),
        "scrolled fully right, the child's right end plus the right padding \
         lands on the padding box's right edge, got max {max:?} for child {child:?}",
    );
    assert_eq!(
        px(f32::from(child.bottom()) + padding[2]) - max.height,
        bounds.bottom() - px(border[2]),
        "scrolled fully down, the child's bottom end plus the bottom padding \
         lands on the padding box's bottom edge, got max {max:?} for child {child:?}",
    );

    // Clamping uses the same limit: an offset way past the end comes back to it
    // on the next frame.
    handle.set_offset(point(px(-99999.), px(-99999.)));
    let edges: Rc<RefCell<Option<Edges>>> = Rc::default();
    let cx = cx.add_empty_window();
    cx.draw(point(px(0.), px(0.)), size(px(1200.), px(900.)), |_, cx| {
        cx.new(|_| View {
            handle: handle.clone(),
            panel,
            edges: edges.clone(),
        })
    });
    assert_eq!(handle.offset(), point(-max.width, -max.height));
    assert_eq!(handle.max_offset(), max);
}

#[gpui::test]
fn scroll_limit_is_zero_when_content_exactly_fits_the_content_box(cx: &mut TestAppContext) {
    // 10px padding and 4px borders around a 372x272 child in a 400x300 box: the
    // child exactly fills the content box, so nothing scrolls (adding the
    // padding/borders back must cancel against the padding box exactly).
    let (_, max, _) = scroll_limit(
        cx,
        Panel {
            bounds: (400., 300.),
            padding: 10.,
            percent: false,
            border: 4.,
            child: (372., 272.),
        },
    );
    assert_eq!(max, size(px(0.), px(0.)));
}
