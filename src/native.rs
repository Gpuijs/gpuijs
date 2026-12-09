//! The app's native shell, driven from JS with Electron's API (`js/src/native.js`): the window's
//! options, the application, dock and context menus, window and app operations, and dialogs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use gpui::{
    Action, AnyWindowHandle, App, Bounds, ClipboardItem, DummyKeyboardMapper, KeyBinding,
    Keystroke, Menu, MenuItem, NewPathPromptOptions, OsAction, PathPromptOptions, PromptButton,
    PromptLevel, SystemMenuType, TitlebarOptions, Window, WindowBounds, WindowOptions, point, px,
    size,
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

/// Electron's open-dialog `defaultPath` as the folder its panel opens in: the path itself when
/// it names an existing directory, else its parent (a file path), else the working directory
/// for a bare file name; `None` when no non-empty `defaultPath` was given.
fn dialog_initial_directory(options: &Value) -> Option<PathBuf> {
    let default = options["defaultPath"].as_str().filter(|p| !p.is_empty())?;
    let path = Path::new(default);
    if path.is_dir() {
        return Some(path.to_path_buf());
    }
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Some(parent.to_path_buf()),
        _ => std::env::current_dir().ok(),
    }
}

/// Where a save panel starts: `defaultPath` split into folder and suggested file name. A bare
/// name (or `defaultPath` naming none) starts in `home`, as Electron's does.
fn dialog_save_target(options: &Value, home: &Path) -> (PathBuf, Option<PathBuf>) {
    let default = options["defaultPath"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_default();
    let name = default.file_name().map(PathBuf::from);
    match default.parent() {
        Some(dir) if dir != Path::new("") => (dir.to_owned(), name),
        _ => (home.to_owned(), name),
    }
}

fn dialog_open_result(result: Result<Option<Vec<PathBuf>>, String>) -> Value {
    match result {
        Ok(Some(paths)) => json!({
            "canceled": false,
            "filePaths": paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        }),
        Ok(None) => json!({ "canceled": true, "filePaths": [] }),
        Err(error) => json!({ "canceled": true, "filePaths": [], "error": error }),
    }
}

fn dialog_save_result(result: Result<Option<PathBuf>, String>) -> Value {
    match result {
        Ok(Some(path)) => json!({ "canceled": false, "filePath": path.to_string_lossy() }),
        Ok(None) => json!({ "canceled": true, "filePath": "" }),
        Err(error) => json!({ "canceled": true, "filePath": "", "error": error }),
    }
}

/// Electron's message-box `type` as a gpui prompt level (`question`/`none` are `info`: gpui
/// has no question styling).
fn dialog_prompt_level(options: &Value) -> PromptLevel {
    match options["type"].as_str() {
        Some("warning") => PromptLevel::Warning,
        Some("error") => PromptLevel::Critical,
        _ => PromptLevel::Info,
    }
}

/// Electron's message-box `buttons` (string labels), defaulting to `["OK"]`.
fn dialog_button_labels(options: &Value) -> Vec<String> {
    let mut labels: Vec<String> = options["buttons"]
        .as_array()
        .map(|bs| {
            bs.iter()
                .filter_map(|b| b.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if labels.is_empty() {
        labels.push("OK".into());
    }
    labels
}

/// An Electron button index (`defaultId`/`cancelId`) naming one of `len` buttons.
fn dialog_index(value: &Value, len: usize) -> Option<usize> {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|ix| *ix < len)
}

/// The button that is the cancel button: Electron's `cancelId` when it names a button, else
/// the first button labelled "cancel" (Electron's default). Unlike `dialog_cancel_index`, no
/// first-button fallback — marking the default button as Cancel would steal its Enter key.
fn dialog_cancel_button(options: &Value, labels: &[String]) -> Option<usize> {
    dialog_index(&options["cancelId"], labels.len())
        .or_else(|| labels.iter().position(|l| l.eq_ignore_ascii_case("cancel")))
}

/// The button a prompt that cannot be shown answers with: the cancel button, else the first.
fn dialog_cancel_index(options: &Value, labels: &[String]) -> Option<usize> {
    dialog_cancel_button(options, labels).or_else(|| (!labels.is_empty()).then_some(0))
}

/// `labels` as gpui prompt buttons: `defaultId`'s is the Ok (default) button and `cancelId`'s
/// the Cancel one, so a platform wires Enter/Esc to them (the fallback renderer does too).
/// Labels stay verbatim — `PromptButton`'s `&str` conversion would rewrite "OK" to "Ok".
fn dialog_prompt_buttons(options: &Value, labels: &[String]) -> Vec<PromptButton> {
    let default = dialog_index(&options["defaultId"], labels.len());
    let cancel = dialog_cancel_button(options, labels);
    labels
        .iter()
        .enumerate()
        .map(|(ix, label)| {
            if Some(ix) == cancel {
                PromptButton::cancel(label.clone())
            } else if Some(ix) == default {
                PromptButton::ok(label.clone())
            } else {
                PromptButton::new(label.clone())
            }
        })
        .collect()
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
                initial_directory: dialog_initial_directory(options),
                title: text("title").map(Into::into),
            });
            cx.spawn(async move |_| {
                // A panel that could not be shown (on Linux, no file-chooser portal) answers
                // canceled with the failure named, never silently as a user cancel.
                let result = paths
                    .await
                    .map_err(|_| "dialog was closed".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
                reply(dialog_open_result(result));
            })
            .detach();
        }
        "save" => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            let (dir, suggested) = dialog_save_target(options, &home);
            let path = cx.prompt_for_new_path(
                &dir,
                suggested.as_deref().and_then(|p| p.to_str()),
                &NewPathPromptOptions {
                    prompt: text("buttonLabel").map(Into::into),
                    title: text("title").map(Into::into),
                    file_types: dialog_file_types(options),
                },
            );
            cx.spawn(async move |_| {
                let result = path
                    .await
                    .map_err(|_| "dialog was closed".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
                reply(dialog_save_result(result));
            })
            .detach();
        }
        "message" => {
            let level = dialog_prompt_level(options);
            let labels = dialog_button_labels(options);
            let buttons = dialog_prompt_buttons(options, &labels);
            let cancel = dialog_cancel_index(options, &labels).unwrap_or(0);
            let last = labels.len().saturating_sub(1);
            let message = text("message").unwrap_or_default();
            let detail = text("detail");
            // `title`, `checkboxLabel`/`checkboxChecked` and `icon` have no slot in gpui's
            // prompt (message/detail/buttons only), so they are not shown; a checkbox answer
            // stays `false`. See docs/pages/dialogs.md.
            // A windowless call prompts in the first open window when there is one (on Linux
            // that is the fallback renderer; gpui has no windowless prompt there).
            let owner = window.or_else(|| cx.windows().first().copied());
            let answer = if let Some(owner) = owner {
                owner
                    .update(cx, |_, window, cx| {
                        window.prompt(level, &message, detail.as_deref(), &buttons, cx)
                    })
                    .unwrap_or_else(|_| {
                        let (tx, rx) = futures::channel::oneshot::channel();
                        let _ = tx.send(cancel);
                        rx
                    })
            } else if cfg!(target_os = "macos") {
                // Electron's windowless form is an app-modal alert: macOS has one (NSAlert).
                cx.prompt(level, &message, detail.as_deref(), &buttons)
            } else {
                // gpui's windowless prompt has no implementation on Linux/Windows and would
                // silently answer the first button; answer the cancel button instead, as if
                // the user had pressed Esc.
                eprintln!("[gpuijs] showMessageBox with no open window: answering the cancel button");
                let (tx, rx) = futures::channel::oneshot::channel();
                let _ = tx.send(cancel);
                rx
            };
            cx.spawn(async move |_| {
                let response = answer.await.unwrap_or(cancel).min(last);
                reply(json!({ "response": response, "checkboxChecked": false }));
            })
            .detach();
        }
        _ => {
            eprintln!("[gpuijs] unknown dialog: {kind}");
            reply(json!({ "error": format!("unknown dialog: {kind}") }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Call, PromptButton, clipboard_write_result, dialog_button_labels, dialog_cancel_index,
        dialog_file_types, dialog_initial_directory, dialog_open_result, dialog_prompt_buttons,
        dialog_prompt_level, dialog_save_result, dialog_save_target, keystroke,
    };
    use gpui::PromptLevel;
    use serde_json::json;
    use std::path::Path;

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

    #[test]
    fn open_default_path_becomes_its_folder() {
        let temp = std::env::temp_dir();
        // An existing directory is its own folder; a file path's parent is the folder.
        assert_eq!(dialog_initial_directory(&json!({ "defaultPath": temp })), Some(temp.clone()));
        assert_eq!(
            dialog_initial_directory(&json!({ "defaultPath": temp.join("note.md") })),
            Some(temp)
        );
        // A bare file name opens in the working directory.
        assert_eq!(
            dialog_initial_directory(&json!({ "defaultPath": "note.md" })),
            std::env::current_dir().ok()
        );
        assert_eq!(dialog_initial_directory(&json!({})), None);
        assert_eq!(dialog_initial_directory(&json!({ "defaultPath": "" })), None);
        assert_eq!(dialog_initial_directory(&json!({ "defaultPath": 3 })), None);
    }

    #[test]
    fn save_default_path_splits_into_folder_and_name() {
        let home = Path::new("/home/tester");
        let temp = std::env::temp_dir();
        assert_eq!(
            dialog_save_target(&json!({ "defaultPath": temp.join("note.md") }), home),
            (temp.clone(), Some(Path::new("note.md").to_path_buf()))
        );
        // As before, a bare name starts in the home folder.
        assert_eq!(
            dialog_save_target(&json!({ "defaultPath": "note.md" }), home),
            (home.to_path_buf(), Some(Path::new("note.md").to_path_buf()))
        );
        assert_eq!(dialog_save_target(&json!({}), home), (home.to_path_buf(), None));
    }

    #[test]
    fn panel_answers_distinguish_cancel_from_failure() {
        let picked = std::env::temp_dir().join("note.md");
        assert_eq!(
            dialog_open_result(Ok(Some(vec![picked.clone()]))),
            json!({ "canceled": false, "filePaths": [picked.to_string_lossy()] })
        );
        assert_eq!(dialog_open_result(Ok(None)), json!({ "canceled": true, "filePaths": [] }));
        assert_eq!(
            dialog_open_result(Err("no portal".into())),
            json!({ "canceled": true, "filePaths": [], "error": "no portal" })
        );
        assert_eq!(
            dialog_save_result(Ok(Some(picked.clone()))),
            json!({ "canceled": false, "filePath": picked.to_string_lossy() })
        );
        assert_eq!(dialog_save_result(Ok(None)), json!({ "canceled": true, "filePath": "" }));
        assert_eq!(
            dialog_save_result(Err("no portal".into())),
            json!({ "canceled": true, "filePath": "", "error": "no portal" })
        );
    }

    #[test]
    fn message_buttons_map_default_and_cancel_ids() {
        let options = json!({ "buttons": ["Delete", "Cancel", "Help"], "defaultId": 2, "cancelId": 1 });
        let labels = dialog_button_labels(&options);
        let buttons = dialog_prompt_buttons(&options, &labels);
        assert!(matches!(&buttons[0], PromptButton::Other(label) if label == "Delete"));
        assert!(matches!(&buttons[1], PromptButton::Cancel(label) if label == "Cancel"));
        assert!(matches!(&buttons[2], PromptButton::Ok(label) if label == "Help"));

        // Labels stay verbatim: a default "OK" is not rewritten to "Ok".
        let options = json!({ "buttons": ["OK"], "defaultId": 0 });
        let labels = dialog_button_labels(&options);
        let buttons = dialog_prompt_buttons(&options, &labels);
        assert!(matches!(&buttons[0], PromptButton::Ok(label) if label == "OK"));

        // No buttons at all is Electron's single OK.
        assert_eq!(dialog_button_labels(&json!({})), ["OK"]);
        assert_eq!(dialog_button_labels(&json!({ "buttons": [1, null] })), ["OK"]);
    }

    #[test]
    fn message_cancel_id_falls_back_to_a_cancel_label_then_the_first_button() {
        let labels = ["OK".to_string(), "Cancel".to_string()];
        // An explicit cancelId wins over the label.
        assert_eq!(dialog_cancel_index(&json!({ "cancelId": 0 }), &labels), Some(0));
        // Out-of-range and negative ids are ignored, then the "cancel" label answers.
        assert_eq!(dialog_cancel_index(&json!({ "cancelId": 9 }), &labels), Some(1));
        assert_eq!(dialog_cancel_index(&json!({ "cancelId": -1 }), &labels), Some(1));
        let shouting = ["OK".to_string(), "CANCEL".to_string()];
        assert_eq!(dialog_cancel_index(&json!({}), &shouting), Some(1));
        // With neither, the first button is the cancel answer (no window to prompt in).
        assert_eq!(dialog_cancel_index(&json!({}), &labels[..1]), Some(0));
        assert_eq!(dialog_cancel_index(&json!({}), &[]), None);
    }

    #[test]
    fn message_type_maps_to_a_prompt_level() {
        assert_eq!(dialog_prompt_level(&json!({ "type": "warning" })), PromptLevel::Warning);
        assert_eq!(dialog_prompt_level(&json!({ "type": "error" })), PromptLevel::Critical);
        assert_eq!(dialog_prompt_level(&json!({ "type": "question" })), PromptLevel::Info);
        assert_eq!(dialog_prompt_level(&json!({})), PromptLevel::Info);
    }
}
