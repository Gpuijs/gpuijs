use gpui::{Modifiers, MouseMoveEvent, PlatformInput, TestAppContext, point, px};

#[gpui::test]
fn isolated_windows_accept_bench_moves_without_accepting_platform_pointer_input(
    cx: &mut TestAppContext,
) {
    let cx = cx.add_empty_window();
    let physical = point(px(90.), px(60.));
    let injected = point(px(40.), px(100.));
    cx.simulate_mouse_move(physical, None, Modifiers::default());
    assert_eq!(cx.update(|window, _| window.mouse_position()), physical);

    cx.update(|window, cx| {
        window.isolate_simulated_pointer();
        window.simulate_platform_input(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: injected,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    });
    cx.simulate_mouse_move(physical, None, Modifiers::default());
    assert_eq!(cx.update(|window, _| window.mouse_position()), injected);
}
