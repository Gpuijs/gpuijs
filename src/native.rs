//! The app's native shell, driven from JS with Electron's API (`js/src/native.js`): the window's
//! options, the application, dock and context menus, window and app operations, and dialogs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gpui::{
    Action, AnyWindowHandle, App, Bounds, ClipboardItem, DummyKeyboardMapper, KeyBinding,
    Keystroke, Menu, MenuItem, OsAction, PathPromptOptions, PromptLevel, SystemMenuType,
    TitlebarOptions, Window, WindowBounds, WindowOptions, point, px, size,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::input;
use crate::render::Bridge;
use crate::tree::HTML;

/// `new Window(options)`: what the window opens with, in Electron's names.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowSpec {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: Option<f32>,
    pub min_height: Option<f32>,
    pub title: Option<String>,
    pub resizable: Option<bool>,
    pub minimizable: Option<bool>,
    /// `hidden` / `hiddenInset`: no title bar, the content under the traffic lights.
    pub title_bar_style: Option<String>,
    pub traffic_light_position: Option<Xy>,
}

#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Xy {
    pub x: f32,
    pub y: f32,
}

impl WindowSpec {
    /// `title` when the options name none (a packaged app's name); `fixed_size` wins over theirs.
    pub fn options(
        &self,
        title: Option<String>,
        fixed_size: Option<(f32, f32)>,
        cx: &App,
    ) -> WindowOptions {
        let (width, height) =
            fixed_size.unwrap_or((self.width.unwrap_or(1024.), self.height.unwrap_or(768.)));
        let style = self.title_bar_style.as_deref();
        // shortcut: `hiddenInset` only moves the traffic lights in; Electron also deepens the bar.
        let inset = (style == Some("hiddenInset")).then(|| point(px(20.), px(20.)));
        let min = (self.min_width.is_some() || self.min_height.is_some()).then(|| {
            size(
                px(self.min_width.unwrap_or(0.)),
                px(self.min_height.unwrap_or(0.)),
            )
        });
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(width), px(height)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: self.title.clone().or(title).map(Into::into),
                appears_transparent: matches!(style, Some("hidden" | "hiddenInset")),
                traffic_light_position: self
                    .traffic_light_position
                    .map(|p| point(px(p.x), px(p.y)))
                    .or(inset),
            }),
            is_resizable: self.resizable.unwrap_or(true),
            is_minimizable: self.minimizable.unwrap_or(true),
            window_min_size: min,
            ..Default::default()
        }
    }
}

/// A menu item as JS sends it: Electron's `MenuItem`, with menu roles already expanded.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: u64,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub role: Option<String>,
    pub accelerator: Option<String>,
    pub checked: bool,
    pub enabled: bool,
    #[serde(default)]
    pub submenu: Vec<Item>,
}

/// What JS asks of the shell.
#[derive(Deserialize, Debug)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Call {
    /// `Menu.setApplicationMenu`: the menu bar's menus.
    Menu { items: Vec<Item> },
    /// `app.dock.setMenu`.
    Dockmenu { items: Vec<Item> },
    /// `menu.popup()`: a context menu at `x`/`y` or the pointer; `menu-closed` answers once it closes.
    Popup {
        req: u64,
        items: Vec<Item>,
        x: Option<f64>,
        y: Option<f64>,
    },
    /// A `Window` method: `setTitle`, `minimize`, `maximize`...
    Win {
        op: String,
        #[serde(default)]
        arg: Value,
    },
    /// An `app` method: `quit`, `hide`, `show`...
    App {
        op: String,
        #[serde(default)]
        arg: Value,
    },
    /// `dialog.showOpenDialog` (`open`), `showSaveDialog` (`save`) or `showMessageBox` (`message`);
    /// `dialog` answers with `req`.
    Dialog {
        req: u64,
        kind: String,
        #[serde(default)]
        options: Value,
    },
    /// `new Notification(title, options)` (`show`, answered with `req`) or `close()`
    /// (`close`, fire-and-forget). See `notify`.
    Notification {
        #[serde(default)]
        req: Option<u64>,
        op: String,
        #[serde(default)]
        nid: u64,
        #[serde(default)]
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        icon: String,
        #[serde(default)]
        tag: String,
        #[serde(default)]
        silent: bool,
        #[serde(default, rename = "appName")]
        app_name: String,
    },
    /// `app.setAsDefaultProtocolClient(scheme, path?, args?)` (`register`);
    /// `protocol` answers with `req` and `ok`, or an `error`. See `deeplink`.
    Protocol {
        req: u64,
        op: String,
        #[serde(default)]
        scheme: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, rename = "appName")]
        app_name: String,
    },
    /// `navigator.clipboard.writeText` (`write`, with `text`) or `readText` (`read`);
    /// `clipboard` answers with `req` and the text read, or an `error`.
    Clipboard {
        req: u64,
        op: String,
        #[serde(default)]
        text: Option<String>,
    },
}

/// A menu item JS made: JS runs its `click`.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = gpuijs, no_json)]
pub struct MenuClick {
    pub id: u64,
}

/// An Electron `role` the host carries out (`quit`, `minimize`...).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = gpuijs, no_json)]
pub struct MenuRole {
    pub role: String,
}

const HOST_ROLES: [&str; 9] = [
    "quit",
    "hide",
    "hideOthers",
    "unhide",
    "front",
    "minimize",
    "zoom",
    "close",
    "togglefullscreen",
];

/// Menu actions go back to JS (clicks) or are done here (roles). Window roles act on the active
/// window, falling back to the first one still open.
pub fn init(bridge: &Bridge, cx: &mut App) {
    let bridge = bridge.clone();
    cx.on_action(move |a: &MenuClick, _| bridge.event(HTML, "menu", json!({ "item": a.id })));
    cx.on_action(move |a: &MenuRole, cx| {
        let window = cx.active_window().or_else(|| cx.windows().first().copied());
        match a.role.as_str() {
            "quit" => cx.quit(),
            "hide" => cx.hide(),
            "hideOthers" => cx.hide_other_apps(),
            "unhide" => cx.unhide_other_apps(),
            "front" => cx.activate(true),
            "zoom" if let Some(window) = window => window_op(window, "zoom", &Value::Null, cx),
            "togglefullscreen" if let Some(window) = window => {
                window_op(window, "toggleFullScreen", &Value::Null, cx)
            }
            op if let Some(window) = window => window_op(window, op, &Value::Null, cx),
            _ => {}
        }
    });
}

/// JS bounce ids to the request ids AppKit returned.
fn attention_requests() -> &'static Mutex<HashMap<u64, usize>> {
    static REQUESTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    REQUESTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn handle(call: Call, window: Option<AnyWindowHandle>, bridge: &Bridge, cx: &mut App) {
    match call {
        Call::Menu { items } => {
            let mut keys = Vec::new();
            let menus = items
                .iter()
                .filter_map(|item| match menu_item(item, &mut keys) {
                    MenuItem::Submenu(menu) => Some(menu),
                    _ => None, // Electron's menu bar shows submenus only.
                })
                .collect();
            // The new menu's accelerators replace the old one's.
            cx.clear_key_bindings();
            cx.bind_keys(input::bindings());
            cx.bind_keys(keys);
            cx.set_menus(menus);
        }
        Call::Dockmenu { items } => cx.set_dock_menu(menu_items(&items, &mut Vec::new())),
        Call::Popup { req, items, x, y } => {
            // Electron's popup x/y are content coordinates in the target window; gpui's menu
            // takes screen coordinates. `bounds` is the outer frame, so add its titlebar height.
            let at = x.zip(y).and_then(|(x, y)| {
                window.and_then(|window| {
                    window
                        .update(cx, |_, window, _| {
                            let bounds = window.bounds();
                            let titlebar = f32::from(bounds.size.height)
                                - f32::from(window.viewport_size().height);
                            (
                                f32::from(bounds.origin.x) as f64 + x,
                                (f32::from(bounds.origin.y) + titlebar.max(0.)) as f64 + y,
                            )
                        })
                        .ok()
                })
            });
            let closed = cx.popup_menu(menu_items(&items, &mut Vec::new()), at);
            let bridge = bridge.clone();
            cx.spawn(async move |_| {
                closed.await;
                bridge.event(HTML, "menu-closed", json!({ "req": req }));
            })
            .detach();
        }
        Call::Win { op, arg } => {
            if let Some(window) = window {
                window_op(window, &op, &arg, cx);
            }
        }
        Call::App { op, arg } => match op.as_str() {
            "quit" => cx.quit(),
            "hide" => cx.hide(),
            "show" | "focus" => cx.activate(true),
            "setDockBadge" => {
                let badge = arg.as_str().filter(|badge| !badge.is_empty());
                cx.set_dock_badge(badge);
            }
            "dockBounce" => {
                let critical = arg["type"].as_str() == Some("critical");
                let native = cx.request_user_attention(critical);
                if let Some(js) = arg["id"].as_u64() {
                    attention_requests().lock().unwrap().insert(js, native);
                }
            }
            "cancelDockBounce" => {
                if let Some(request) = arg
                    .as_u64()
                    .and_then(|js| attention_requests().lock().unwrap().remove(&js))
                {
                    cx.cancel_user_attention(request);
                }
            }
            // The app name is fixed in the bundle; JS still uses it for later menu labels.
            "setName" => {}
            _ => eprintln!("[gpuijs] unknown app call: {op} (arg {arg})"),
        },
        Call::Dialog { req, kind, options } => {
            dialog(req, &kind, &options, window, bridge, cx);
        }
        Call::Notification {
            req,
            op,
            nid,
            title,
            body,
            icon,
            tag,
            silent,
            app_name,
        } => match op.as_str() {
            "show" => crate::notify::show(
                req.unwrap_or(0),
                nid,
                crate::notify::Spec {
                    app_name: if app_name.is_empty() {
                        "gpuijs".into()
                    } else {
                        app_name
                    },
                    title,
                    body,
                    icon,
                    tag,
                    silent,
                },
                window,
                bridge,
                cx,
            ),
            "close" => crate::notify::close(nid),
            _ => eprintln!("[gpuijs] unknown notification call: {op}"),
        },
        Call::Clipboard { req, op, text } => clipboard(req, &op, text, bridge, cx),
        Call::Protocol {
            req,
            op,
            scheme,
            path,
            args,
            app_name,
        } => protocol(req, &op, &scheme, path.as_deref(), &args, &app_name, bridge, cx),
    }
}

/// `app.setAsDefaultProtocolClient`: registration is the host's job (it knows
/// the executable to put in a desktop entry), answered as `protocol` with `ok`.
/// Linux writes the entry and calls `xdg-mime` (`deeplink::register`); macOS
/// asks LaunchServices through gpui's `register_url_scheme`, which needs a
/// bundled, installed app on macOS 12+ and reports failure honestly otherwise.
/// The branches are `cfg!`, not `#[cfg]`, so the macOS call typechecks in
/// Linux builds too (CI builds macOS; this text was checked against vendored
/// gpui's `App::register_url_scheme`).
fn protocol(
    req: u64,
    op: &str,
    scheme: &str,
    path: Option<&str>,
    args: &[String],
    app_name: &str,
    bridge: &Bridge,
    cx: &mut App,
) {
    let reply = |ok: bool, error: Option<String>| {
        let mut result = json!({ "req": req, "ok": ok });
        if let Some(error) = error {
            result["error"] = json!(error);
        }
        bridge.event(HTML, "protocol", result);
    };
    if op != "register" {
        reply(false, Some(format!("unknown protocol op: {op}")));
        return;
    }
    let Some(scheme) = crate::deeplink::normalized_scheme(scheme) else {
        reply(false, Some(format!("invalid protocol scheme: {scheme:?}")));
        return;
    };
    if cfg!(target_os = "linux") {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match crate::deeplink::register(&scheme, app_name, path, &args) {
            Ok(()) => reply(true, None),
            Err(error) => reply(false, Some(error)),
        }
    } else if cfg!(target_os = "macos") {
        // Electron's `path`/`args` have no gpui equivalent: LaunchServices
        // registers this bundle itself. The reply comes back when it answers.
        let registering = cx.register_url_scheme(&scheme);
        let bridge = bridge.clone();
        cx.spawn(async move |_| {
            let (ok, error) = match registering.await {
                Ok(()) => (true, None),
                Err(e) => (false, Some(format!("{e}"))),
            };
            let mut result = json!({ "req": req, "ok": ok });
            if let Some(error) = error {
                result["error"] = json!(error);
            }
            bridge.event(HTML, "protocol", result);
        })
        .detach();
    } else {
        reply(
            false,
            Some("protocol registration is not supported on this platform".into()),
        );
    }
}

/// The host answer to a clipboard write: success only when the write was actually
/// handed to the OS (a Wayland write with no focused window/serial is dropped by
/// the platform and must not report false success), so JS rejects `NotAllowedError`.
fn clipboard_write_result(written: bool) -> Value {
    if written {
        json!({})
    } else {
        json!({ "error": "writing to the clipboard failed" })
    }
}

/// `navigator.clipboard`: the same gpui clipboard the editing path uses (`src/input.rs`).
/// A read with no text on the clipboard answers `null`, which JS reads as `""`.
fn clipboard(req: u64, op: &str, text: Option<String>, bridge: &Bridge, cx: &mut App) {
    let result = match op {
        "write" => clipboard_write_result(
            cx.write_to_clipboard(ClipboardItem::new_string(text.unwrap_or_default())),
        ),
        "read" => json!({ "text": cx.read_from_clipboard().and_then(|item| item.text()) }),
        other => json!({ "error": format!("unknown clipboard op: {other}") }),
    };
    let mut result = result;
    result["req"] = json!(req);
    bridge.event(HTML, "clipboard", result);
}

/// The window's state, which JS's `Window` reports from (`isMaximized()`, `getBounds()`...) and
/// derives events from (`maximize`, `enter-full-screen`...).
pub fn window_state(name: &str, window: &Window) -> Value {
    let b = window.bounds();
    json!({
        "name": name,
        "focused": window.is_window_active(),
        "maximized": window.is_maximized(),
        "fullScreen": window.is_fullscreen(),
        "bounds": {
            "x": f32::from(b.origin.x),
            "y": f32::from(b.origin.y),
            "width": f32::from(b.size.width),
            "height": f32::from(b.size.height),
        },
    })
}

fn window_op(window: AnyWindowHandle, op: &str, arg: &Value, cx: &mut App) {
    let _ = window.update(cx, |_, window, _| match op {
        "setTitle" => window.set_window_title(arg.as_str().unwrap_or_default()),
        "minimize" => window.minimize_window(),
        "zoom" => window.zoom_window(),
        "maximize" if !window.is_maximized() => window.zoom_window(),
        "unmaximize" if window.is_maximized() => window.zoom_window(),
        "toggleFullScreen" => window.toggle_fullscreen(),
        "setFullScreen" if arg.as_bool() != Some(window.is_fullscreen()) => {
            window.toggle_fullscreen()
        }
        "close" => window.remove_window(),
        "focus" | "show" => window.activate_window(),
        "hide" => window.hide_window(),
        "setSize" => {
            if let (Some(w), Some(h)) = (arg[0].as_f64(), arg[1].as_f64()) {
                window.resize(size(px(w as f32), px(h as f32)));
            }
        }
        "setBounds" => {
            if let (Some(x), Some(y)) = (arg["x"].as_f64(), arg["y"].as_f64()) {
                window.move_window(point(px(x as f32), px(y as f32)));
            }
            if let (Some(w), Some(h)) = (arg["width"].as_f64(), arg["height"].as_f64()) {
                if w > 0. && h > 0. {
                    window.resize(size(px(w as f32), px(h as f32)));
                }
            }
        }
        "setPosition" => {
            if let (Some(x), Some(y)) = (arg[0].as_f64(), arg[1].as_f64()) {
                window.move_window(point(px(x as f32), px(y as f32)));
            }
        }
        "setAlwaysOnTop" => window.set_always_on_top(arg.as_bool().unwrap_or(false)),
        "maximize" | "unmaximize" | "setFullScreen" => {}
        _ => eprintln!("[gpuijs] unknown window call: {op}"),
    });
}

fn menu_items(items: &[Item], keys: &mut Vec<KeyBinding>) -> Vec<MenuItem> {
    items.iter().map(|item| menu_item(item, keys)).collect()
}

/// One item, its accelerator added to `keys`.
fn menu_item(item: &Item, keys: &mut Vec<KeyBinding>) -> MenuItem {
    let label = item.label.clone();
    match (item.kind.as_str(), item.role.as_deref()) {
        ("separator", _) => return MenuItem::separator(),
        (_, Some("services")) => return MenuItem::os_submenu(label, SystemMenuType::Services),
        ("submenu", _) => {
            return MenuItem::submenu(Menu {
                name: label.into(),
                items: menu_items(&item.submenu, keys),
            });
        }
        _ => {}
    }
    let key = item.accelerator.as_deref().and_then(keystroke);
    let mut bind = |action: &dyn Action| {
        if let Some(key) = &key {
            // `key` parsed already, so loading it can't fail.
            let binding = KeyBinding::load(
                key,
                action.boxed_clone(),
                None,
                false,
                None,
                &DummyKeyboardMapper,
            );
            keys.extend(binding.ok());
        }
    };
    // Text editing goes through the text inputs' own actions, which carry their own keys.
    let made = match item.role.as_deref() {
        Some("cut") => MenuItem::os_action(label, input::Cut, OsAction::Cut),
        Some("copy") => MenuItem::os_action(label, input::Copy, OsAction::Copy),
        Some("paste") => MenuItem::os_action(label, input::Paste, OsAction::Paste),
        Some("selectAll") => MenuItem::os_action(label, input::SelectAll, OsAction::SelectAll),
        Some("about") => MenuItem::os_action(label, MenuClick { id: item.id }, OsAction::About),
        Some(role) if HOST_ROLES.contains(&role) => {
            let action = MenuRole {
                role: role.to_owned(),
            };
            bind(&action);
            MenuItem::action(label, action)
        }
        _ => {
            let action = MenuClick { id: item.id };
            bind(&action);
            MenuItem::action(label, action)
        }
    };
    made.checked(item.checked).disabled(!item.enabled)
}

/// An Electron accelerator (`CmdOrCtrl+Shift+S`) as a gpui keystroke (`cmd-shift-s`), or `None`
/// for one gpui can't bind.
pub fn keystroke(accelerator: &str) -> Option<String> {
    let parts: Vec<&str> = accelerator.split('+').collect();
    let (key, modifiers) = parts.split_last()?;
    let mut out = Vec::new();
    for m in modifiers {
        out.push(match m.trim().to_ascii_lowercase().as_str() {
            "command" | "cmd" | "commandorcontrol" | "cmdorctrl" | "super" | "meta" => "cmd",
            "control" | "ctrl" => "ctrl",
            "alt" | "option" | "altgr" => "alt",
            "shift" => "shift",
            _ => return None,
        });
    }
    let key = key.trim().to_ascii_lowercase();
    let key = match key.as_str() {
        "return" | "enter" => "enter",
        "esc" | "escape" => "escape",
        "plus" => "+",
        "space" => "space",
        "tab" | "backspace" | "delete" | "up" | "down" | "left" | "right" | "home" | "end"
        | "pageup" | "pagedown" => key.as_str(),
        f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => f,
        k if k.chars().count() == 1 => k,
        _ => return None,
    };
    out.push(key);
    let keystroke = out.join("-");
    Keystroke::parse(&keystroke).ok()?;
    Some(keystroke)
}

/// Electron's open-dialog filters as the extensions a native panel accepts.
fn dialog_file_types(options: &Value) -> Vec<String> {
    let mut types: Vec<String> = options["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|filter| filter["extensions"].as_array().into_iter().flatten())
        .filter_map(|extension| extension.as_str())
        .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
        .filter(|extension| !extension.is_empty() && extension != "*")
        .collect();
    types.sort();
    types.dedup();
    types
}

fn dialog(
    req: u64,
    kind: &str,
    options: &Value,
    window: Option<AnyWindowHandle>,
    bridge: &Bridge,
    cx: &mut App,
) {
    let bridge = bridge.clone();
    let reply = move |mut result: Value| {
        result["req"] = json!(req);
        bridge.event(HTML, "dialog", result);
    };
    let text = |key: &str| options[key].as_str().map(str::to_owned);
    match kind {
        "open" => {
            let has = |p: &str| {
                options["properties"]
                    .as_array()
                    .is_some_and(|ps| ps.iter().any(|v| v == p))
            };
            let file_types = dialog_file_types(options);
            let paths = cx.prompt_for_paths(PathPromptOptions {
                files: has("openFile") || !has("openDirectory"),
                directories: has("openDirectory"),
                multiple: has("multiSelections"),
                prompt: text("buttonLabel").map(Into::into),
                file_types,
            });
            cx.spawn(async move |_| {
                let paths = paths.await.ok().and_then(Result::ok).flatten();
                reply(
                    json!({ "canceled": paths.is_none(), "filePaths": paths.unwrap_or_default() }),
                );
            })
            .detach();
        }
        "save" => {
            let default = text("defaultPath").map(PathBuf::from).unwrap_or_default();
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            // A bare name goes in the home folder, as Electron's does.
            let (dir, name) = match (default.parent(), default.file_name()) {
                (Some(dir), name) if dir != Path::new("") => (dir.to_owned(), name),
                (_, name) => (home, name),
            };
            let path = cx.prompt_for_new_path(&dir, name.and_then(|n| n.to_str()));
            cx.spawn(async move |_| {
                let path = path.await.ok().and_then(Result::ok).flatten();
                reply(json!({ "canceled": path.is_none(), "filePath": path.unwrap_or_default() }));
            })
            .detach();
        }
        "message" => {
            let level = match options["type"].as_str() {
                Some("warning") => PromptLevel::Warning,
                Some("error") => PromptLevel::Critical,
                _ => PromptLevel::Info,
            };
            let mut buttons: Vec<String> = options["buttons"]
                .as_array()
                .map(|bs| {
                    bs.iter()
                        .filter_map(|b| b.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if buttons.is_empty() {
                buttons.push("OK".into());
            }
            let message = text("message").unwrap_or_default();
            let detail = text("detail");
            let buttons: Vec<&str> = buttons.iter().map(String::as_str).collect();
            let answer = if let Some(owner) = window {
                owner
                    .update(cx, |_, window, cx| {
                        window.prompt(level, &message, detail.as_deref(), &buttons, cx)
                    })
                    .unwrap_or_else(|_| {
                        let (tx, rx) = futures::channel::oneshot::channel();
                        let _ = tx.send(0);
                        rx
                    })
            } else {
                // Electron's windowless form is an app-modal alert, not a cancellation.
                cx.prompt(level, &message, detail.as_deref(), &buttons)
            };
            cx.spawn(async move |_| {
                let response = answer.await.unwrap_or(0);
                reply(json!({ "response": response, "checkboxChecked": false }));
            })
            .detach();
        }
        _ => eprintln!("[gpuijs] unknown dialog: {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Call, clipboard_write_result, dialog_file_types, keystroke};
    use serde_json::json;

    #[test]
    fn clipboard_calls_parse_as_written() {
        let Call::Clipboard { req, op, text } =
            serde_json::from_str(r#"{"t":"clipboard","req":7,"op":"write","text":"hi"}"#).unwrap()
        else {
            panic!("not a clipboard call");
        };
        assert_eq!((req, op.as_str(), text.as_deref()), (7, "write", Some("hi")));
        let Call::Clipboard { req, op, text } =
            serde_json::from_str(r#"{"t":"clipboard","req":8,"op":"read"}"#).unwrap()
        else {
            panic!("not a clipboard call");
        };
        assert_eq!((req, op.as_str(), text), (8, "read", None));
    }

    #[test]
    fn protocol_calls_parse_as_written() {
        let Call::Protocol {
            req,
            op,
            scheme,
            path,
            args,
            app_name,
        } = serde_json::from_str(
            r#"{"t":"protocol","req":7,"op":"register","scheme":"myapp","path":null,"args":[],"appName":"Fixture","window":0}"#,
        )
        .unwrap()
        else {
            panic!("not a protocol call");
        };
        assert_eq!(
            (req, op.as_str(), scheme.as_str(), path.as_deref(), args.len(), app_name.as_str()),
            (7, "register", "myapp", None, 0, "Fixture")
        );
        // Electron's executable override rides along when given.
        let Call::Protocol { path, args, .. } = serde_json::from_str(
            r#"{"t":"protocol","req":8,"op":"register","scheme":"myapp","path":"/opt/fixture","args":["--flag"],"appName":"Fixture"}"#,
        )
        .unwrap()
        else {
            panic!("not a protocol call");
        };
        assert_eq!((path.as_deref(), args), (Some("/opt/fixture"), vec!["--flag".to_string()]));
    }

    #[test]
    fn clipboard_write_answers_error_only_when_the_write_was_dropped() {
        assert_eq!(clipboard_write_result(true), json!({}));
        assert_eq!(
            clipboard_write_result(false),
            json!({ "error": "writing to the clipboard failed" }),
            "a dropped write (e.g. Wayland with no focus/serial) must not report success"
        );
    }

    #[test]
    fn accelerators_become_keystrokes() {
        assert_eq!(
            keystroke("CmdOrCtrl+Shift+S").as_deref(),
            Some("cmd-shift-s")
        );
        assert_eq!(keystroke("Alt+F4").as_deref(), Some("alt-f4"));
        assert_eq!(keystroke("Command+Return").as_deref(), Some("cmd-enter"));
        assert_eq!(keystroke("Ctrl+Plus").as_deref(), Some("ctrl-+"));
        assert_eq!(keystroke("Cmd+,").as_deref(), Some("cmd-,"));
        assert_eq!(keystroke("Hyper+K"), None);
        assert_eq!(keystroke("Cmd+MediaPlayPause"), None);
    }

    #[test]
    fn electron_open_filters_become_native_extensions() {
        let options = json!({
            "filters": [
                { "name": "Images", "extensions": [".PNG", "jpg", "*"] },
                { "name": "Documents", "extensions": ["md", ".jpg"] },
            ]
        });
        assert_eq!(dialog_file_types(&options), ["jpg", "md", "png"]);
        assert!(dialog_file_types(&json!({})).is_empty());
    }
}
