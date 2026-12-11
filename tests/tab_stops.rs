//! Guards the vendored gpui tab-expansion patch: a tab in preserved text advances to the
//! next default CSS tab stop instead of collapsing to the zero-width control glyph.

use gpui::{TestAppContext, TextRun, WordBreak, black, font, px};

#[gpui::test]
fn tabs_advance_the_following_text(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let text_system = window.text_system();
        let text = "a\tb";
        let run = TextRun {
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
        let layout = text_system.layout_line(text, px(16.), &[run], None);
        let tabbed = layout.x_for_index(2);
        let without_tab = layout.x_for_index(1);
        assert!(tabbed > without_tab + px(8.), "b should start past a default tab stop: {tabbed:?} vs {without_tab:?}");
    });
}
