use gpui::{
    AbsoluteLength, AlignContent, AlignItems, AlignSelf, CursorStyle, DefiniteLength, Display,
    GridLocation, GridPlacement, GridTrack, JustifyContent, Length, Overflow, px,
};
use lightningcss::properties::align::{
    AlignContent as CssAlignContent, AlignItems as CssAlignItems, AlignSelf as CssAlignSelf,
    ContentDistribution, ContentPosition, GapValue, JustifyContent as CssJustify, JustifyItems,
    JustifySelf, SelfPosition,
};
use lightningcss::properties::display::{
    Display as CssDisplay, DisplayInside, DisplayKeyword, DisplayOutside,
};
use lightningcss::properties::grid::{
    GridLine, GridTemplateAreas, RepeatCount, TrackBreadth, TrackListItem, TrackSize, TrackSizing,
};
use lightningcss::properties::overflow::OverflowKeyword;
use lightningcss::properties::size::{MaxSize, Size};
use lightningcss::properties::ui::CursorKeyword;
use lightningcss::values::length::LengthPercentageOrAuto;

use crate::css::warn_once;

use super::Lp;
use super::{Builder, Disp, GridAreas, GridLineNames, TableRole};

/// CSS `zoom`: a positive number or percentage.
pub(super) fn parse_zoom(text: &str) -> Option<f32> {
    let text = text.trim();
    let zoom = if let Some(percent) = text.strip_suffix('%') {
        percent.trim().parse::<f32>().ok()? / 100.0
    } else {
        text.parse::<f32>().ok()?
    };
    (zoom.is_finite() && zoom > 0.0).then_some(zoom)
}

fn self_position(v: &SelfPosition) -> AlignItems {
    match v {
        SelfPosition::Center => AlignItems::Center,
        SelfPosition::Start | SelfPosition::SelfStart => AlignItems::Start,
        SelfPosition::End | SelfPosition::SelfEnd => AlignItems::End,
        SelfPosition::FlexStart => AlignItems::FlexStart,
        SelfPosition::FlexEnd => AlignItems::FlexEnd,
    }
}

pub(super) fn align_items(a: &CssAlignItems) -> Option<AlignItems> {
    Some(match a {
        CssAlignItems::Normal | CssAlignItems::Stretch => AlignItems::Stretch,
        CssAlignItems::BaselinePosition(_) => AlignItems::Baseline,
        CssAlignItems::SelfPosition { value, .. } => self_position(value),
    })
}

pub(super) fn align_self(a: &CssAlignSelf) -> Option<AlignSelf> {
    Some(match a {
        CssAlignSelf::Auto | CssAlignSelf::Normal => return None,
        CssAlignSelf::Stretch => AlignSelf::Stretch,
        CssAlignSelf::BaselinePosition(_) => AlignSelf::Baseline,
        CssAlignSelf::SelfPosition { value, .. } => self_position(value),
    })
}

fn content_position(v: &ContentPosition) -> AlignContent {
    match v {
        ContentPosition::Center => AlignContent::Center,
        ContentPosition::Start => AlignContent::Start,
        ContentPosition::End => AlignContent::End,
        ContentPosition::FlexStart => AlignContent::FlexStart,
        ContentPosition::FlexEnd => AlignContent::FlexEnd,
    }
}

fn content_distribution(v: &ContentDistribution) -> AlignContent {
    match v {
        ContentDistribution::SpaceBetween => AlignContent::SpaceBetween,
        ContentDistribution::SpaceAround => AlignContent::SpaceAround,
        ContentDistribution::SpaceEvenly => AlignContent::SpaceEvenly,
        ContentDistribution::Stretch => AlignContent::Stretch,
    }
}

pub(super) fn align_content(a: &CssAlignContent) -> Option<AlignContent> {
    match a {
        CssAlignContent::Normal | CssAlignContent::BaselinePosition(_) => None,
        CssAlignContent::ContentDistribution(d) => Some(content_distribution(d)),
        CssAlignContent::ContentPosition { value, .. } => Some(content_position(value)),
    }
}

pub(super) fn justify_content(j: &CssJustify) -> Option<JustifyContent> {
    match j {
        CssJustify::Normal => None,
        CssJustify::ContentDistribution(d) => Some(content_distribution(d)),
        CssJustify::ContentPosition { value, .. } => Some(content_position(value)),
        CssJustify::Left { .. } => Some(JustifyContent::Start),
        CssJustify::Right { .. } => Some(JustifyContent::End),
    }
}

pub(super) fn overflow(o: &OverflowKeyword) -> Overflow {
    match o {
        OverflowKeyword::Visible => Overflow::Visible,
        OverflowKeyword::Hidden | OverflowKeyword::Clip => Overflow::Hidden,
        OverflowKeyword::Scroll | OverflowKeyword::Auto => Overflow::Scroll,
    }
}

pub(super) fn cursor(k: CursorKeyword) -> Option<CursorStyle> {
    Some(match k {
        CursorKeyword::Auto | CursorKeyword::Default => CursorStyle::Arrow,
        CursorKeyword::None => CursorStyle::None,
        CursorKeyword::Pointer => CursorStyle::PointingHand,
        CursorKeyword::Text => CursorStyle::IBeam,
        CursorKeyword::VerticalText => CursorStyle::IBeamCursorForVerticalLayout,
        CursorKeyword::Crosshair => CursorStyle::Crosshair,
        CursorKeyword::ContextMenu => CursorStyle::ContextualMenu,
        CursorKeyword::Alias => CursorStyle::DragLink,
        CursorKeyword::Copy => CursorStyle::DragCopy,
        CursorKeyword::Grab => CursorStyle::OpenHand,
        CursorKeyword::Grabbing => CursorStyle::ClosedHand,
        CursorKeyword::NotAllowed | CursorKeyword::NoDrop => CursorStyle::OperationNotAllowed,
        CursorKeyword::EResize => CursorStyle::ResizeRight,
        CursorKeyword::WResize => CursorStyle::ResizeLeft,
        CursorKeyword::NResize => CursorStyle::ResizeUp,
        CursorKeyword::SResize => CursorStyle::ResizeDown,
        CursorKeyword::EwResize => CursorStyle::ResizeLeftRight,
        CursorKeyword::NsResize => CursorStyle::ResizeUpDown,
        CursorKeyword::NwseResize | CursorKeyword::NwResize | CursorKeyword::SeResize => {
            CursorStyle::ResizeUpLeftDownRight
        }
        CursorKeyword::NeswResize | CursorKeyword::NeResize | CursorKeyword::SwResize => {
            CursorStyle::ResizeUpRightDownLeft
        }
        CursorKeyword::ColResize => CursorStyle::ResizeColumn,
        CursorKeyword::RowResize => CursorStyle::ResizeRow,
        // help, wait, progress, cell, move, all-scroll, zoom-in/out: no native gpui cursor.
        _ => {
            warn_once(
                "cursor keywords without a native cursor (help, wait, move...) show the arrow",
            );
            CursorStyle::Arrow
        }
    })
}

pub(super) fn justify_self(j: &JustifySelf) -> Option<AlignSelf> {
    Some(match j {
        JustifySelf::Auto | JustifySelf::Normal => return None,
        JustifySelf::Stretch => AlignSelf::Stretch,
        JustifySelf::BaselinePosition(_) => AlignSelf::Baseline,
        JustifySelf::SelfPosition { value, .. } => self_position(value),
        JustifySelf::Left { .. } => AlignSelf::Start,
        JustifySelf::Right { .. } => AlignSelf::End,
    })
}

pub(super) fn justify_items(j: &JustifyItems) -> Option<AlignItems> {
    Some(match j {
        JustifyItems::Normal | JustifyItems::Legacy(_) => return None,
        JustifyItems::Stretch => AlignItems::Stretch,
        JustifyItems::BaselinePosition(_) => AlignItems::Baseline,
        JustifyItems::SelfPosition { value, .. } => self_position(value),
        JustifyItems::Left { .. } => AlignItems::Start,
        JustifyItems::Right { .. } => AlignItems::End,
    })
}

/// Each named area's bounding lines, 1-based, ends exclusive as CSS numbers lines.
pub(super) fn grid_areas(a: &GridTemplateAreas) -> Option<GridAreas> {
    let GridTemplateAreas::Areas { columns, areas } = a else {
        return None;
    };
    let columns = (*columns).max(1) as usize;
    let mut out: Vec<(String, [i16; 4])> = Vec::new();
    for (i, name) in areas.iter().enumerate() {
        let Some(name) = name else { continue };
        let (row, col) = ((i / columns) as i16 + 1, (i % columns) as i16 + 1);
        match out.iter_mut().find(|(n, _)| n == name) {
            Some((_, l)) => *l = [l[0].min(row), l[1].max(row + 1), l[2].min(col), l[3].max(col + 1)],
            None => out.push((name.clone(), [row, row + 1, col, col + 1])),
        }
    }
    Some(std::rc::Rc::new(out))
}

pub(super) fn grid_line(l: &GridLine) -> GridPlacement {
    match l {
        GridLine::Line { index, .. } => GridPlacement::Line(*index as i16),
        GridLine::Span { index, .. } => GridPlacement::Span(*index as u16),
        _ => GridPlacement::Auto,
    }
}

impl Builder<'_> {
    pub(super) fn display(&mut self, d: &CssDisplay) {
        self.table.role = match d {
            CssDisplay::Keyword(DisplayKeyword::TableRowGroup | DisplayKeyword::TableHeaderGroup | DisplayKeyword::TableFooterGroup) => {
                Some(TableRole::RowGroup)
            }
            CssDisplay::Keyword(DisplayKeyword::TableRow) => Some(TableRole::Row),
            CssDisplay::Keyword(DisplayKeyword::TableCell) => Some(TableRole::Cell),
            CssDisplay::Pair(pair) if matches!(pair.inside, DisplayInside::Table) => Some(TableRole::Table),
            _ => None,
        };
        let disp = match d {
            CssDisplay::Keyword(DisplayKeyword::None) => Disp::None,
            CssDisplay::Keyword(DisplayKeyword::Contents) => Disp::Contents,
            // Tables are laid out by the renderer from their tags; parts are plain blocks here.
            CssDisplay::Keyword(
                DisplayKeyword::TableRowGroup
                | DisplayKeyword::TableHeaderGroup
                | DisplayKeyword::TableFooterGroup
                | DisplayKeyword::TableRow
                | DisplayKeyword::TableCell
                | DisplayKeyword::TableColumnGroup
                | DisplayKeyword::TableColumn
                | DisplayKeyword::TableCaption,
            ) => Disp::Block,
            CssDisplay::Keyword(k) => {
                warn_once(&format!("display: {k:?}"));
                Disp::Block
            }
            CssDisplay::Pair(pair) => {
                self.list.item = pair.is_list_item;
                let inline = pair.outside == DisplayOutside::Inline;
                match (&pair.inside, inline) {
                    (DisplayInside::Flex(_), false) => Disp::Flex,
                    (DisplayInside::Flex(_), true) => Disp::InlineFlex,
                    // `-webkit-box` today only means line-clamped text: a block of text.
                    (DisplayInside::Box(_), _) => Disp::Block,
                    (DisplayInside::Grid, false) => Disp::Grid,
                    (DisplayInside::Grid, true) => Disp::InlineGrid,
                    (DisplayInside::FlowRoot | DisplayInside::Table, true) => Disp::InlineBlock,
                    (_, true) => Disp::Inline,
                    (_, false) => Disp::Block,
                }
            }
        };
        self.disp = disp;
        self.s.display = Some(match disp {
            Disp::Flex | Disp::InlineFlex => Display::Flex,
            Disp::Grid | Disp::InlineGrid => Display::Grid,
            Disp::None => Display::None,
            _ => Display::Block,
        });
    }

    pub(super) fn lpa(&self, v: &LengthPercentageOrAuto) -> Option<Length> {
        match v {
            LengthPercentageOrAuto::Auto => Some(Length::Auto),
            LengthPercentageOrAuto::LengthPercentage(l) => self.definite(l).map(Length::Definite),
        }
    }

    pub(super) fn lpa_definite(&self, v: &LengthPercentageOrAuto) -> Option<DefiniteLength> {
        match v {
            LengthPercentageOrAuto::Auto => Some(px(0.0).into()),
            LengthPercentageOrAuto::LengthPercentage(l) => self.definite(l),
        }
    }

    pub(super) fn size(&self, v: &Size) -> Option<Length> {
        match v {
            Size::Auto => Some(Length::Auto),
            Size::LengthPercentage(l) => self.definite(l).map(Length::Definite),
            Size::Stretch(_) => Some(Length::Definite(DefiniteLength::Fraction(1.0))),
            Size::MinContent(_) => Some(Length::MinContent),
            Size::MaxContent(_) => Some(Length::MaxContent),
            // fit-content remains auto plus no stretching; see `fit_width`.
            Size::FitContent(_) | Size::FitContentFunction(_) => Some(Length::Auto),
            other => {
                warn_once(&format!("size {other:?} (treated as auto)"));
                Some(Length::Auto)
            }
        }
    }

    pub(super) fn max_size(&self, v: &MaxSize) -> Option<Length> {
        match v {
            MaxSize::None => Some(Length::Auto),
            MaxSize::LengthPercentage(l) => self.definite(l).map(Length::Definite),
            other => {
                warn_once(&format!("max size {other:?} (treated as none)"));
                Some(Length::Auto)
            }
        }
    }

    pub(super) fn gap(&self, g: &GapValue) -> Option<DefiniteLength> {
        match g {
            GapValue::Normal => Some(px(0.0).into()),
            GapValue::LengthPercentage(l) => self.definite(l),
        }
    }

    /// Explicit line names of a template as (name, 1-based line number). Line names inside
    /// repeat() are not expanded: their repetition count can depend on the container's size.
    pub(super) fn grid_line_names(&self, t: &TrackSizing) -> Option<GridLineNames> {
        let TrackSizing::TrackList(list) = t else {
            return None;
        };
        let mut out = Vec::new();
        let mut line = 1i16;
        for (i, item) in list.items.iter().enumerate() {
            if let Some(names) = list.line_names.get(i) {
                out.extend(names.iter().map(|n| (n.0.to_string(), line)));
            }
            line += match item {
                TrackListItem::TrackSize(_) => 1,
                TrackListItem::TrackRepeat(r) => match r.count {
                    RepeatCount::Number(n) => (n as i16).saturating_mul(r.track_sizes.len() as i16),
                    // An auto repetition's line positions depend on the laid-out repetition count.
                    RepeatCount::AutoFill | RepeatCount::AutoFit => 1,
                },
            };
        }
        if let Some(names) = list.line_names.get(list.items.len()) {
            out.extend(names.iter().map(|n| (n.0.to_string(), line)));
        }
        (!out.is_empty()).then_some(std::rc::Rc::new(out))
    }

    pub(super) fn grid_template(&self, t: &TrackSizing) -> Option<Vec<GridTrack>> {
        let TrackSizing::TrackList(list) = t else {
            return None;
        };
        let mut tracks = Vec::new();
        for item in &list.items {
            tracks.push(match item {
                TrackListItem::TrackSize(t) => self.track(t),
                TrackListItem::TrackRepeat(r) => match r.count {
                    RepeatCount::Number(n) => GridTrack::Repeat(
                        n as u16,
                        r.track_sizes.iter().map(|t| self.track(t)).collect(),
                    ),
                    RepeatCount::AutoFill | RepeatCount::AutoFit => GridTrack::RepeatAuto(
                        r.count == RepeatCount::AutoFit,
                        r.track_sizes.iter().map(|t| self.track(t)).collect(),
                    ),
                },
            });
        }
        Some(tracks)
    }

    pub(super) fn track(&self, t: &TrackSize) -> GridTrack {
        match t {
            TrackSize::TrackBreadth(b) => self.breadth(b),
            TrackSize::MinMax { min, max } => {
                GridTrack::MinMax(Box::new(self.breadth(min)), Box::new(self.breadth(max)))
            }
            TrackSize::FitContent(l) => match self.lp(l) {
                Some(Lp::Px(v)) => GridTrack::FitContent(AbsoluteLength::Pixels(px(v))),
                _ => GridTrack::Auto,
            },
        }
    }

    fn breadth(&self, b: &TrackBreadth) -> GridTrack {
        match b {
            TrackBreadth::Length(l) => match self.lp_exact(l) {
                Some(Lp::Px(v)) => GridTrack::Length(AbsoluteLength::Pixels(px(v))),
                Some(Lp::Fraction(f)) => GridTrack::Percent(f),
                None => match self.definite(l) {
                    Some(DefiniteLength::Expr(e)) => GridTrack::Calc(e),
                    Some(DefiniteLength::Calc(f, p)) => GridTrack::Calc(gpui::CalcExpr::new(&[0.0, f, f32::from(p)])),
                    _ => GridTrack::Auto,
                },
            },
            TrackBreadth::Flex(f) => GridTrack::Fr(*f),
            TrackBreadth::MinContent => GridTrack::MinContent,
            TrackBreadth::MaxContent => GridTrack::MaxContent,
            TrackBreadth::Auto => GridTrack::Auto,
        }
    }

    pub(super) fn grid_location(&mut self) -> &mut GridLocation {
        self.s.grid_location.get_or_insert_with(Default::default)
    }

    /// A placement, with an area's name resolved to the parent's line on `side` (an index into
    /// `GridAreas`' lines). shortcut: names of explicit lines (`[main-start]`) aren't known.
    pub(super) fn grid_line(&self, l: &GridLine, side: usize) -> GridPlacement {
        let GridLine::Area { name } = l else {
            return grid_line(l);
        };
        let lines = if side >= 2 { &self.parent_column_lines } else { &self.parent_row_lines };
        if let Some((_, line)) = lines.iter().flat_map(|a| a.iter()).find(|(n, _)| n == name.0.as_ref()) {
            return GridPlacement::Line(*line);
        }
        let area = self.parent_areas.iter().flat_map(|a| a.iter());
        area.clone()
            .find(|(n, _)| n == name.0.as_ref())
            .map_or(GridPlacement::Auto, |(_, lines)| GridPlacement::Line(lines[side]))
    }
}
