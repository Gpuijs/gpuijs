//! Desktop notifications for JS's web `Notification` (`js/src/native.js`).
//!
//! Linux talks to `org.freedesktop.Notifications` on the session bus with zbus (the same
//! version vendored gpui's ashpd portals already pull in): `Notify` shows, `CloseNotification`
//! dismisses, and the `NotificationClosed` / `ActionInvoked` signals come back as events.
//! Clicking one focuses its window. Other platforms have no machinery wired yet (macOS needs
//! `UNUserNotificationCenter` and bundle entitlements): `show` answers with an error, which JS
//! turns into the notification's `error` event.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use gpui::{AnyWindowHandle, App};
#[cfg(target_os = "linux")]
use gpui::Window;
use serde_json::json;

use crate::render::Bridge;
use crate::tree::HTML;

/// What JS sends for one `new Notification(title, options)`.
#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub app_name: String,
    pub title: String,
    pub body: String,
    /// A freedesktop icon name or absolute path, as the web `icon` string is passed through.
    pub icon: String,
    pub tag: String,
    pub silent: bool,
}

/// How long the server keeps a notification up; `-1` is its own default expiry (web semantics:
/// the user or the daemon dismisses it, not the app). The pure helpers below are used by the
/// Linux agent and exercised by tests everywhere.
#[allow(dead_code)]
pub const EXPIRE_TIMEOUT: i32 = -1;

/// The actions every notification is shown with: the `default` action a body click invokes,
/// with no button label of its own.
#[allow(dead_code)]
pub fn actions() -> Vec<String> {
    vec!["default".into(), String::new()]
}

/// The hints a notification is shown with: `silent` suppresses the daemon's sound.
#[allow(dead_code)]
pub fn hints(silent: bool) -> Vec<(&'static str, bool)> {
    if silent {
        vec![("suppress-sound", true)]
    } else {
        Vec::new()
    }
}

/// The live notifications: JS id ↔ freedesktop id, tag → freedesktop id (for `replaces_id`),
/// and the window a click should focus. Pure bookkeeping; the dbus agent below drives it.
#[derive(Default)]
#[allow(dead_code)]
pub struct Registry {
    by_native: HashMap<u32, u64>,
    by_js: HashMap<u64, u32>,
    by_tag: HashMap<String, u32>,
    windows: HashMap<u64, AnyWindowHandle>,
}

#[allow(dead_code)]
impl Registry {
    /// The live notification `replaces_id` for `tag` (0 when none, and always for no tag:
    /// untagged notifications never replace).
    pub fn replaces_id(&self, tag: &str) -> u32 {
        if tag.is_empty() {
            0
        } else {
            self.by_tag.get(tag).copied().unwrap_or(0)
        }
    }

    /// Records a shown notification; when its tag was already live, the displaced JS id is
    /// returned (its desktop entry was replaced, so JS hears `close` for it).
    pub fn register(
        &mut self,
        js_id: u64,
        tag: &str,
        native_id: u32,
        window: Option<AnyWindowHandle>,
    ) -> Option<u64> {
        let displaced = if tag.is_empty() {
            None
        } else {
            match self.by_tag.insert(tag.into(), native_id) {
                Some(old) if old != native_id => Some(old),
                _ => None,
            }
        };
        let displaced_js = displaced
            .and_then(|old_native| self.by_native.remove(&old_native))
            .inspect(|old_js| {
                self.by_js.remove(old_js);
                self.windows.remove(old_js);
            });
        self.by_native.insert(native_id, js_id);
        self.by_js.insert(js_id, native_id);
        if let Some(window) = window {
            self.windows.insert(js_id, window);
        }
        displaced_js
    }

    pub fn js_for_native(&self, native_id: u32) -> Option<u64> {
        self.by_native.get(&native_id).copied()
    }

    pub fn window_for_native(&self, native_id: u32) -> Option<AnyWindowHandle> {
        self.by_native
            .get(&native_id)
            .and_then(|js| self.windows.get(js).copied())
    }

    /// Forgets a closed notification, returning its JS id and tag.
    pub fn remove_native(&mut self, native_id: u32) -> Option<(u64, String)> {
        let js_id = self.by_native.remove(&native_id)?;
        self.by_js.remove(&js_id);
        self.windows.remove(&js_id);
        let tag = self
            .by_tag
            .iter()
            .find(|(_, id)| **id == native_id)
            .map(|(tag, _)| tag.clone());
        if let Some(tag) = &tag {
            self.by_tag.remove(tag);
        }
        Some((js_id, tag.unwrap_or_default()))
    }

    /// Forgets a notification closed from JS, returning its freedesktop id.
    pub fn remove_js(&mut self, js_id: u64) -> Option<u32> {
        let native_id = self.by_js.remove(&js_id)?;
        self.by_native.remove(&native_id);
        self.windows.remove(&js_id);
        if let Some(tag) = self
            .by_tag
            .iter()
            .find(|(_, id)| **id == native_id)
            .map(|(tag, _)| tag.clone())
        {
            self.by_tag.remove(&tag);
        }
        Some(native_id)
    }
}

fn reply_error(bridge: &Bridge, req: u64, nid: u64, error: &str) {
    bridge.event(
        HTML,
        "notification",
        json!({ "req": req, "nid": nid, "error": error }),
    );
}

/// `new Notification(...)` from JS: shows through the agent on Linux, an error elsewhere.
pub fn show(
    req: u64,
    nid: u64,
    spec: Spec,
    window: Option<AnyWindowHandle>,
    bridge: &Bridge,
    cx: &mut App,
) {
    #[cfg(target_os = "linux")]
    {
        let tx = agent_sender(cx, bridge);
        if tx
            .unbounded_send(Command::Show {
                req,
                nid,
                spec,
                window,
            })
            .is_err()
        {
            reply_error(bridge, req, nid, "notification agent stopped");
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (spec, window, cx);
        reply_error(
            bridge,
            req,
            nid,
            "desktop notifications are not supported on this platform yet",
        );
    }
}

/// `notification.close()` from JS. Fire-and-forget: JS has already fired its `close` event.
pub fn close(nid: u64) {
    #[cfg(target_os = "linux")]
    if let Some(tx) = agent_sender_if_started() {
        let _ = tx.unbounded_send(Command::Close { nid });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = nid;
}

#[cfg(target_os = "linux")]
enum Command {
    Show {
        req: u64,
        nid: u64,
        spec: Spec,
        window: Option<AnyWindowHandle>,
    },
    Close {
        nid: u64,
    },
}

#[cfg(target_os = "linux")]
type Sender = futures::channel::mpsc::UnboundedSender<Command>;

#[cfg(target_os = "linux")]
fn agent_slot() -> &'static Mutex<Option<Sender>> {
    static SLOT: OnceLock<Mutex<Option<Sender>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "linux")]
fn agent_sender_if_started() -> Option<Sender> {
    agent_slot().lock().unwrap().clone()
}

/// A session-bus connection with a method timeout: without one, a daemon that never replies
/// (some are activatable waiters, e.g. KDE's `plasma_waitforname`, when the real daemon is not
/// running) hangs `Notify` — and JS's `show` — forever instead of failing into `error`.
#[cfg(target_os = "linux")]
async fn session_connection() -> zbus::Result<zbus::Connection> {
    zbus::conn::Builder::session()?
        .method_timeout(std::time::Duration::from_secs(10))
        .build()
        .await
}

/// Starts the dbus agent on first use and returns its sender. Two tasks, both on gpui's
/// executor, sharing the registry: commands (shown/closed, replies) and signals (desktop
/// clicks and dismissals, forwarded). Connections are zbus's own (internal executor), so
/// awaiting them here does not block the driver threads.
#[cfg(target_os = "linux")]
fn agent_sender(cx: &mut App, bridge: &Bridge) -> Sender {
    let mut slot = agent_slot().lock().unwrap();
    if slot.is_none() {
        use zbus::{MatchRule, MessageStream, message::Type};

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Command>();
        let registry = std::sync::Arc::new(Mutex::new(Registry::default()));
        // The signal task: NotificationClosed → DOM `close`, ActionInvoked("default") →
        // focus the notification's window, then DOM `click`.
        {
            let registry = registry.clone();
            let bridge = bridge.clone();
            cx.spawn(async move |cx| {
                let conn = match session_connection().await {
                    Ok(conn) => conn,
                    Err(e) => {
                        eprintln!("[gpuijs] notifications: no session bus for signals: {e}");
                        return;
                    }
                };
                let rule = match MatchRule::builder()
                    .msg_type(Type::Signal)
                    .interface("org.freedesktop.Notifications")
                {
                    Ok(rule) => rule.build(),
                    Err(e) => {
                        eprintln!("[gpuijs] notifications: bad signal rule: {e}");
                        return;
                    }
                };
                let mut stream = match MessageStream::for_match_rule(rule, &conn, Some(64)).await {
                    Ok(stream) => stream,
                    Err(e) => {
                        eprintln!("[gpuijs] notifications: listening for signals: {e}");
                        return;
                    }
                };
                use futures::StreamExt;
                while let Some(msg) = stream.next().await {
                    let msg = match msg {
                        Ok(msg) => msg,
                        Err(e) => {
                            eprintln!("[gpuijs] notifications: signal stream ended: {e}");
                            return;
                        }
                    };
                    match parse_signal(&msg) {
                        Some(Signal::Closed { id, reason }) => {
                            let nid = registry.lock().unwrap().remove_native(id).map(|(js, _)| js);
                            if let Some(nid) = nid {
                                bridge.event(
                                    HTML,
                                    "notification",
                                    json!({ "nid": nid, "name": "close", "reason": reason }),
                                );
                            }
                        }
                        Some(Signal::ActionInvoked { id, key }) if key == "default" => {
                            let (nid, window) = {
                                let registry = registry.lock().unwrap();
                                (registry.js_for_native(id), registry.window_for_native(id))
                            };
                            if let Some(nid) = nid {
                                let _ = cx.update(|cx| match window {
                                    Some(window) => {
                                        let _ = window.update(cx, |_, window: &mut Window, _| {
                                            window.activate_window();
                                        });
                                    }
                                    None => cx.activate(true),
                                });
                                bridge.event(
                                    HTML,
                                    "notification",
                                    json!({ "nid": nid, "name": "click", "action": key }),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            })
            .detach();
        }
        // The command task: connects lazily per show (retried after failures), so a missing
        // daemon only fails that notification, as an `error` event.
        {
            let bridge = bridge.clone();
            cx.spawn(async move |_| {
                use futures::StreamExt;
                let mut conn: Option<zbus::Connection> = None;
                while let Some(command) = rx.next().await {
                    match command {
                        Command::Show {
                            req,
                            nid,
                            spec,
                            window,
                        } => {
                            if conn.is_none() {
                                conn = session_connection().await.ok();
                            }
                            let Some(conn) = &conn else {
                                reply_error(&bridge, req, nid, "no session bus for notifications");
                                continue;
                            };
                            let replaces_id = registry.lock().unwrap().replaces_id(&spec.tag);
                            let shown = conn
                                .call_method(
                                    Some("org.freedesktop.Notifications"),
                                    "/org/freedesktop/Notifications",
                                    Some("org.freedesktop.Notifications"),
                                    "Notify",
                                    &notify_args(&spec, replaces_id),
                                )
                                .await
                                .and_then(|reply| reply.body().deserialize::<u32>());
                            match shown {
                                Ok(native_id) => {
                                    let displaced = registry
                                        .lock()
                                        .unwrap()
                                        .register(nid, &spec.tag, native_id, window);
                                    if let Some(old) = displaced {
                                        bridge.event(
                                            HTML,
                                            "notification",
                                            json!({ "nid": old, "name": "close", "replaced": true }),
                                        );
                                    }
                                    bridge.event(
                                        HTML,
                                        "notification",
                                        json!({ "req": req, "nid": nid, "nativeId": native_id }),
                                    );
                                }
                                Err(e) => reply_error(&bridge, req, nid, &format!("{e}")),
                            }
                        }
                        Command::Close { nid } => {
                            let native_id = registry.lock().unwrap().remove_js(nid);
                            if let (Some(conn), Some(native_id)) = (&conn, native_id) {
                                let _ = conn
                                    .call_method(
                                        Some("org.freedesktop.Notifications"),
                                        "/org/freedesktop/Notifications",
                                        Some("org.freedesktop.Notifications"),
                                        "CloseNotification",
                                        &native_id,
                                    )
                                    .await;
                            }
                        }
                    }
                }
            })
            .detach();
        }
        *slot = Some(tx);
    }
    slot.as_ref().unwrap().clone()
}

/// One `Notify` call's arguments: `(app_name, replaces_id, app_icon, summary, body, actions,
/// hints, expire_timeout)`, per the freedesktop Notifications spec.
#[cfg(target_os = "linux")]
fn notify_args(
    spec: &Spec,
    replaces_id: u32,
) -> (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, zbus::zvariant::OwnedValue>,
    i32,
) {
    use zbus::zvariant::{OwnedValue, Value};
    let hints = hints(spec.silent)
        .into_iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                OwnedValue::try_from(Value::Bool(value)).expect("a bool hint"),
            )
        })
        .collect();
    (
        spec.app_name.clone(),
        replaces_id,
        spec.icon.clone(),
        spec.title.clone(),
        spec.body.clone(),
        actions(),
        hints,
        EXPIRE_TIMEOUT,
    )
}

/// A `NotificationClosed` / `ActionInvoked` signal from the daemon.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Signal {
    Closed { id: u32, reason: u32 },
    ActionInvoked { id: u32, key: String },
}

/// Parses one incoming dbus message; `None` for anything that is not one of the two signals
/// (the stream carries the whole interface, and the bus other traffic).
#[cfg(target_os = "linux")]
fn parse_signal(msg: &zbus::Message) -> Option<Signal> {
    match msg.header().member()?.as_str() {
        "NotificationClosed" => {
            let (id, reason): (u32, u32) = msg.body().deserialize().ok()?;
            Some(Signal::Closed { id, reason })
        }
        "ActionInvoked" => {
            let (id, key): (u32, String) = msg.body().deserialize().ok()?;
            Some(Signal::ActionInvoked { id, key })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untagged_notifications_never_replace() {
        let mut registry = Registry::default();
        registry.register(1, "", 10, None);
        registry.register(2, "", 11, None);
        assert_eq!(registry.replaces_id(""), 0);
        assert_eq!(registry.replaces_id("missing"), 0);
    }

    #[test]
    fn a_tag_replaces_the_live_notification_with_it() {
        let mut registry = Registry::default();
        assert_eq!(registry.register(1, "chat", 10, None), None);
        assert_eq!(registry.replaces_id("chat"), 10);

        // The replacement takes the tag over; the first notification is displaced.
        assert_eq!(registry.register(2, "chat", 11, None), Some(1));
        assert_eq!(registry.replaces_id("chat"), 11);
        assert_eq!(registry.js_for_native(10), None);
        assert_eq!(registry.js_for_native(11), Some(2));
    }

    #[test]
    fn closing_forgets_the_tag() {
        let mut registry = Registry::default();
        registry.register(1, "chat", 10, None);
        assert_eq!(registry.remove_native(10), Some((1, "chat".into())));
        assert_eq!(registry.replaces_id("chat"), 0);
        assert_eq!(registry.remove_native(10), None);

        registry.register(2, "chat", 11, None);
        assert_eq!(registry.remove_js(2), Some(11));
        assert_eq!(registry.replaces_id("chat"), 0);
        assert_eq!(registry.remove_js(2), None);
    }

    #[test]
    fn every_notification_offers_the_default_action() {
        assert_eq!(actions(), ["default", ""]);
        assert_eq!(hints(false), Vec::<(&str, bool)>::new());
        assert_eq!(hints(true), [("suppress-sound", true)]);
        assert_eq!(EXPIRE_TIMEOUT, -1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn signals_parse_from_the_dbus_messages_the_daemon_sends() {
        use zbus::Message;
        let closed = Message::signal(
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "NotificationClosed",
        )
        .unwrap()
        .build(&(7u32, 2u32))
        .unwrap();
        assert_eq!(
            parse_signal(&closed),
            Some(Signal::Closed { id: 7, reason: 2 })
        );

        let invoked = Message::signal(
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
        )
        .unwrap()
        .build(&(9u32, "default"))
        .unwrap();
        assert_eq!(
            parse_signal(&invoked),
            Some(Signal::ActionInvoked {
                id: 9,
                key: "default".into()
            })
        );

        let other = Message::signal(
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "SomethingElse",
        )
        .unwrap()
        .build(&(1u32,))
        .unwrap();
        assert_eq!(parse_signal(&other), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notify_arguments_follow_the_freedesktop_shape() {
        let spec = Spec {
            app_name: "Fixture".into(),
            title: "Done".into(),
            body: "Build finished".into(),
            icon: "dialog-ok".into(),
            tag: "build".into(),
            silent: true,
        };
        let (app_name, replaces_id, icon, summary, body, actions, hints, expire) =
            notify_args(&spec, 42);
        assert_eq!(app_name, "Fixture");
        assert_eq!(replaces_id, 42);
        assert_eq!(icon, "dialog-ok");
        assert_eq!(summary, "Done");
        assert_eq!(body, "Build finished");
        assert_eq!(actions, ["default", ""]);
        assert_eq!(hints.len(), 1);
        let suppressed: bool = hints["suppress-sound"].clone().try_into().unwrap();
        assert!(suppressed);
        assert_eq!(expire, -1);

        let (_, _, _, _, _, _, hints, _) = notify_args(&Spec::default(), 0);
        assert!(hints.is_empty());
    }
}
