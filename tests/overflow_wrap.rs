use gpui::{TestAppContext, TextRun, WordBreak, black, font, px};

#[gpui::test]
fn anywhere_breaks_at_the_last_character_that_fits(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let text_system = window.text_system();
        let text = "aaaa/bbbb";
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
        let unwrapped = text_system.layout_line(text, px(16.), &[base.clone()], None);
        let glyphs = &unwrapped.runs[0].glyphs;
        let first_b_x = glyphs.iter().find(|g| g.index == 5).unwrap().position.x;
        let second_b_x = glyphs.iter().find(|g| g.index == 6).unwrap().position.x;
        let width_that_fits_one_b = second_b_x - px(0.1);

        let boundary = |word_break| {
            let run = TextRun { word_break, ..base.clone() };
            text_system
                .shape_text(
                    text.into(),
                    px(16.),
                    &[run],
                    Some(width_that_fits_one_b),
                    None,
                )
                .unwrap()[0]
                .wrap_boundaries()[0]
        };

        assert_eq!(boundary(WordBreak::BreakWord).glyph_ix, 4, "break-word keeps the slash opportunity");
        assert_eq!(
            boundary(WordBreak::Anywhere).glyph_ix,
            5,
            "anywhere includes the first 'b' that still fits"
        );
        assert!(first_b_x < width_that_fits_one_b);
    });
}
