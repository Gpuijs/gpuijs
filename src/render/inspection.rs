//! Explicit CSSOM reads requested by the JS runtime.

use std::io::Write;

use gpui::{App, Position, WeakEntity, Window};
use lightningcss::properties::overflow::OverflowKeyword;
use serde_json::json;

use crate::css::cascade::substitute;
use crate::css::{Env, inspect_media};
use crate::protocol::Inspection;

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
    pub(super) fn inspect(
        this: &WeakEntity<Self>,
        request: Inspection,
        window: &mut Window,
        cx: &mut App,
    ) {
        let env = environment(window);
        if matches!(request, Inspection::Style { .. })
            && this
                .read_with(cx, |root, _| root.dirty || root.env != Some(env))
                .unwrap_or(false)
        {
            window.draw_settled(cx).clear();
        }
        let _ = this.update(cx, |root, _| {
            let value = match request {
                Inspection::Media { query } => {
                    let (media, matches) = inspect_media(&query, &env);
                    json!({ "media": media, "matches": matches })
                }
                Inspection::Style { id, custom } => {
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
                            })
                        })
                }
            };
            if let Err(error) =
                writeln!(root.sync_pipe.borrow_mut(), "{}", json!({ "value": value }))
            {
                eprintln!("[gpuijs] failed to answer CSS inspection: {error}");
            }
        });
    }
}
