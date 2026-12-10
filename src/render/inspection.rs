//! Explicit CSSOM reads requested by the JS runtime.

use std::io::Write;

use gpui::{App, Position, WeakEntity, Window};
use lightningcss::properties::overflow::OverflowKeyword;
use serde_json::json;

use crate::css::cascade::substitute;
use crate::css::props::Disp;
use crate::css::{Env, inspect_media};
use crate::protocol::Inspection;
use crate::tree::{BODY, HTML};

use super::layers::has_transform;
use super::range_geometry::write_geometry;
use super::{Root, dark_appearance};

pub(super) fn environment(window: &Window) -> Env {
    let size = window.viewport_size();
    Env {
        width: size.width.into(),
        height: size.height.into(),
        dark: dark_appearance(window.appearance()),
        scale: window.scale_factor(),
    }
}

fn overflow_name(overflow: OverflowKeyword) -> &'static str {
    match overflow {
        OverflowKeyword::Visible => "visible",
        OverflowKeyword::Hidden => "hidden",
        OverflowKeyword::Clip => "clip",
        OverflowKeyword::Scroll => "scroll",
        OverflowKeyword::Auto => "auto",
    }
}

impl Root {
    fn offset_box(&self, id: u64) -> Option<(Option<u64>, f32)> {
        let node = self.tree.nodes.get(&id)?;
        let style = self.styles.get(&id)?;
        let resolved = self.target(id, style);
        if matches!(style.disp, Disp::None | Disp::Contents)
            || resolved.display == Some(gpui::Display::None)
        {
            return None;
        }
        let is_fixed = style.fixed;
        let is_static = resolved.position.is_none();
        let mut parent = None;
        let mut ancestor = node.parent;
        while let Some(a) = ancestor {
            let node = self.tree.nodes.get(&a)?;
            let computed = self.styles.get(&a)?;
            let resolved = self.target(a, computed);
            if computed.disp == Disp::None || resolved.display == Some(gpui::Display::None) {
                return None;
            }
            if parent.is_none() && computed.disp != Disp::Contents && !matches!(id, HTML | BODY) {
                let eligible = if is_fixed {
                    has_transform(resolved)
                } else {
                    a == BODY
                        || resolved.position.is_some()
                        || has_transform(resolved)
                        || computed.zoom != style.zoom
                        || (is_static && matches!(node.tag.as_str(), "table" | "td" | "th"))
                };
                if eligible {
                    parent = Some(a);
                }
            }
            ancestor = node.parent;
        }
        Some((parent, style.zoom))
    }

    pub(super) fn inspect(
        this: &WeakEntity<Self>,
        request: Inspection,
        window: &mut Window,
        cx: &mut App,
    ) {
        match request {
            Inspection::Range { parts } => return Self::inspect_range(this, parts, window, cx),
            Inspection::Caret { point } => return Self::inspect_caret(this, point, window, cx),
            Inspection::CaretRect { id, offset } => {
                if this.upgrade().is_some_and(|root| !root.read(cx).can_reuse_layout(window)) {
                    window.draw_settled(cx).clear();
                }
                let _ = this.update(cx, |root, cx| {
                    let rect = root
                        .inputs
                        .get(&id)
                        .and_then(|input| input.entity.read(cx).caret_rect(offset));
                    write_geometry(
                        root,
                        json!(rect.map(|rect| [
                            f32::from(rect.left()),
                            f32::from(rect.top()),
                            f32::from(rect.size.width),
                            f32::from(rect.size.height),
                        ])),
                    );
                });
                return;
            }
            _ => {}
        }
        let env = environment(window);
        let reads_offsets = matches!(request, Inspection::Style { offset: true, .. });
        if matches!(request, Inspection::Style { .. })
            && this
                .read_with(cx, |root, _| root.dirty || root.env != Some(env))
                .unwrap_or(false)
        {
            window.draw_settled(cx).clear();
        }
        let _ = this.update(cx, |root, _| {
            let value = match request {
                Inspection::Range { .. }
                | Inspection::Caret { .. }
                | Inspection::CaretRect { .. } => unreachable!(),
                Inspection::Media { query } => {
                    let (media, matches) = inspect_media(&query, &env);
                    json!({ "media": media, "matches": matches })
                }
                Inspection::Style {
                    id, offset: true, ..
                } => match root.offset_box(id) {
                    Some((parent, zoom)) => {
                        json!({ "parent": parent, "hasBox": true, "zoom": zoom })
                    }
                    None => json!({ "parent": null, "hasBox": false, "zoom": 1 }),
                },
                Inspection::Style { id, custom, .. } => {
                    root.styles
                        .get(&id)
                        .map_or(serde_json::Value::Null, |style| {
                            if let Some(name) = custom {
                                let lookup = |name: &str| style.vars.get(name).map(String::as_str);
                                let value =
                                    lookup(&name).and_then(|text| substitute(text, &lookup, 0));
                                return json!(value);
                            }
                            let position = match (style.fixed, style.sticky, style.base.position) {
                                (true, _, _) => "fixed",
                                (_, true, _) => "sticky",
                                (_, _, Some(Position::Absolute)) => "absolute",
                                (_, _, Some(Position::Relative)) => "relative",
                                _ => "static",
                            };
                            json!({
                                "display": style.disp.css_name(),
                                "direction": if style.rtl { "rtl" } else { "ltr" },
                                "position": position,
                                "overflowX": overflow_name(style.overflow[0]),
                                "overflowY": overflow_name(style.overflow[1]),
                                "scrollBehavior": if style.smooth_scroll { "smooth" } else { "auto" },
                            })
                        })
                }
            };
            // Offset reads combine the native ancestor with measured coordinates. Include
            // the layout just drawn, before the async resize events can reach JavaScript.
            let mut reply = json!({ "value": value });
            if reads_offsets {
                reply["rects"] = root.rects.borrow_mut().take_pending();
            }
            if let Err(error) = writeln!(root.sync_pipe.borrow_mut(), "{reply}") {
                eprintln!("[gpuijs] failed to answer CSS inspection: {error}");
            }
        });
    }
}
