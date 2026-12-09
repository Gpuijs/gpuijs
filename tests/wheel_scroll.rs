//! Guards the vendored gpui wheel dispatch (elements/div.rs): native scrolling is the
//! default action of a wheel event, so it must run without silencing `on_scroll_wheel`
//! handlers — the handler on the scroller itself and on its ancestors must still fire
//! (in bubble order), while only the innermost scroller actually moves.

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AppContext, Context, InteractiveElement, IntoElement, ParentElement, Render, ScrollDelta,
    ScrollHandle, ScrollWheelEvent, StatefulInteractiveElement, Styled, TestAppContext,
    TouchPhase, Window, div, point, px, size,
};

struct View {
    outer_handle: ScrollHandle,
    inner_handle: ScrollHandle,
    seen: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let seen = self.seen.clone();
        let seen_inner = seen.clone();
        // Ancestor: also scrollable, also listening. It may not move when the inner
        // scroller takes the gesture, but both handlers must hear the wheel.
        div()
            .id("outer")
            .w(px(400.))
            .h(px(400.))
            .track_scroll(&self.outer_handle)
            .overflow_scroll()
            .on_scroll_wheel(move |_, _, _| seen.borrow_mut().push("outer"))
            .child(
                div()
                    .id("inner")
                    .w(px(200.))
                    .h(px(200.))
                    .track_scroll(&self.inner_handle)
                    .overflow_scroll()
                    .on_scroll_wheel(move |_, _, _| seen_inner.borrow_mut().push("inner"))
                    .child(div().w(px(100.)).h(px(1000.)).flex_none()),
            )
            .child(div().w(px(100.)).h(px(1000.)).flex_none())
    }
}

fn wheel(cx: &mut gpui::VisualTestContext, touch_phase: TouchPhase) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(50.), px(50.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
        touch_phase,
        ..Default::default()
    });
}

#[gpui::test]
fn wheel_reaches_handlers_on_the_scroller_and_its_ancestors(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let outer = ScrollHandle::new();
    let inner = ScrollHandle::new();
    let seen: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    cx.draw(point(px(0.), px(0.)), size(px(600.), px(600.)), |_, cx| {
        cx.new(|_| View {
            outer_handle: outer.clone(),
            inner_handle: inner.clone(),
            seen: seen.clone(),
        })
    });

    wheel(cx, TouchPhase::Moved);

    assert_eq!(
        seen.borrow().as_slice(),
        ["inner", "outer"],
        "native scrolling must not stop the wheel from bubbling to handlers"
    );
    assert_eq!(
        inner.offset(),
        point(px(0.), px(-40.)),
        "the innermost scroller moves"
    );
    assert_eq!(
        outer.offset(),
        point(px(0.), px(0.)),
        "the gesture stays latched to the innermost scroller"
    );

    // A gesture-start event carries no latch from an earlier gesture, but within this
    // one dispatch the first scroller to move still claims the event: handlers hear it
    // and no ancestor scrolls too.
    seen.borrow_mut().clear();
    wheel(cx, TouchPhase::Started);
    assert_eq!(seen.borrow().as_slice(), ["inner", "outer"]);
    assert_eq!(inner.offset(), point(px(0.), px(-80.)));
    assert_eq!(outer.offset(), point(px(0.), px(0.)));
}
