import { AsyncLocalStorage } from "node:async_hooks";
import { readFileSync } from "node:fs";
import { createHead } from "./head.js";
import { createFontResolver } from "./fonts.js";
import { attachHost, hostEvent } from "./native.js";
import { createRenderer } from "./renderer.js";
import { setMetrics } from "./text.js";

export { ClipboardItem, Menu, MenuItem, Notification, Window, app, clipboard, dialog } from "./native.js";
export { assetPath, fetchAsset, trackStops } from "./renderer.js";
export { measureText } from "./text.js";
import { connect } from "./transport.js";

const windows = new Map();
const opened = new Set();
const closed = new Set();
let send;
// The host's font metrics come first; rendering waits for them so measuring text works.
let ready = false;

// The CLI compiles the app's CSS (Tailwind included) and points us at the result. Read once;
// every window open and every font-resolution resend reuses the same text.
let appCssText;
const appCss = () => {
  if (appCssText === undefined) {
    appCssText = process.env.GPUIJS_CSS ? readFileSync(process.env.GPUIJS_CSS, "utf8") : null;
  }
  return appCssText;
};

// Fonts the host can't load itself — woff2 anywhere, http(s) srcs — are resolved here and
// reach the host as data: URLs. Resolution is async; when one lands, every open window's
// stylesheet and injected <style> sheets are re-sent with the rewritten srcs.
const fonts = createFontResolver(() => {
  if (!send) return;
  const css = appCss();
  for (const id of opened) {
    if (css != null) send({ t: "css", text: fonts.rewrite(css), window: id });
    windows.get(id)?.styles.resend();
  }
});

function instance(id = 1) {
  if (!windows.has(id)) {
    const forward = (msg) => {
      // A closed window's components may still finish an animation or async update. Those commits
      // belong to the native window that no longer exists; forwarding them must not reopen it.
      if (!closed.has(id) && windows.has(id)) toHost({ ...msg, window: id });
    };
    const styles = createHead(forward, (css) => fonts.rewrite(css));
    windows.set(id, { renderer: createRenderer(forward, styles), styles, pending: null });
  }
  return windows.get(id);
}

function connectOnce() {
  if (send) return;
  send = connect((msg) => {
    if (msg.t === "event") {
      const id = msg.window ?? 1;
      const target = windows.get(id);
      const closing = msg.type === "window" && msg.name === "close";
      // Mark it closed before `close`/`closed` listeners run: a listener's last state update is
      // dropped too, rather than opening an empty native window again.
      if (closing) {
        closed.add(id);
        target?.renderer.close();
        windows.delete(id);
        opened.delete(id);
      }
      const shell = hostEvent(msg);
      if (!shell && target) withWindow({ id }, () => target.renderer.dispatch(msg));
    }
    if (msg.t === "metrics") {
      setMetrics(msg);
      ready = true;
      for (const [id, win] of windows) {
        if (win.pending) withWindow({ id }, () => win.renderer.render(win.pending));
        win.pending = null;
      }
    }
  });
}

// Each window opens with the options of the app's `new Window(options)`, or a default one the
// first time something reaches the host without one. Building DOM doesn't open it: Vue makes a
// <template> as it loads, before the app's `new Window` runs, and that only goes out at the end
// of the task.
function open(windowOptions = {}, id = 1) {
  if (closed.has(id)) return;
  connectOnce();
  instance(id);
  if (opened.has(id)) return;
  opened.add(id);
  send({ t: "window", options: windowOptions, window: id });
  const css = appCss();
  if (css != null) send({ t: "css", text: fonts.rewrite(css), window: id });
}

const SHELL_MESSAGES = new Set(["app", "menu", "dockmenu", "popup", "dialog", "notification", "clipboard", "protocol"]);

function toHost(msg) {
  connectOnce();
  // Shell calls do not open a window: after the last one closes, `app.quit()` must not recreate one.
  if (!SHELL_MESSAGES.has(msg.t)) open({}, msg.window || 1);
  send(msg);
}

// Stock DOM runtimes ask one global `document` to create nodes. While they mount into a window,
// those factories belong to that window's renderer; outside a mount the default first window keeps
// the browser-compatible behavior. AsyncLocalStorage carries that scope through React's concurrent
// work and framework effects, so a secondary window's components see their own `document.body`.
const windowContext = new AsyncLocalStorage();
let documentWindow = 1;
const currentWindow = () => windowContext.getStore() ?? documentWindow;

/** Runs `callback` with `document.createElement` and friends bound to `win`'s renderer. */
export function withWindow(win, callback) {
  const id = win?.id ?? 1;
  const previous = documentWindow;
  documentWindow = id;
  try {
    return windowContext.run(id, callback);
  } finally {
    documentWindow = previous;
  }
}

attachHost({
  start: open,
  // Connects without opening a window: registering an `open-url` listener calls
  // this (native.js), so a cold deep link can be delivered to a listener that
  // opens the first window itself.
  connect: connectOnce,
  started: () => !!send,
  windowStarted: (id) => opened.has(id),
  // The window whose renderer scope this code is running in (see `withWindow` above), or
  // `null` outside one. Notification uses it to focus the originating window on click,
  // not whichever is focused now.
  scopedWindow: () => windowContext.getStore() ?? null,
  send: toHost,
  render(element, win) {
    const id = win?.id ?? 1;
    const target = instance(id);
    open({}, id);
    if (ready) withWindow({ id }, () => target.renderer.render(element));
    else target.pending = element;
  },
});

const renderer = (id = currentWindow()) => instance(id).renderer;

/** The `<body>` node; portals (`createPortal(el, body())`) render into the window through it. */
export function body() {
  return renderer().body;
}

/** The `<body>` node of one window, for adapters that mount into it directly. */
export function bodyForWindow(win) {
  return renderer(win?.id ?? 1).body;
}

/** The focused host node, or `<body>`, as `document.activeElement` reports it. */
export function activeElement() {
  return renderer().activeElement();
}

/** `ResizeObserver` over host nodes: the host reports an observed node's bounds after layout. */
export class ResizeObserver {
  #callback;
  #inners = new Map();
  #targets = new Map();

  constructor(callback) {
    this.#callback = callback;
  }

  #owner(target) {
    // The constructor may run outside a window's mount scope; the node itself decides which
    // renderer (and therefore which native window) must measure it.
    for (const win of windows.values()) if (win.renderer.owns?.(target)) return win.renderer;
    return renderer();
  }

  #inner(owner) {
    if (!this.#inners.has(owner)) {
      this.#inners.set(owner, new owner.ResizeObserver((entries) => this.#callback(entries, this)));
    }
    return this.#inners.get(owner);
  }

  observe(target) {
    const inner = this.#inner(this.#owner(target));
    this.#targets.set(target, inner);
    inner.observe(target);
  }

  unobserve(target) {
    const inner = this.#targets.get(target);
    this.#targets.delete(target);
    inner?.unobserve(target);
  }

  disconnect() {
    for (const target of [...this.#targets.keys()]) this.unobserve(target);
  }
}

/**
 * `requestAnimationFrame`: runs `callback` about one display frame later, and not while the window
 * is hidden (minimised, covered, on another Space), as browsers pause it in background tabs.
 */
export function requestAnimationFrame(callback) {
  return renderer().requestAnimationFrame(callback);
}

/** `cancelAnimationFrame`. */
export function cancelAnimationFrame(id) {
  renderer().cancelAnimationFrame(id);
}

/**
 * `document.visibilityState`: "hidden" while the window is minimised, covered or on another Space.
 * `document` hears `visibilitychange` when it changes.
 */
export function visibilityState() {
  return renderer().visibilityState();
}

/** Sets `class` on the root `<html>` node, e.g. `setRootClass("dark")`. */
export function setRootClass(className) {
  renderer().setRootClass(className);
}

/** Sets (or, with `null`, removes) an attribute on the root `<html>` node. */
export function setRootAttribute(name, value) {
  renderer().setRootAttribute(name, value);
}

/** Whether the system appearance is dark; `window` hears `appearance` when it changes. */
export function prefersDark() {
  return renderer().prefersDark();
}

/** `document.head`: <style> elements appended to it style the window, after the app's CSS. */
export function head() {
  return instance(currentWindow()).styles.head;
}

/** `document.createElement("style")`, for libraries that inject CSS at runtime. */
export function createStyleElement() {
  return instance(currentWindow()).styles.createStyle();
}

/**
 * `document.createElement`/`createElementNS` for DOM a library builds itself (ApexCharts' SVG,
 * flatpickr's calendar): a host node React doesn't own, shown once attached to one that is.
 */
export function createElement(tag, svg = false) {
  return renderer().createElement(tag, svg);
}

/** `document.createTextNode`, for library-built DOM. */
export function createTextNode(text) {
  return renderer().createTextNode(text);
}

/** `document.createComment`, for Vue's and Solid's anchors. */
export function createComment(data) {
  return renderer().createComment(data);
}

/** `document.createDocumentFragment`, for library-built DOM. */
export function createDocumentFragment() {
  return renderer().createDocumentFragment();
}
