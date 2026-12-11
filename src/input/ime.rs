use std::ops::Range;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, UTF16Selection, Window, point};
use crate::geometry::{layout_position, viewport_bounds};

use crate::editing::clamp_range_to_text;

use super::{MASK_CHAR, TextInput, is_readonly, utf8_offset_for_utf16};

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = clamp_range_to_text(&self.content, self.range_from_platform(&range_utf16));
        actual_range.replace(self.range_to_platform(&range));
        // A masked field reports bullets to the platform, never its text.
        Some(if self.is_masked() {
            MASK_CHAR.to_string().repeat(self.content[range].chars().count())
        } else {
            self.content[range].to_string()
        })
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_platform(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_platform(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_content(range_utf16, new_text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.props.disabled || is_readonly(&self.props) {
            return;
        }
        let range = clamp_range_to_text(
            &self.content,
            range_utf16
                .as_ref()
                .map(|range_utf16| self.range_from_platform(range_utf16))
                .or(self.marked_range.clone())
                .unwrap_or(self.selected_range.clone()),
        );

        self.push_undo();
        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(clamp_range_to_text(
                &self.content,
                range.start..range.start + new_text.len(),
            ));
        } else {
            self.marked_range = None;
        }
        // `new_selected_range_utf16` is in UTF-16 units of the new (marked) text, placed at
        // the replaced range's start in the new content.
        self.selected_range = clamp_range_to_text(
            &self.content,
            new_selected_range_utf16
                .as_ref()
                .map(|r| {
                    range.start + utf8_offset_for_utf16(new_text, r.start)
                        ..range.start + utf8_offset_for_utf16(new_text, r.end)
                })
                .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len()),
        );
        self.edited();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = clamp_range_to_text(&self.content, self.range_from_platform(&range_utf16));
        // The layout measures the displayed text, so positions are display offsets.
        let (start, end) = (
            layout.position(self.display_offset(range.start)),
            layout.position(self.display_offset(range.end)),
        );
        let rect = Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end.x, end.y + layout.line_height),
        );
        Some(viewport_bounds(rect, self.last_transform))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let point = layout_position(point, self.last_transform)?;
        let local = self.last_bounds?.localize(&point)?;
        let display_index = self.last_layout.as_ref()?.index(local);
        Some(self.byte_to_platform_offset(self.content_offset(display_index)))
    }
}
