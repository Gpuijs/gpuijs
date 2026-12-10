//! HTML dimension attributes as presentational hints.

use gpui::{AbsoluteLength, DefiniteLength, StyleRefinement, px};

use crate::tree::Node;

pub(super) struct ImageDimensions {
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
}

impl ImageDimensions {
    pub(super) fn from_node(node: &Node) -> Option<Self> {
        if node.tag != "img" {
            return None;
        }
        let width = node.props.attrs.get("width").and_then(|s| dimension(s));
        let height = node.props.attrs.get("height").and_then(|s| dimension(s));
        (width.is_some() || height.is_some()).then_some(Self { width, height })
    }

    pub(super) fn apply(&self, style: &mut StyleRefinement, zoom: f32) {
        let scaled = |length| match length {
            DefiniteLength::Absolute(AbsoluteLength::Pixels(pixels)) => (pixels * zoom).into(),
            other => other,
        };
        style.size.width = style.size.width.or_else(|| self.width.map(|length| scaled(length).into()));
        style.size.height = style.size.height.or_else(|| self.height.map(|length| scaled(length).into()));

        // The two lengths provide `auto width / height` until the image has a natural ratio.
        if style.aspect_ratio_from_image.is_none()
            && let (Some(width), Some(height)) = (self.width, self.height)
            && let (DefiniteLength::Absolute(AbsoluteLength::Pixels(width)),
                DefiniteLength::Absolute(AbsoluteLength::Pixels(height))) = (width, height)
        {
            let ratio = width / height;
            if ratio.is_finite() && ratio > 0.0 {
                style.aspect_ratio = Some(ratio);
                style.aspect_ratio_from_image = Some(true);
            }
        }
    }
}

/// HTML dimension parsing consumes a leading unsigned decimal and an optional percent sign.
fn dimension(input: &str) -> Option<DefiniteLength> {
    let input = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let mut end = input.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    if input.as_bytes().get(end) == Some(&b'.') {
        end += 1;
        end += input[end..].bytes().take_while(u8::is_ascii_digit).count();
    }
    let value: f32 = input[..end].parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let length = if input.as_bytes().get(end) == Some(&b'%') {
        DefiniteLength::Fraction(value / 100.0)
    } else {
        px(value).into()
    };
    Some(length)
}
