use crate::{
    AbsoluteLength, AlignItems, BoxShadow, CursorStyle, DefiniteLength, Display, Fill,
    FlexDirection, FlexWrap, Hsla, JustifyContent, Length, Overflow, Position, StyleRefinement,
    TextStyleRefinement, WhiteSpace, hsla, point, px, relative, rems,
};
/// A trait for elements that can be styled.
/// Use this to opt-in to a utility CSS-like styling API.
pub trait Styled: Sized {
    /// Returns a reference to the style memory of this element.
    fn style(&mut self) -> &mut StyleRefinement;

    /// Positions the element in the flow.
    fn relative(mut self) -> Self {
        self.style().position = Some(Position::Relative);
        self
    }

    /// Takes the element out of the flow.
    fn absolute(mut self) -> Self {
        self.style().position = Some(Position::Absolute);
        self
    }

    /// Sets the width.
    fn w(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().size.width = Some(length);
        self
    }

    /// Sets the height.
    fn h(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().size.height = Some(length);
        self
    }

    /// Sets the width and height.
    fn size(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().size.width = Some(length.clone());
        self.style().size.height = Some(length);
        self
    }

    /// Fills the width.
    fn w_full(mut self) -> Self {
        self.style().size.width = Some(relative(1.).into());
        self
    }

    /// Fills the height.
    fn h_full(mut self) -> Self {
        self.style().size.height = Some(relative(1.).into());
        self
    }

    /// Fills the width and height.
    fn size_full(self) -> Self {
        self.w_full().h_full()
    }

    /// Sets the top inset.
    fn top(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().inset.top = Some(length);
        self
    }

    /// Puts the element at the top.
    fn top_0(mut self) -> Self {
        self.style().inset.top = Some(px(0.).into());
        self
    }

    /// Puts the element at the bottom.
    fn bottom_0(mut self) -> Self {
        self.style().inset.bottom = Some(px(0.).into());
        self
    }

    /// Sets the left inset.
    fn left(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().inset.left = Some(length);
        self
    }

    /// Puts the element at the left.
    fn left_0(mut self) -> Self {
        self.style().inset.left = Some(px(0.).into());
        self
    }

    /// Puts the element at the right.
    fn right_0(mut self) -> Self {
        self.style().inset.right = Some(px(0.).into());
        self
    }

    /// Sets the minimum width.
    fn min_w(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().min_size.width = Some(length);
        self
    }

    /// Lets the element shrink below its content width.
    fn min_w_0(mut self) -> Self {
        self.style().min_size.width = Some(px(0.).into());
        self
    }

    /// Sets the minimum height.
    fn min_h(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().min_size.height = Some(length);
        self
    }

    /// Gives the element no height.
    fn h_0(mut self) -> Self {
        self.style().size.height = Some(px(0.).into());
        self
    }

    /// Gives the element no size.
    fn size_0(mut self) -> Self {
        self.style().size.width = Some(px(0.).into());
        self.style().size.height = Some(px(0.).into());
        self
    }

    /// Puts the element right below its container.
    fn top_full(mut self) -> Self {
        self.style().inset.top = Some(relative(1.).into());
        self
    }

    /// Sets the gap between items.
    fn gap(mut self, length: impl Clone + Into<DefiniteLength>) -> Self {
        let length = length.into();
        self.style().gap.width = Some(length);
        self.style().gap.height = Some(length);
        self
    }

    /// Sets the top margin.
    fn mt(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().margin.top = Some(length);
        self
    }

    /// Sets the left margin.
    fn ml(mut self, length: impl Clone + Into<Length>) -> Self {
        let length = length.into();
        self.style().margin.left = Some(length);
        self
    }

    /// Sets the top margin to 0.25rem.
    fn mt_1(mut self) -> Self {
        self.style().margin.top = Some(rems(0.25).into());
        self
    }

    /// Sets the horizontal padding.
    fn px(mut self, length: impl Clone + Into<DefiniteLength>) -> Self {
        let length = length.into();
        self.style().padding.left = Some(length);
        self.style().padding.right = Some(length);
        self
    }

    /// Sets the horizontal padding to 0.5rem.
    fn px_2(mut self) -> Self {
        self.style().padding.left = Some(rems(0.5).into());
        self.style().padding.right = Some(rems(0.5).into());
        self
    }

    /// Sets the vertical padding to 0.25rem.
    fn py_1(mut self) -> Self {
        self.style().padding.top = Some(rems(0.25).into());
        self.style().padding.bottom = Some(rems(0.25).into());
        self
    }

    /// Sets the padding to 0.25rem.
    fn p_1(mut self) -> Self {
        self.style().padding.top = Some(rems(0.25).into());
        self.style().padding.right = Some(rems(0.25).into());
        self.style().padding.bottom = Some(rems(0.25).into());
        self.style().padding.left = Some(rems(0.25).into());
        self
    }

    /// Rounds the corners: 0.25rem.
    fn rounded_sm(mut self) -> Self {
        self.style().corner_radii.top_left = Some(rems(0.25).into());
        self.style().corner_radii.top_right = Some(rems(0.25).into());
        self.style().corner_radii.bottom_right = Some(rems(0.25).into());
        self.style().corner_radii.bottom_left = Some(rems(0.25).into());
        self
    }

    /// Rounds the corners: 0.375rem.
    fn rounded_md(mut self) -> Self {
        self.style().corner_radii.top_left = Some(rems(0.375).into());
        self.style().corner_radii.top_right = Some(rems(0.375).into());
        self.style().corner_radii.bottom_right = Some(rems(0.375).into());
        self.style().corner_radii.bottom_left = Some(rems(0.375).into());
        self
    }

    /// Rounds the corners: a pill.
    fn rounded_full(mut self) -> Self {
        self.style().corner_radii.top_left = Some(px(9999.).into());
        self.style().corner_radii.top_right = Some(px(9999.).into());
        self.style().corner_radii.bottom_right = Some(px(9999.).into());
        self.style().corner_radii.bottom_left = Some(px(9999.).into());
        self
    }

    /// Sets the border width.
    fn border(mut self, length: impl Clone + Into<AbsoluteLength>) -> Self {
        let length = length.into();
        self.style().border_widths.top = Some(length);
        self.style().border_widths.right = Some(length);
        self.style().border_widths.bottom = Some(length);
        self.style().border_widths.left = Some(length);
        self
    }

    /// Sets the border width to 1px.
    fn border_1(mut self) -> Self {
        self.style().border_widths.top = Some(px(1.).into());
        self.style().border_widths.right = Some(px(1.).into());
        self.style().border_widths.bottom = Some(px(1.).into());
        self.style().border_widths.left = Some(px(1.).into());
        self
    }

    /// Sets the border color.
    fn border_color(mut self, color: impl Into<Hsla>) -> Self {
        self.style().border_color = Some(color.into());
        self
    }

    /// Shows the pointing hand over the element.
    fn cursor_pointer(mut self) -> Self {
        self.style().mouse_cursor = Some(CursorStyle::PointingHand);
        self
    }

    /// Sets the medium drop shadow a menu has.
    fn shadow_md(mut self) -> Self {
        let layer = |y, blur, spread| BoxShadow {
            color: hsla(0., 0., 0., 0.1),
            offset: point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(spread),
        };
        self.style().box_shadow = Some(vec![layer(4., 6., -1.), layer(2., 4., -2.)]);
        self
    }

    /// Clips what overflows the element.
    fn overflow_hidden(mut self) -> Self {
        self.style().overflow.x = Some(Overflow::Hidden);
        self.style().overflow.y = Some(Overflow::Hidden);
        self
    }

    /// Sets the mouse cursor over the element.
    fn cursor(mut self, cursor: CursorStyle) -> Self {
        self.style().mouse_cursor = Some(cursor);
        self
    }

    /// Sets the display type of the element to `flex`.
    /// [Docs](https://tailwindcss.com/docs/display)
    fn flex(mut self) -> Self {
        self.style().display = Some(Display::Flex);
        self
    }

    /// Sets the whitespace of the element to `nowrap`.
    /// [Docs](https://tailwindcss.com/docs/whitespace#nowrap)
    fn whitespace_nowrap(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .white_space = Some(WhiteSpace::Nowrap);
        self
    }

    /// Sets the flex direction of the element to `column`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#column)
    fn flex_col(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::Column);
        self
    }

    /// Sets the flex direction of the element to `row`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#row)
    fn flex_row(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::Row);
        self
    }

    /// Sets the element to allow a flex item to grow and shrink as needed, ignoring its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#flex-1)
    fn flex_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(relative(0.).into());
        self
    }

    /// Sets the element to prevent a flex item from growing or shrinking.
    /// [Docs](https://tailwindcss.com/docs/flex#none)
    fn flex_none(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self.style().flex_shrink = Some(0.);
        self
    }

    /// Sets the element to prevent a flex item from shrinking.
    /// [Docs](https://tailwindcss.com/docs/flex-shrink#dont-shrink)
    fn flex_shrink_0(mut self) -> Self {
        self.style().flex_shrink = Some(0.);
        self
    }

    /// Sets the element to allow flex items to wrap.
    /// [Docs](https://tailwindcss.com/docs/flex-wrap#wrap-normally)
    fn flex_wrap(mut self) -> Self {
        self.style().flex_wrap = Some(FlexWrap::Wrap);
        self
    }

    /// Sets the element to align flex items to the start of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#start)
    fn items_start(mut self) -> Self {
        self.style().align_items = Some(AlignItems::FlexStart);
        self
    }

    /// Sets the element to align flex items along the center of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#center)
    fn items_center(mut self) -> Self {
        self.style().align_items = Some(AlignItems::Center);
        self
    }

    /// Sets the element to align flex items along the baseline of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#baseline)
    fn items_baseline(mut self) -> Self {
        self.style().align_items = Some(AlignItems::Baseline);
        self
    }

    /// Sets the element to justify flex items against the end of the container's main axis.
    /// [Docs](https://tailwindcss.com/docs/justify-content#end)
    fn justify_end(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::End);
        self
    }

    /// Sets the element to justify flex items along the center of the container's main axis.
    /// [Docs](https://tailwindcss.com/docs/justify-content#center)
    fn justify_center(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::Center);
        self
    }

    /// Sets the background color of the element.
    fn bg<F>(mut self, fill: F) -> Self
    where
        F: Into<Fill>,
        Self: Sized,
    {
        self.style().background = Some(fill.into());
        self
    }

    /// Returns a mutable reference to the text style that has been configured on this element.
    fn text_style(&mut self) -> &mut Option<TextStyleRefinement> {
        let style: &mut StyleRefinement = self.style();
        &mut style.text
    }

    /// Sets the text color of this element.
    ///
    /// This value cascades to its child elements.
    fn text_color(mut self, color: impl Into<Hsla>) -> Self {
        self.text_style().get_or_insert_with(Default::default).color = Some(color.into());
        self
    }

    /// Sets the text size of this element.
    ///
    /// This value cascades to its child elements.
    fn text_size(mut self, size: impl Into<AbsoluteLength>) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(size.into());
        self
    }
}
