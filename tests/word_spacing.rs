//! Guards the vendored gpui `word-spacing` patch: separator spaces add their run's
//! extra width to the laid-out line, independently of the font's own metrics.

use gpui::{TestAppContext, TextRun, WordBreak, black, font, px};

#[gpui::test]
fn word_spacing_widens_each_separator_space(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let text_system = window.text_system();
        let text = "one two three";
        let base = TextRun {
            len: text.len(),
            font: font("DejaVu Sans"),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
            letter_spacing: px(0.),
            word_spacing: px(0.),
            word_break: WordBreak::Normal,
        };
        let normal = text_system.layout_line(text, px(16.), &[base.clone()], None);
        let spaced = text_system.layout_line(
            text,
            px(16.),
            &[TextRun { word_spacing: px(7.), ..base }],
            None,
        );

        let added = spaced.width - normal.width;
        assert!((f32::from(added) - 14.).abs() < 0.01, "two spaces at 7px each, got {added:?}");
    });
}
