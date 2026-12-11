use super::*;

#[test]
fn calc_mixing_percentages_and_lengths_keeps_both() {
    // TailAdmin's language submenu: `md:inset-e-[calc(100%+14px)]` beside its menu.
    let css =
        ".p { position: absolute; inset-inline-end: calc(100% + 14px); width: calc(50% - 2rem) }";
    let c = inner(css, "p");
    let calc = |f, p| Some(Length::Definite(DefiniteLength::Calc(f, px(p))));
    assert_eq!(c.base.inset.right, calc(1.0, 14.0));
    assert_eq!(c.base.size.width, calc(0.5, -32.0));
}

#[test]
fn float_blockifies_to_inline_level_for_float_column_layouts() {
    let c = inner(".x { float: left; width: 31% }", "x");
    assert_eq!(c.float, Some(Float::Left));
    assert_eq!(c.disp, Disp::InlineBlock);
}

#[test]
fn grid_track_lists_are_mapped() {
    use gpui::GridTrack as T;
    let c = inner(
        ".g { display: grid; grid-template-rows: auto auto; grid-template-columns: 1fr auto repeat(2, minmax(0, 1fr)) 10px; grid-auto-rows: min-content }",
        "g",
    );
    assert_eq!(c.base.grid_template_rows, Some(vec![T::Auto, T::Auto]));
    let zero = AbsoluteLength::Pixels(px(0.0));
    assert_eq!(
        c.base.grid_template_columns,
        Some(vec![
            T::Fr(1.0),
            T::Auto,
            T::Repeat(
                2,
                vec![T::MinMax(Box::new(T::Length(zero)), Box::new(T::Fr(1.0)))]
            ),
            T::Length(AbsoluteLength::Pixels(px(10.0))),
        ])
    );
    assert_eq!(c.base.grid_auto_rows, Some(vec![T::MinContent]));
}

#[test]
fn grid_areas_place_items_by_name() {
    use gpui::GridPlacement::{Auto, Line};
    let css = r#".g { display: grid; grid-template-areas: "toolbar toolbar" "chart legend" "chart ." }
        .chart { grid-area: chart } .nope { grid-area: nope }"#;
    let loc = |inner: &str| styles(css, "g", inner, None, WIDE)[&3].base.grid_location.clone().unwrap();
    let chart = loc("chart");
    assert_eq!((chart.row.start, chart.row.end), (Line(2), Line(4)));
    assert_eq!((chart.column.start, chart.column.end), (Line(1), Line(2)));
    let nope = loc("nope");
    assert_eq!((nope.row.start, nope.column.end), (Auto, Auto));
    // Outside a grid with areas the name places nothing.
    let outside = styles(css, "", "chart", None, WIDE)[&3].base.grid_location.clone().unwrap();
    assert_eq!(outside.row.start, Auto);
}

#[test]
fn explicit_grid_line_names_place_items() {
    use gpui::GridPlacement::Line;
    let css = r#".g { display: grid; grid-template-columns: [a] 1fr [b] 2fr [c] }
        .item { grid-column: b / c }"#;
    let loc = styles(css, "g", "item", None, WIDE)[&3].base.grid_location.clone().unwrap();
    assert_eq!((loc.column.start, loc.column.end), (Line(2), Line(3)));
}

#[test]
fn intrinsic_width_keywords_are_passed_to_layout() {
    let c = inner(".min { width: min-content }", "min");
    assert_eq!(c.base.size.width, Some(Length::MinContent));
    let c = inner(".max { width: max-content }", "max");
    assert_eq!(c.base.size.width, Some(Length::MaxContent));
}

#[test]
fn fit_content_width_stops_stretching() {
    let fit = ".fit { width: fit-content }";
    let in_grid = styles(
        &format!("{fit} .p {{ display: grid }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(in_grid[&3].base.justify_self, Some(gpui::AlignItems::Start));
    let in_column = styles(
        &format!("{fit} .p {{ display: flex; flex-direction: column }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(in_column[&3].base.align_self, Some(gpui::AlignItems::Start));
    let centered = styles(
        &format!("{fit} .p {{ display: flex; flex-direction: column; align-items: center }}"),
        "p",
        "fit",
        None,
        WIDE,
    );
    assert_eq!(centered[&3].base.align_self, None, "already not stretched");
    let in_flow = styles(fit, "p", "fit", None, WIDE);
    assert!(in_flow[&3].fit_block);
}

#[test]
fn static_ignores_insets_and_one_clipped_axis_clips_both() {
    let c = inner(
        ".a { position: absolute; left: 100% } .s { position: static } .o { overflow-y: hidden }",
        "a s o",
    );
    assert_eq!(c.base.inset.left, None);
    assert_eq!(c.base.overflow.x, Some(gpui::Overflow::Scroll));
}

#[test]
fn small_and_dynamic_viewport_units_are_the_window() {
    let c = inner(
        ".s { min-height: 100svh; height: 50dvh; width: 10lvw }",
        "s",
    );
    assert_eq!(c.base.min_size.height, pxl(768.0));
    assert_eq!(c.base.size.height, pxl(384.0));
    assert_eq!(c.base.size.width, pxl(102.4));
}

#[test]
fn calc_of_only_percentages_is_a_percentage() {
    // Tailwind v4's `-translate-y-1/2`.
    let c = inner(
        ".t { --y: calc(calc(1 / 2 * 100%) * -1); translate: 0 var(--y) }",
        "t",
    );
    assert_eq!(
        c.base.translate.map(|t| t.y),
        Some(DefiniteLength::Fraction(-0.5))
    );
}

#[test]
fn before_and_after_boxes_cascade_from_their_element() {
    use crate::css::Pseudo;
    use crate::css::cascade::pseudo_id;
    // Tailwind's `after:absolute` (content via its @property default), vaul's drawer `::after`,
    // and a `::before` whose `content: none` makes no box.
    let css = r#"
      @property --tw-content { syntax: "*"; inherits: false; initial-value: ""; }
      .o { color: red }
      .t { background-color: rgb(0, 0, 255) }
      .t::after { content: var(--tw-content); position: absolute; width: 10px; background: inherit }
      [data-vaul-drawer]::after { content: ''; background: inherit }
      .t::before { content: none }
      .t::placeholder { color: blue }
    "#;
    let out = styles(css, "o", "t", None, WIDE);
    let after = &out[&pseudo_id(3, Pseudo::After)];
    assert_eq!(out[&3].placeholder.as_ref().map(|p| p.color), Some(rgb(0.0, 0.0, 1.0).unwrap()));
    assert_eq!(out[&3].placeholder.as_ref().and_then(|p| p.opacity), None, "a rule that sets a color is not dimmed");
    assert_eq!(out[&1].placeholder, None);
    assert_eq!(after.content.as_deref(), Some(""));
    assert_eq!(after.base.position, Some(gpui::Position::Absolute));
    assert_eq!(after.base.size.width, pxl(10.0));
    assert_eq!(
        after.color,
        rgb(1.0, 0.0, 0.0).unwrap(),
        "inherits from its element"
    );
    let bg = fill_color(&after.base.background);
    assert_eq!(
        bg,
        rgb(0.0, 0.0, 1.0),
        "background: inherit takes the element's"
    );
    assert!(!out.contains_key(&pseudo_id(3, Pseudo::Before)));
    // The element itself is untouched.
    assert_ne!(out[&3].base.position, Some(gpui::Position::Absolute));
}

#[test]
fn table_properties_are_kept() {
    use crate::css::props::VAlign;
    let c = inner(".c { border-collapse: collapse; table-layout: fixed; vertical-align: bottom }", "c");
    assert_eq!((c.table.collapse, c.table.fixed, c.table.valign), (Some(true), true, Some(VAlign::Bottom)));
    let c = inner(".c { border-spacing: 6px 2px }", "c");
    assert_eq!(c.table.spacing, Some((6.0, 2.0)));
}

#[test]
fn order_is_kept_per_item() {
    assert_eq!(inner(".c { order: -1 }", "c").order, -1);
    assert_eq!(inner(".c { order: 9999 }", "c").order, 9999);
}

#[test]
fn grid_auto_flow_maps_to_taffy_flows() {
    use gpui::GridAutoFlow;
    let flow = |css: &str| inner(css, "c").base.grid_auto_flow;
    assert_eq!(flow(".c { grid-auto-flow: column }"), Some(GridAutoFlow::Column));
    assert_eq!(flow(".c { grid-auto-flow: dense }"), Some(GridAutoFlow::RowDense));
    assert_eq!(flow(".c { grid-auto-flow: column dense }"), Some(GridAutoFlow::ColumnDense));
}

/// Base UI's progress indicator sets `height: inherit` over `h-full`; it fills its track.
#[test]
fn inherited_height_fills_the_parent() {
    let s = styles(".i { height: 0 }", "", "i", Some("height: inherit"), WIDE);
    assert_eq!(s[&3].base.size.height, Some(gpui::relative(1.).into()));
}

#[test]
fn editable_content_is_read_write() {
    let sheet = Stylesheet::parse("p:read-write { margin-left: 4px } p:read-only { margin-left: 3px }").unwrap();
    let mut tree = Tree::default();
    let editable = |v: &str| Props { attrs: [("contenteditable".to_string(), v.to_string())].into(), ..Default::default() };
    // <div contenteditable><p/><span contenteditable=false><p/></span></div><p/>
    tree.apply(Op::El(2, "div".into(), editable("true")));
    tree.apply(Op::El(3, "p".into(), Props::default()));
    tree.apply(Op::El(4, "span".into(), editable("false")));
    tree.apply(Op::El(5, "p".into(), Props::default()));
    tree.apply(Op::El(6, "p".into(), Props::default()));
    for (parent, child) in [(BODY, 2), (2, 3), (2, 4), (4, 5), (BODY, 6)] {
        tree.apply(Op::Append(parent, child));
    }
    let out = compute(&tree, &sheet, &WIDE, &|_| Some(0.5));
    let l = |p: f32| Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(p)))));
    let left = |id: u64| out[&id].base.margin.left;
    assert_eq!([left(3), left(5), left(6)], [l(4.0), l(3.0), l(3.0)]);
}

#[test]
fn display_gives_table_roles() {
    use crate::css::props::TableRole;
    let role = |d: &str| inner(&format!(".t {{ display: {d} }}"), "t").table.role;
    assert_eq!(
        ["table", "inline-table", "table-row-group", "table-row", "table-cell", "block"].map(role),
        [Some(TableRole::Table), Some(TableRole::Table), Some(TableRole::RowGroup), Some(TableRole::Row), Some(TableRole::Cell), None]
    );
}
