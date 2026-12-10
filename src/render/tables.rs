use gpui::{
    AbsoluteLength, AnyElement, DefiniteLength, InteractiveElement, IntoElement, Length,
    ParentElement, Styled, div, px,
};

use crate::css::cascade::Computed;
use crate::css::props::{Disp, REM, TableRole};

use super::Root;

/// The end of each row's group, in one linear pass: `ends[r]` is just past the run of rows
/// sharing `groups[r]`. (Scanning forward from every row made a 10k-row group quadratic.)
fn table_group_ends(groups: &[Option<u64>]) -> Vec<usize> {
    let mut ends = vec![0; groups.len()];
    for r in (0..groups.len()).rev() {
        ends[r] = if r + 1 < groups.len() && groups[r + 1] == groups[r] { ends[r + 1] } else { r + 1 };
    }
    ends
}

/// Each cell's (cell, row node, row, column, colspan, rowspan), past the cells spanning down
/// from rows above. `group_ends[r]` is the end of `r`'s row group: a `rowspan` of 0 spans to
/// there, and any rowspan is clipped there, as browsers clip spans at the group boundary.
fn place_table_cells(
    rows: &[u64],
    cells: &[Vec<(u64, u16, u16)>],
    group_ends: &[usize],
) -> Vec<(u64, u64, usize, usize, usize, usize)> {
    let mut taken: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
    let mut placed = Vec::new();
    for (r, (&row, row_cells)) in rows.iter().zip(cells).enumerate() {
        let end = group_ends[r].min(rows.len()).max(r + 1);
        let mut col = 0;
        for &(cell, colspan, rowspan) in row_cells {
            while taken[r].get(col).copied().unwrap_or(false) {
                col += 1;
            }
            let cs = (colspan as usize).max(1);
            let rs = if rowspan == 0 { end - r } else { (rowspan as usize).min(end - r).max(1) };
            for line in &mut taken[r..r + rs] {
                if line.len() < col + cs {
                    line.resize(col + cs, false);
                }
                line[col..col + cs].fill(true);
            }
            placed.push((cell, row, r, col, cs, rs));
            col += cs;
        }
    }
    placed
}

impl Root {
    /// A `<table>` as a grid with one track per column: `auto` sizes columns by content like table
    /// layout does, and a cell's percent or px width sizes its whole column (the `max-w-0 w-2/3`
    /// truncating-column trick included). Rows have no box of their
    /// own: their border and background go on each cell. A cell's `colspan`/`rowspan` spans its
    /// grid area (`rowspan="0"` to its row group's end; spans never cross the group boundary).
    /// shortcut: row hover styles don't apply.
    pub(super) fn table(&self, id: u64, c: &Computed) -> AnyElement {
        use gpui::{GridLocation, GridPlacement, GridTrack};
        let shown = |id: &u64| self.styles.get(id).is_some_and(|c| c.disp != Disp::None);
        let kids = |id: u64| self.tree.get(id).children.iter().copied().filter(shown);
        // By tag, or by `display` (a `display: table` div's `table-row`s).
        let role = |id: u64| match self.tree.get(id).tag.as_str() {
            "tr" => Some(TableRole::Row),
            "thead" | "tbody" | "tfoot" => Some(TableRole::RowGroup),
            "td" | "th" => Some(TableRole::Cell),
            _ => self.styles.get(&id).and_then(|c| c.table.role),
        };
        let mut rows: Vec<u64> = kids(id)
            .flat_map(|ch| match role(ch) {
                Some(TableRole::Row) => vec![ch],
                Some(TableRole::RowGroup) => kids(ch).filter(|&r| role(r) == Some(TableRole::Row)).collect(),
                _ => vec![],
            })
            .collect();
        // Cells right in the table make one row, as CSS wraps them in an anonymous one.
        // shortcut: only when the table has no rows of its own.
        if rows.is_empty() && kids(id).any(|ch| role(ch) == Some(TableRole::Cell)) {
            rows.push(id);
        }
        let attr = |cell: u64, name: &str| {
            let attrs = &self.tree.get(cell).props.attrs;
            attrs.get(name).and_then(|n| n.trim().parse().ok()).unwrap_or(1u16)
        };
        // Each row's cells with their spans (a `rowspan` of 0 kept: it spans to its group's end).
        let rows_cells: Vec<Vec<(u64, u16, u16)>> = rows
            .iter()
            .map(|&row| kids(row).map(|cell| (cell, attr(cell, "colspan"), attr(cell, "rowspan"))).collect())
            .collect();
        // A span never crosses its row group: `thead`/`tbody`/`tfoot` rows end at their group's
        // end, and rows right in the table share one implicit group.
        let group = |row: u64| {
            self.tree
                .get(row)
                .parent
                .filter(|&p| p != id && role(p) == Some(TableRole::RowGroup))
        };
        let groups: Vec<Option<u64>> = rows.iter().map(|&row| group(row)).collect();
        let group_ends = table_group_ends(&groups);
        // Each cell's row and column, past the cells spanning down from rows above.
        let cells = place_table_cells(&rows, &rows_cells, &group_ends);
        let cols = cells.iter().map(|&(_, _, _, col, cs, _)| col + cs).max().unwrap_or(1).max(1);
        // Inherited, as `border-collapse` and `border-spacing` are.
        let up = || {
            std::iter::successors(Some(id), |&n| self.tree.get(n).parent).filter_map(|n| self.styles.get(&n))
        };
        let collapse = up().find_map(|s| s.table.collapse).unwrap_or(false);
        let spacing = match collapse {
            true => (0.0, 0.0),
            false => up().find_map(|s| s.table.spacing).unwrap_or((0.0, 0.0)),
        };
        // `table-layout: fixed` with a width: the first row's widths make the columns, the rest
        // share what is left, and content never widens them.
        let fixed = c.table.fixed && c.base.size.width.is_some_and(|w| w != Length::Auto);
        let mut tracks = vec![if fixed { GridTrack::Fr(1.0) } else { GridTrack::Auto }; cols];
        for &(cell, _, r, col, cs, _) in &cells {
            if fixed && r > 0 {
                continue;
            }
            let width = match self.styles[&cell].base.size.width {
                // Grows toward its share as space allows; tables squeeze percent columns rather
                // than overflow, and they never set the table's min width.
                Some(Length::Definite(DefiniteLength::Fraction(f))) if fixed => Some(GridTrack::Percent(f)),
                Some(Length::Definite(DefiniteLength::Fraction(f))) => Some(GridTrack::MinMax(
                    Box::new(GridTrack::Length(px(0.0).into())),
                    Box::new(GridTrack::Percent(f)),
                )),
                Some(Length::Definite(DefiniteLength::Absolute(a))) => Some(GridTrack::Length(a)),
                _ => None,
            };
            if let (1, Some(w)) = (cs, width) {
                tracks[col] = w;
            }
        }
        // A table wider than its fixed-width columns (`w-full` over TanStack's column sizes) grows
        // them past those widths as auto table layout does: first those whose content is wider
        // (a long description), then all of them.
        if !fixed
            && c.base.size.width.is_some_and(|w| w != Length::Auto)
            && tracks.iter().all(|t| matches!(t, GridTrack::Length(_)))
        {
            for t in &mut tracks {
                *t = GridTrack::MinMax(Box::new(t.clone()), Box::new(GridTrack::Auto));
            }
        }
        let mut el = self.boxed(id, c);
        let s = el.style();
        s.display = Some(gpui::Display::Grid);
        s.grid_template_columns = Some(tracks);
        s.grid_table_columns = Some(true);
        if spacing != (0.0, 0.0) {
            // shortcut: the spacing replaces any padding of the table's own.
            let (h, v) = (px(spacing.0), px(spacing.1));
            s.gap = gpui::SizeRefinement { width: Some(h.into()), height: Some(v.into()) };
            s.padding = gpui::EdgesRefinement { top: Some(v.into()), bottom: Some(v.into()), left: Some(h.into()), right: Some(h.into()) };
        }
        // A caption spans the table above its rows (MUI X Charts' tooltip titles its rows so).
        // shortcut: `caption-side: bottom` is drawn on top too.
        let mut first_row = 1;
        for caption in kids(id).filter(|&k| self.tree.get(k).tag == "caption") {
            if let Some(built) = self.build(caption) {
                let mut wrap = div().child(built);
                wrap.style().grid_location = Some(GridLocation {
                    row: GridPlacement::Line(first_row)..GridPlacement::Auto,
                    column: GridPlacement::Line(1)..GridPlacement::Line(-1),
                });
                // Not spaced from the rows: the spacing is between cells.
                if spacing.1 > 0.0 {
                    wrap.style().margin.bottom = Some(px(-spacing.1).into());
                }
                el = el.child(wrap);
                first_row += 1;
            }
        }
        for (cell, row, r, col, cs, rs) in cells {
            let Some(built) = self.table_cell(cell) else {
                continue;
            };
            let rs_ = &self.styles[&row].base;
            // A row shows its group's background through it (shadcn's `thead` is `bg-muted`).
            let group = self.tree.get(row).parent.filter(|&p| p != id);
            let background = rs_.background.clone().or_else(|| {
                group.and_then(|g| self.styles.get(&g)?.base.background.clone())
            });
            let mut wrap = div().flex().flex_col().child(built);
            let s = wrap.style();
            s.grid_location = Some(GridLocation {
                row: GridPlacement::Line(first_row + r as i16)..GridPlacement::Span(rs as u16),
                column: GridPlacement::Line(col as i16 + 1)..GridPlacement::Span(cs as u16),
            });
            s.background = background;
            s.border_widths = rs_.border_widths.clone();
            s.border_color = rs_.border_color;
            // Collapsed borders: each cell overlaps the borders of those before it.
            if collapse {
                let width = |w: Option<AbsoluteLength>| w.map_or(0.0, |w| f32::from(w.to_pixels(px(REM))));
                let own = &self.styles[&cell].base.border_widths;
                if col > 0 {
                    s.margin.left = Some(px(-width(own.left)).into());
                }
                if r > 0 {
                    s.margin.top = Some(px(-width(own.top)).into());
                }
            }
            // Percent columns may be squeezed below their content (which then truncates);
            // other columns are never narrower than their content, as in table layout.
            if fixed
                || matches!(
                    self.styles[&cell].base.size.width,
                    Some(Length::Definite(DefiniteLength::Fraction(_)))
                )
            {
                s.min_size.width = Some(px(0.0).into());
            }
            el = el.child(wrap);
        }
        el.into_any_element()
    }

    /// A `<td>`/`<th>` filling its column and row, its content placed by `vertical-align` (the
    /// cell's, else its row's or row group's: `middle` by default).
    /// shortcut: the content is laid out as block flow even if the cell sets `display: flex`.
    fn table_cell(&self, id: u64) -> Option<AnyElement> {
        use crate::css::props::VAlign;
        let c = self.styles.get(&id)?;
        let valign = std::iter::successors(Some(id), |&n| self.tree.get(n).parent)
            .take(3)
            .find_map(|n| self.styles.get(&n)?.table.valign)
            .unwrap_or(VAlign::Middle);
        let mut el = self.boxed(id, c);
        let s = el.style();
        s.size.width = None;
        s.min_size.width = None;
        s.max_size.width = None;
        s.flex_grow = Some(1.0);
        s.display = Some(gpui::Display::Flex);
        s.flex_direction = Some(gpui::FlexDirection::Column);
        s.justify_content = Some(match valign {
            VAlign::Middle => gpui::JustifyContent::Center,
            VAlign::Bottom => gpui::JustifyContent::FlexEnd,
            _ => gpui::JustifyContent::FlexStart,
        });
        let content = self.children(div().id(("cell", id)), id, Disp::Block);
        Some(el.child(content).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_cells_place_past_rowspans_from_above() {
        // The css-lab fixture: a colspan-2 and a rowspan-2 in the first row, then plain cells
        // that must skip the slot the rowspan holds in the second row.
        let rows = [10, 11, 12];
        let cells = vec![
            vec![(1, 2, 1), (2, 1, 2)],
            vec![(3, 1, 1), (4, 1, 1)],
            vec![(5, 1, 1), (6, 2, 1)],
        ];
        assert_eq!(
            place_table_cells(&rows, &cells, &[3, 3, 3]),
            [
                (1, 10, 0, 0, 2, 1),
                (2, 10, 0, 2, 1, 2),
                (3, 11, 1, 0, 1, 1),
                (4, 11, 1, 1, 1, 1),
                (5, 12, 2, 0, 1, 1),
                (6, 12, 2, 1, 2, 1),
            ]
        );
    }

    #[test]
    fn rowspan_zero_spans_to_its_row_group_end_and_spans_clip_there() {
        // Two groups: the head's one row, then three body rows. The head cell's rowspan 5
        // clips to its single row, so the body's first cell still starts in column 0.
        let rows = [10, 11, 12, 13];
        let cells = vec![
            vec![(1, 1, 5)],
            vec![(2, 1, 0), (3, 1, 1)],
            vec![(4, 1, 1)],
            vec![(5, 1, 1)],
        ];
        assert_eq!(
            place_table_cells(&rows, &cells, &[1, 4, 4, 4]),
            [
                (1, 10, 0, 0, 1, 1),
                (2, 11, 1, 0, 1, 3),
                (3, 11, 1, 1, 1, 1),
                (4, 12, 2, 1, 1, 1),
                (5, 13, 3, 1, 1, 1),
            ]
        );
        // A colspan of 0 is one column, as an unparseable span is.
        let cells = vec![vec![(1, 0, 1), (2, 1, 1)]];
        assert_eq!(
            place_table_cells(&[10], &cells, &[1]),
            [(1, 10, 0, 0, 1, 1), (2, 10, 0, 1, 1, 1)]
        );
    }

    #[test]
    fn table_group_ends_are_the_end_of_each_rows_group_run() {
        assert_eq!(table_group_ends(&[]), Vec::<usize>::new());
        assert_eq!(table_group_ends(&[None]), [1]);
        // Runs share their end; a group that resumes after another is a new run.
        assert_eq!(
            table_group_ends(&[Some(1), Some(1), None, None, Some(2), Some(1)]),
            [2, 2, 4, 4, 5, 6]
        );
        // One large group: every row ends at the same place (and this stays a single pass).
        let groups = vec![Some(7); 10_000];
        assert!(table_group_ends(&groups).iter().all(|&end| end == 10_000));
    }
}
