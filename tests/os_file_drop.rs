//! Guards the vendored gpui file-drop dispatch the host's OS file drops ride on
//! (window.rs `dispatch_input_event`, app.rs `active_external_paths`): a platform
//! `FileDropEvent::Entered` becomes a synthetic left-pressed mouse move dispatched
//! while the `ExternalPaths` drag value is active, `Pending` likewise, `Submit` a
//! synthetic release still seeing the paths, and `Exited` reaches listeners as the
//! file-drop event itself with the drag cleared. The host (src/render/events.rs) snapshots
//! the paths from the accessor during those dispatches and forwards them to JS.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gpui::{
    AppContext, Context, ExternalPaths, FileDropEvent, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, Styled, TestAppContext, Window, div, point, px, size,
};

struct View {
    seen: Rc<RefCell<Vec<String>>>,
}

fn paths(cx: &gpui::App) -> String {
    match cx.active_external_paths() {
        Some(paths) => paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(","),
        None => "none".into(),
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let seen = self.seen.clone();
        let seen_up = self.seen.clone();
        div()
            .w(px(400.))
            .h(px(400.))
            .on_mouse_move(move |_, _, cx| {
                seen.borrow_mut().push(format!("move:{}", paths(cx)));
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                seen_up.borrow_mut().push(format!("up:{}", paths(cx)));
            })
            .child(div().w(px(100.)).h(px(100.)))
    }
}

#[gpui::test]
fn file_drops_dispatch_as_mouse_events_with_paths_active(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let seen2 = seen.clone();
    cx.draw(point(px(0.), px(0.)), size(px(600.), px(600.)), |_, cx| {
        cx.new(|_| View { seen: seen2 })
    });

    let at = |x| point(px(x), px(10.));
    // Each dispatch refreshes the drag layer, so redraw between steps (as a
    // real window redraws between platform drag updates).
    let step = |cx: &mut gpui::VisualTestContext, event: FileDropEvent| {
        cx.simulate_event(event);
        let seen3 = seen.clone();
        cx.draw(point(px(0.), px(0.)), size(px(600.), px(600.)), |_, cx| {
            cx.new(|_| View { seen: seen3 })
        });
    };
    step(
        cx,
        FileDropEvent::Entered {
            position: at(10.),
            paths: ExternalPaths::new([PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.txt")]),
        },
    );
    step(cx, FileDropEvent::Pending { position: at(20.) });
    step(cx, FileDropEvent::Submit { position: at(20.) });
    // A drag that leaves without submitting: an entered move, then the exit
    // itself (no mouse event).
    step(
        cx,
        FileDropEvent::Entered {
            position: at(30.),
            paths: ExternalPaths::new([PathBuf::from("/tmp/a.txt")]),
        },
    );
    step(cx, FileDropEvent::Exited);

    assert_eq!(
        seen.borrow().as_slice(),
        [
            "move:/tmp/a.txt,/tmp/b.txt",
            "move:/tmp/a.txt,/tmp/b.txt",
            "up:/tmp/a.txt,/tmp/b.txt",
            "move:/tmp/a.txt",
        ],
        "entered/pending/submit dispatch as mouse events while the external \
         paths are the active drag; exited dispatches no mouse event"
    );
}
