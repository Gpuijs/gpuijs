use super::*;

#[test]
fn rtl_direction_makes_ellipsis_truncate_from_the_start() {
    let css = ".outer { direction: rtl } .c { text-overflow: ellipsis }";
    let s = styles(css, "outer", "c", None, WIDE);
    let overflow = s[&3]
        .base
        .text
        .as_ref()
        .and_then(|text| text.text_overflow.clone());
    assert_eq!(overflow, Some(TextOverflow::TruncateStart("…".into())));
    assert!(s[&3].rtl);
}

#[test]
fn browser_system_font_names_map_to_the_ui_font() {
    let c = inner(
        ".f { font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif }",
        "f",
    );
    assert_eq!(
        c.base.text.unwrap().font_family.map(|f| f.to_string()),
        Some(".SystemUIFont".to_string())
    );
}

#[test]
fn css_wide_keywords_cancel_earlier_declarations() {
    // Tailwind preflight: `a { color: inherit; text-decoration: inherit }` over the UA's blue underline.
    let css = ".ua { color: blue; text-decoration: underline } .reset { color: inherit; text-decoration: inherit }";
    let c = inner(css, "ua reset");
    assert_eq!(text_color(&c), None);
    assert!(c.base.text.as_ref().is_none_or(|t| t.underline.is_none()));
}

#[test]
fn dir_follows_the_nearest_dir_attribute_and_defaults_to_ltr() {
    let css = ".a:dir(ltr) { opacity: 0.5 } .a:dir(rtl) { opacity: 0.25 }";
    assert_eq!(inner(css, "a").base.opacity, Some(0.5));
    let mut tree = Tree::default();
    let mut attrs = HashMap::new();
    attrs.insert("dir".to_string(), "RTL".to_string());
    tree.apply(Op::El(
        2,
        "div".into(),
        Props {
            attrs,
            ..Default::default()
        },
    ));
    tree.apply(Op::El(
        3,
        "div".into(),
        Props {
            class: "a".into(),
            ..Default::default()
        },
    ));
    tree.apply(Op::Append(BODY, 2));
    tree.apply(Op::Append(2, 3));
    let s = compute(&tree, &Stylesheet::parse(css).unwrap(), &WIDE, &|_| Some(0.5));
    assert_eq!(s[&3].base.opacity, Some(0.25));
}

#[test]
fn marker_pseudo_styles_the_marker_text() {
    let out = styles(
        r#"div::marker { color: rgb(255, 0, 0); font-size: 24px; content: "\2192 " }"#,
        "",
        "",
        None,
        WIDE,
    );
    let marker = out[&3].marker.as_ref().expect("::marker style");
    assert_eq!(marker.content.as_deref(), Some("\u{2192}"));
    let text = marker.text.as_ref().expect("text refinement");
    assert_eq!(text.color, rgb(1.0, 0.0, 0.0));
    assert!(text.font_size.is_some());
}

#[test]
fn ch_is_the_width_of_the_fonts_zero() {
    let fonts = |f: &str| match f {
        "Inter" => Some(0.625),
        ".SystemUIFont" => Some(0.5),
        _ => None,
    };
    let css = ".o { font-family: Missing, Inter; font-size: 10px } .c { width: 25ch; font-size: 16px }";
    let sheet = Stylesheet::parse(css).unwrap();
    let s = compute(&tree("o", "c", None), &sheet, &WIDE, &fonts);
    // The inner box inherits Inter: 25 × 0.625 × its own 16px.
    assert_eq!(s[&3].base.size.width, Some(px(250.0).into()));
    let s = compute(&tree("", "c", None), &sheet, &WIDE, &fonts);
    assert_eq!(s[&3].base.size.width, Some(px(200.0).into()), "the system font's zero");
}

#[test]
fn text_decoration_parts_refine_the_line() {
    let css = ".c { text-decoration: underline wavy red 2px }";
    let c = inner(css, "c");
    let u = c.base.text.as_ref().and_then(|t| t.underline).unwrap();
    assert!(u.wavy);
    assert_eq!(u.line_style, gpui::DecorationLineStyle::Solid);
    assert_eq!(u.thickness, px(2.0));
    assert_eq!(u.color, Some(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }.into()));
}

#[test]
fn text_decoration_styles_and_overline_reach_the_text_style() {
    let line = |css: &str| inner(css, "c").base.text.unwrap().underline.unwrap();
    assert_eq!(line(".c { text-decoration: underline dotted }").line_style, gpui::DecorationLineStyle::Dotted);
    assert_eq!(line(".c { text-decoration: underline dashed }").line_style, gpui::DecorationLineStyle::Dashed);
    assert_eq!(line(".c { text-decoration: underline double }").line_style, gpui::DecorationLineStyle::Double);
    assert!(line(".c { text-decoration: overline }").overline);
}

#[test]
fn direction_rtl_aligns_start_to_the_right_and_justify_is_kept() {
    let align = |css: &str| inner(css, "c").base.text.unwrap().text_align;
    assert_eq!(align(".c { direction: rtl }"), Some(gpui::TextAlign::Right));
    assert_eq!(align(".c { direction: rtl; text-align: end }"), Some(gpui::TextAlign::Left));
    assert_eq!(align(".c { direction: rtl; text-align: start }"), Some(gpui::TextAlign::Right));
    assert_eq!(align(".c { text-align: justify }"), Some(gpui::TextAlign::Justify));
}

#[test]
fn caps_and_numeric_variants_and_feature_settings_become_font_features() {
    // Tailwind v4's `tabular-nums`, then a setting that overrides one of its features.
    let css = ".c { font-variant-caps: all-small-caps; --tw-numeric-spacing: tabular-nums; font-variant-numeric: var(--tw-ordinal,) var(--tw-numeric-spacing,); font-feature-settings: \"tnum\" 0, \"ss01\" }";
    let c = inner(css, "c");
    let f = c.base.text.as_ref().and_then(|t| t.font_features.clone()).unwrap();
    assert_eq!(
        f.tag_value_list(),
        [("c2sc".to_owned(), 1), ("smcp".to_owned(), 1), ("tnum".to_owned(), 0), ("ss01".to_owned(), 1)]
    );

    let css = ".c { font: small-caps 13px serif }";
    let c = inner(css, "c");
    let f = c.base.text.as_ref().and_then(|t| t.font_features.clone()).unwrap();
    assert_eq!(f.tag_value_list(), [("smcp".to_owned(), 1)]);

    let css = ".c { font-variant: small-caps }";
    let c = inner(css, "c");
    let f = c.base.text.as_ref().and_then(|t| t.font_features.clone()).unwrap();
    assert_eq!(f.tag_value_list(), [("smcp".to_owned(), 1)]);

    let s = styles("", "", "", Some("font-variant:small-caps"), WIDE);
    let f = s[&3].base.text.as_ref().and_then(|t| t.font_features.clone()).unwrap();
    assert_eq!(f.tag_value_list(), [("smcp".to_owned(), 1)]);
}

#[test]
fn white_space_inherits() {
    use crate::css::props::Ws;
    let s = styles(".o { white-space: pre-line }", "o", "", None, WIDE);
    assert_eq!(s[&3].ws, Ws::Lines);
    let s = styles(".o { white-space: pre-wrap } .c { white-space: normal }", "o", "c", None, WIDE);
    assert_eq!((s[&2].ws, s[&3].ws), (Ws::Preserve, Ws::Collapse));
}

#[test]
fn word_breaking_and_spacing_reach_the_text_style() {
    use gpui::WordBreak;
    let text = |css: &str| inner(css, "c").base.text.unwrap();
    assert_eq!(text(".c { overflow-wrap: break-word }").word_break, Some(WordBreak::BreakWord));
    assert_eq!(text(".c { overflow-wrap: anywhere }").word_break, Some(WordBreak::Anywhere));
    assert_eq!(text(".c { word-break: break-all }").word_break, Some(WordBreak::Anywhere));
    // Tailwind's `tracking-wide` at `text-sm`: em resolves against the element's own font size.
    let t = text(".c { font-size: 14px; letter-spacing: 0.025em; word-spacing: 0.5em }");
    assert_eq!(t.letter_spacing, Some(px(0.35)));
    assert_eq!(t.word_spacing, Some(px(7.0)));
    assert_eq!(text(".c { word-spacing: normal }").word_spacing, Some(px(0.0)));
}

#[test]
fn font_face_extracts_family_src_weight_and_style() {
    let sheet = Stylesheet::parse(
        r#"@font-face { font-family: "My Font"; src: url(fonts/my.woff2) format("woff2"); font-weight: 700; font-style: italic }"#,
    )
    .unwrap();
    assert_eq!(sheet.fonts.len(), 1);
    let face = &sheet.fonts[0];
    assert_eq!(face.family, "My Font");
    assert_eq!(face.srcs, ["fonts/my.woff2"]);
    assert_eq!(face.weight, Some(700.0));
    assert_eq!(face.style, Some(gpui::FontStyle::Italic));
}

#[test]
fn font_face_keeps_every_weight_and_skips_faces_without_a_loadable_url() {
    let sheet = Stylesheet::parse(
        r#"
        @font-face { font-family: InterX; src: url(inter-400.woff2) format("woff2"); font-weight: 400 }
        @font-face { font-family: InterX; src: url(inter-700.woff2) format("woff2"); font-weight: bold }
        @font-face { font-family: Ranged; src: url(ranged.ttf); font-weight: 100 900 }
        @font-face { font-family: NoSrc; font-weight: 400 }
        @font-face { font-family: LocalOnly; src: local("Inter") }
        @font-face { font-family: EotFirst; src: url(a.eot) format("embedded-opentype"), url(a.woff2) format("woff2") }
        "#,
    )
    .unwrap();
    let faces: Vec<(&str, Vec<String>, Option<f32>)> = sheet
        .fonts
        .iter()
        .map(|f| (f.family.as_str(), f.srcs.clone(), f.weight))
        .collect();
    assert_eq!(
        faces,
        [
            ("InterX", vec!["inter-400.woff2".to_string()], Some(400.0)),
            ("InterX", vec!["inter-700.woff2".to_string()], Some(700.0)),
            (
                "Ranged",
                vec!["ranged.ttf".to_string()],
                Some(100.0)
            ),
            ("EotFirst", vec!["a.woff2".to_string()], None),
        ]
    );
}

#[test]
fn font_face_keeps_src_fallbacks_in_order() {
    let sheet = Stylesheet::parse(
        r#"@font-face { font-family: F; src: local("F"), url(f.eot) format("embedded-opentype"), url(f.woff2) format("woff2"), url(f.woff) format("woff"), url(f.ttf) format("truetype") }"#,
    )
    .unwrap();
    assert_eq!(
        sheet.fonts[0].srcs,
        ["f.woff2", "f.woff", "f.ttf"],
        "local/eot skipped, the rest kept in order for fallback at load time"
    );
}

#[test]
fn font_face_in_media_registers_only_when_the_window_matches() {
    let sheet = Stylesheet::parse(
        r#"
        @media print { @font-face { font-family: Printed; src: url(printed.ttf) } }
        @media (min-width: 600px) { @font-face { font-family: Wide; src: url(wide.ttf) } }
        @font-face { font-family: Always; src: url(always.ttf) }
        "#,
    )
    .unwrap();
    assert_eq!(sheet.fonts.len(), 3);
    let matches = |family: &str, env: &Env| {
        let face = sheet.fonts.iter().find(|f| f.family == family).unwrap();
        media_matches(&face.media, env)
    };
    assert!(!matches("Printed", &WIDE), "print never matches the screen env");
    assert!(matches("Wide", &WIDE));
    assert!(
        !matches(
            "Wide",
            &Env {
                width: 500.0,
                ..WIDE
            }
        )
    );
    assert!(matches("Always", &WIDE));
}

#[test]
fn font_face_survives_injection_without_duplicating() {
    let css = r#"@font-face { font-family: Injected; src: url(injected.woff2) format("woff2") }"#;
    let app = Stylesheet::parse(css).unwrap();
    // Re-parsing the same text (injected sheets restyle from the app sheet) names the face once.
    assert_eq!(app.with_injected(css).unwrap().fonts.len(), 1);
    let more = app
        .with_injected(r#"@font-face { font-family: Other; src: url(other.ttf) }"#)
        .unwrap();
    assert_eq!(more.fonts.len(), 2);
    assert_eq!(more.fonts[1].family, "Other");
}
