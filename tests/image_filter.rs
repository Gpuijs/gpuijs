use gpui::{AppContext, Context, Filter, IntoElement, Render, Styled, TestAppContext, Window, img, point, px, size};

struct View;

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut image = img("missing.png").w(px(10.)).h(px(10.));
        let mut filter = Filter::IDENTITY;
        filter.matrix[0][0] = -1.0;
        filter.matrix[0][4] = 1.0;
        image.style().filter = Some(filter);
        image
    }
}

#[gpui::test]
fn filtered_images_composite_once(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.draw(point(px(0.), px(0.)), size(px(20.), px(20.)), |_, cx| cx.new(|_| View));
    assert_eq!(
        cx.update(|window, _| window.composited_group_count()),
        1,
        "the image's filter composites in one group"
    );
}
