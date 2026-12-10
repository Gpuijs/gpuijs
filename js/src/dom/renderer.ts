// React host config that mirrors host instances into the Rust tree as op batches (one per commit).
import type { ReactNode } from "react";
import type { AppFrame, CommitOp, HostEventPayload, InputFields, JsonValue } from "../protocol/messages.ts";
import type { Fiber } from "react-reconciler";
import type { createHead } from "./head.ts";
import type { StyleDecl } from "./style.ts";
import type { SvgNode } from "../env/svg-geometry.ts";
import { readFile } from "node:fs/promises";
import { createHostReconciler } from "./reconciler.ts";
import { assetPath, dataBytes, fetchAsset, imageBytes, isRemote } from "../env/assets.ts";
import { sameWire, type Props } from "./props.ts";
import { bbox, hitTest, rootBox } from "../env/svg-geometry.ts";
import {
  ConcurrentRoot,
  ContinuousEventPriority,
  DiscreteEventPriority,
  NoEventPriority,
} from "react-reconciler/constants.js";
import { writableClassList, writableStyle } from "./inline-style.ts";
import { createDragSession } from "./dnd.ts";
import { createEditing, isContentEditable } from "./editing.ts";
import { DataTransfer } from "./data-transfer.ts";
import { DetailsNode, DialogNode, ImageNode, imageSize } from "./elements.ts";
import { CanvasNode, MediaNode, mediaUpdate, skia } from "../env/media.ts";
import { decodeImage } from "../env/webgl.ts";
import { waitForHost } from "../protocol/transport.ts";

import { editChildren } from "./child-list.ts";
import { captureOutside, propagate, setEventPhase, STOPPED, trackStops, type TrackedEvent } from "./event-dispatch.ts";
import { DOM_EVENTS, HANDLERS, NON_BUBBLING, WIRE_FOR_DOM, makeDomEvent } from "./event-mapping.ts";
import { checkable, inputTypeOf, isDraggableNode, isRangeInput, on, rangeSpecOf, sanitizeRange, selectionSupported } from "./form-fields.ts";
import { domRect, makeResizeObserver } from "./resize-observer.ts";
import { controlType, createForms } from "./forms.ts";
import { reflectLibraryAttributes, reflectReactAttributes } from "./reflect-attributes.ts";
import { CommentNode, HostNode, INTERACTIVE, TextNode, viewBoxScale, type HostElement, type NodeOperations } from "./host-node.ts";
import { subtree, wireProps } from "./wire-props.ts";

export { trackStops } from "./event-dispatch.ts";
export { sameProps } from "./props.ts";

type StyleElement = ReturnType<ReturnType<typeof createHead>["createStyle"]>;
type HostSheets = ReturnType<typeof createHead>;
type MediaReport = Parameters<typeof mediaUpdate>[1];
type MediaOp = Extract<AppFrame, { t: "media" }>["op"];
type LiveNode = HostElement & { hid: number };
type ElementSeed = {
  hid: number;
  tag: string;
  props: Props;
  parent: HostElement | null;
  seq?: number;
  fiber?: Fiber | null;
  _value?: unknown;
  imperative?: boolean;
  svg?: boolean;
  scrolled?: [number, number];
};
type EventFields = InputFields & {
  dataTransfer?: DataTransfer;
  clipboardData?: DataTransfer;
  relatedTarget?: HostElement | null;
};

export type RendererReport = HostEventPayload & EventFields & { t?: "event" };

type HostDom = NodeOperations & {
  paint(node: HostElement): void;
  media(node: HostElement, op: MediaOp, value?: number): void;
  toggled(node: HostElement): void;
  dialogOpened(node: HostElement): void;
  dialogClosed(node: HostElement): void;
  dialogEvent(node: HostElement, type: "close" | "cancel"): boolean;
  decodeImage(node: HostElement): void;
  probeImage(node: HostElement): void;
  loadImage(node: HostElement): Promise<void>;
  mediaEvent(node: HostElement, msg: MediaReport): void;
  adopt(node: HostElement): HostElement;
};

// React reconciler fiber tag for host elements.
const HOST_COMPONENT = 5;
const noop = () => {};

// A small selector engine for what libraries query host nodes with (cmdk, Radix, ApexCharts): tag,
// #id, .class, [attr], [attr="v"], :not(...), :first/last/only-child, escaped names (`data\\:x`),
// the descendant, child (>) and sibling (+ ~) combinators, and comma lists.
// shortcut: no other pseudo-classes; add them when a library needs one.
const PRESSES = new Set(["mousedown", "mouseup", "click"]);
// Host events that aren't input; the rest get a `settled` once handled (`NOT_INPUT` in src/render.rs).
const NOT_INPUT = new Set(["frame", "resize", "scroll", "benchQuery", "benchSettle", "visibilitychange", "appearance", "menu", "menu-closed", "dialog", "clipboard", "window", "app", "media", "notification", "open-url", "protocol", "selection"]);
// Host-drawn text fields, which report their own keys.
const FIELDS = new Set(["input", "textarea", "select"]);
const LABELABLE = (n: HostElement) => n.tag === "input" || n.tag === "select" || n.tag === "textarea";
const pressButtons: Partial<Record<string, number>> = { pointerdown: 1, mousedown: 1, pointerup: 0, mouseup: 0 };
const POINTER = new Set(["mousemove", "mousedown", "mouseup", "click", "mouseenter", "mouseleave"]);
function outermostSvg(n: HostElement | null) {
  let svg: HostElement | null = null;
  for (let e: HostElement | null = n; e?.tag; e = e.parent) if (e.tag === "svg") svg = e;
  return svg;
}

// The size in the header, else (SVG, AVIF...) by decoding; null if it can't be decoded.
function sizeOf(bytes: Buffer) {
  const size = imageSize(bytes);
  if (size) return size;
  try {
    const { width, height } = decodeImage(bytes);
    return width ? { width, height } : null;
  } catch {
    return null;
  }
}

/** `sheets` (from `createHead`) lets React-rendered `<style>` elements style the window. */
export function createRenderer(send: (frame: AppFrame) => void, sheets?: HostSheets) {
  let nextId = 2;
  let ops: CommitOp[] = [];
  let priority = NoEventPriority;
  // Set when the native window closes: layout can no longer be answered, so measuring must not
  // block the whole JS side waiting for the host.
  let hostClosed = false;
  // The element with focus, as `document.activeElement` reports it (null means <body>).
  let focused: HostElement | null = null;
  // Pressed mouse buttons, as DOM pointer events' `buttons` (drag code ends a drag on a move with none).
  // shortcut: primary button only, tracked from presses JS saw; ask the host if right/middle drags matter.
  let buttons = 0;
  // The node holding pointer capture (`setPointerCapture`), until the release.
  let captured: HostElement | null = null;
  // Keys physically down, from the window-level key reports (the one copy of every press):
  // a keydown for one already here is an auto-repeat. Key-ups are real releases now, so
  // this set is exact whenever the host delivers both halves.
  const downKeys = new Set<string>();
  const instances = new Map<number | null | undefined, HostElement>();
  const { ownerForm, addControlApi, addFormApi, formControls, validateForm } = createForms({
    instances,
    fireInvalid: (control) => {
      const event = domEvent("invalid", control, {}, false);
      fire(control, "invalid", {}, event.defaultPrevented);
    },
    dispatchSubmit,
    dispatchReset,
    resetFormControls,
  });
  // Nodes whose `style` JS wrote since the last flush.
  const restyled = new Set<HostElement>();
  // Canvases drawn on in this task.
  const painted = new Set<HostElement>();
  // Library-built nodes (see HostNode's DOM methods): created and edited outside React commits,
  // so their ops go out at the end of the task, or before a layout sync.
  let flushQueued = false;
  const later = () => {
    if (flushQueued) return;
    flushQueued = true;
    queueMicrotask(() => {
      flushQueued = false;
      flushStyleWrites();
    });
  };
  const dom: HostDom = {
    stylesPending: () => restyled.size > 0,
    // The host gets a canvas's pixels once, after the task that drew on it.
    paint(n) {
      if (!painted.size) queueMicrotask(sendPixels);
      painted.add(n);
    },
    // `play()`, `pause()`, `currentTime = s`... after the commits that made the element.
    media(n, op, value = 0) {
      flush();
      if (n.hid != null) send({ t: "media", id: n.hid, op, value });
    },
    // A details opened or closed: the others in its `name` group close, and `toggle` fires once
    // in a later task, with the state it left and the one it ends in.
    toggled(n) {
      if (n.wasOpen == null) {
        n.wasOpen = !n.open;
        setTimeout(() => {
          const [oldState, newState] = [n.wasOpen, n.open].map((o) => (o ? "open" : "closed"));
          n.wasOpen = null;
          if (oldState === newState) return;
          fire(n, "toggle");
          propagate(Object.assign(new Event("toggle"), { oldState, newState }), n);
        });
      }
      const name = n.getAttribute("name");
      if (n.open && name) for (const o of instances.values()) if (o !== n && o.tag === "details" && o.open && o.getAttribute("name") === name) o.open = false;
    },
    // A dialog took focus to its `autofocus` or first focusable element, else itself; closing gives
    // it back.
    dialogOpened(n) {
      n.restoreFocus = focused;
      const inside = subtree(n).slice(1);
      const focusable = (k: HostElement) => (INTERACTIVE.has(k.tag ?? "") && !on(k.props.disabled)) || k.tabIndex >= 0;
      (inside.find((k) => k.props.autoFocus || k.hasAttribute("autofocus")) ?? inside.find(focusable) ?? n).focus();
    },
    dialogClosed(n) {
      const back = n.restoreFocus;
      n.restoreFocus = null;
      if (back && instances.has(back.hid)) back.focus();
      setTimeout(() => dom.dialogEvent(n, "close"));
    },
    // `cancel` or `close` to React and DOM listeners; false when one cancelled it.
    dialogEvent(n, type) {
      const event = new Event(type, { cancelable: type === "cancel" });
      const react = fire(n, type);
      propagate(event, n);
      return !react.defaultPrevented && !event.defaultPrevented;
    },
    // An <img>'s pixels now, from a local file or a data: URL; a remote one needs `loadImage`.
    // An <img>'s pixels, for a texture or a canvas, when `load` didn't decode them.
    // shortcut: Skia fills the pixels in a later task, so an image in the page drawn right away
    // draws empty; decode on load for attached images too if an app textures one from the page.
    decodeImage(n) {
      const bytes = imageBytes(n.props.src);
      if (!bytes) return;
      try {
        n._image = decodeImage(bytes);
      } catch {
        n._image = null;
      }
    },
    // Its size, now, from the file's header.
    probeImage(n) {
      const bytes = imageBytes(n.props.src);
      if (bytes) n._size = sizeOf(bytes);
    },
    // An <img> loading as in a browser: `load` or `error` once its size is known, and a promise for
    // `decode()`. A detached one (`new Image()`, Three's and Pixi's loaders) is made to be drawn,
    // and Skia only decodes asynchronously: its pixels are decoded before `load` too. One in the
    // page is drawn by the host, so only its header is read.
    loadImage(n) {
      const src = String(n.props.src ?? "");
      if (n.loading?.src === src) return n.loading.done;
      const file = isRemote(src) ? fetchAsset(src) : Promise.resolve(assetPath(src));
      const bytes = src.startsWith("data:") ? Promise.resolve(dataBytes(src)) : file.then((f) => (f ? readFile(f) : Promise.reject()));
      const done = bytes
        .then(async (b) => {
          const size = b ? sizeOf(b) : null;
          if (b && size && !n.parent) n._image = await skia().loadImage(b);
          return size;
        })
        .then(
          (size) => ((n._size = size), size ? "load" : "error"),
          () => ((n._size = null), "error"),
        )
        .then((type) => {
          if (String(n.props.src ?? "") !== src) return;
          fire(n, type);
          propagate(new Event(type), n);
          if (type === "error") throw new DOMException(`The image at ${src} can't be decoded.`, "EncodingError");
        });
      n.loading = { src, done };
      return done;
    },
    // A media element's state changed (the host's report, or its own call): its events, which don't bubble.
    mediaEvent(n, msg) {
      if (!n.media) return;
      for (const type of mediaUpdate(n.media, msg)) {
        fire(n, type);
        propagate(new Event(type), n);
      }
    },
    insert(parent, child, before) {
      child = dom.adopt(child);
      before?.parent === parent ? insert(parent, child, before) : append(parent, child);
      // A drawing JS hit-tests needs its place on screen; and its listeners may come along.
      if (child.tag === "svg" && !outermostSvg(parent)) {
        child.measured = true;
        for (let n: HostElement | null = parent; n?.tag; n = n.parent) {
          n.drawing = true;
          restyled.add(n);
        }
      }
      const svg = outermostSvg(child);
      if (svg) restyled.add(svg);
      later();
    },
    remove(parent, child) {
      // Detached, not freed: libraries attach removed nodes again (ApexCharts' measuring text).
      // shortcut: never freed in the host either; free them once something reports them garbage.
      detach(child);
      child.parent = null;
      if (owned(parent) && live(parent) && live(child)) ops.push({ detach: [parent.hid, child.hid] });
      later();
    },
    touch(n) {
      restyled.add(n);
      later();
    },
    scroll(n, [x, y]) {
      if (!live(n)) return;
      ops.push({ scroll: [n.hid, x, y] });
      later();
    },
    // A field's selection set from JS: pending commits (a `setRangeText` value) go first, so
    // the host clamps against the new text, then the selection itself.
    setSelection(n, start, end, backward) {
      if (!live(n)) return;
      flushStyleWrites();
      send({ t: "setselection", id: n.hid, start, end, backward: Boolean(backward) });
    },
    setText(n, text) {
      const old = n.text ?? "";
      n.text = text;
      editing.textChanged(n as HostElement & { tag?: undefined; text: string }, old);
      if (live(n)) ops.push({ settext: [n.hid, text] });
      later();
    },
    createElement(tag, svg = false) {
      const type = svg ? tag : tag.toLowerCase();
      const inst = node({ hid: nextId++, tag: type, props: {}, fiber: null, parent: null, seq: 0, imperative: true, svg });
      reflectLibraryAttributes(inst, type);
      if (["button", "input", "select", "textarea"].includes(type)) addControlApi(inst);
      if (type === "form") {
        inst.fireSubmit = (prevented) => fire(inst, "submit", {}, prevented);
        inst.fireDelegatedSubmit = (event) => delegatedSubmit(inst, event);
        addFormApi(inst);
      }
      instances.set(inst.hid, inst);
      inst.wired = wire(inst);
      ops.push({ el: [inst.hid, type, inst.wired] });
      later();
      return inst;
    },
    createText(text) {
      const inst = Object.assign(Object.create(TextNode), { dom, hid: nextId++, text: String(text), parent: null });
      instances.set(inst.hid, inst);
      ops.push({ txt: [inst.hid, inst.text] });
      later();
      return inst;
    },
    createComment(data) {
      return Object.assign(Object.create(CommentNode), { dom, comment: String(data ?? ""), parent: null });
    },
    createFragment() {
      // Holds children until they move into a real parent; it never reaches the host.
      return Object.assign(Object.create(HostNode), { dom, nodeType: 11, type: "#document-fragment", props: {}, kids: [], parent: null, imperative: true });
    },
    // Moves a detached library-made node into this renderer, preserving object identity. Solid
    // templates are made at module scope (in the default document) and then mounted into another
    // window; recreating them would break the references the framework updates through.
    adopt(child) {
      return adoptNode(child);
    },
    release(n) {
      unfocusIfInside(n);
      instances.delete(n.hid);
    },
    attributeChanged: (n, name, old) => editing.attributeChanged(n, name, old),
  };
  const editing = createEditing({
    insert: (parent, child, before) => {
      if (parent) dom.insert(parent as HostElement, child as HostElement, before as HostElement | null);
    },
    remove: (parent, child) => dom.remove(parent as HostElement, child as HostElement),
    setText: (n, text) => dom.setText(n as HostElement, text),
    createText: (text) => dom.createText(text),
    createElement: (tag: string, svg?: boolean) => dom.createElement(tag, svg),
    createFragment: () => dom.createFragment(),
    root: () => html,
    instance: (id) => instances.get(id),
    focused: () => focused,
    setFocus: (n) => setFocus(n as HostElement),
    propagate: (event, target) => propagate(event, target as HostElement),
    fire: (target, type) => fire(target as HostElement, type),
    send: (msg) => send(msg),
    later,
  });

  // A geometry read can need its ancestors' boxes too. Mark all requested
  // nodes before flushing so one layout can answer the whole read.
  function markMeasured(node: HostElement) {
    for (let n: HostElement | null = node; n && !n.rect && !n.measured; n = n.parent) {
      n.measured = true;
      if (instances.has(n.hid)) emitProps(n);
    }
  }

  // What all of this renderer's nodes share, so a node holds only its own fields. `style` and
  // `classList` are made on first use: few nodes touch them, and a big mount makes tens of thousands.
  const Shared = Object.create(
    HostNode,
    Object.getOwnPropertyDescriptors({
      dom,
      dispatchHost: dispatch,
      relisten() {
        if (!instances.has(this.hid)) return;
        emitProps(this);
        const svg = outermostSvg(this);
        if (svg && svg !== this) emitProps(svg);
        flush();
      },
      // Ancestors too: layout code measures a node's containers alongside it (a drag handle and its group).
      measure() {
        markMeasured(this);
        flush();
      },
      measureNow(children: readonly HostElement[] = []) {
        markMeasured(this);
        for (const child of children) markMeasured(child);
        flush();
        syncLayout(this);
      },
      setPointerCapture() {
        captured = this;
      },
      releasePointerCapture() {
        if (captured === this) captured = null;
      },
      hasPointerCapture() {
        return captured === this;
      },
      setFocus,
      isFocused() {
        return focused === this;
      },
      get style() {
        return (this._style ??= writableStyle(this, () => queueStyleWrite(this)));
      },
      set style(v: HostElement["style"]) {
        this._style = v;
      },
      get classList() {
        return (this._classList ??= writableClassList(this, () => queueStyleWrite(this)));
      },
      set classList(v: HostElement["classList"]) {
        this._classList = v;
      },
    } satisfies ThisType<HostElement>),
  );
  // Solid's delegated handlers (`el.$$click = fn`; Solid itself listens on `document`) make the host
  // report the element's events, as a listener on it does: else a click finds no target but <body>.
  for (const type of Object.keys(WIRE_FOR_DOM)) {
    Object.defineProperty(Shared, "$$" + type, {
      get() {
        return this.delegated?.[type];
      },
      set(fn) {
        (this.delegated ??= {})[type] = fn;
        this.dom.touch(this);
      },
    });
  }
  // Solid delegates most events but not `submit`, which is synthesized here from a button
  // click or Enter instead of reported by the host, so it has no `WIRE_FOR_DOM` entry; a
  // `$$submit` handler (Solid's delegated form) is invoked by `delegatedSubmit` below.
  Object.defineProperty(Shared, "$$submit", {
    get() {
      return this.delegated?.submit;
    },
    set(fn) {
      (this.delegated ??= {}).submit = fn;
      this.dom.touch(this);
    },
  });
  const kinds: Record<string, object> = { canvas: CanvasNode, video: MediaNode, audio: MediaNode, details: DetailsNode, dialog: DialogNode, img: ImageNode };
  for (const [type, api] of Object.entries(kinds)) kinds[type] = Object.create(Shared, Object.getOwnPropertyDescriptors(api));
  const node = <Seed extends ElementSeed>(fields: Seed): HostElement & Seed => Object.assign(Object.create(kinds[fields.tag] ?? Shared), fields);

  // Re-keys a detached node subtree for this renderer and emits its creation and internal edges.
  // Nodes already connected to another window are left alone: moving live UI across windows is not
  // a DOM operation; this exists for detached templates and library-built DOM.
  function adoptNode(root: HostElement) {
    if (!root?.dom || root.dom === dom || !root.imperative || root.isConnected) return root;
    const migrate = (n: HostElement) => {
      if (n.dom === dom && instances.has(n.hid)) return;
      n.dom?.release?.(n);
      if (n.nodeType === 8) {
        n.dom = dom;
        return;
      }
      if (n.nodeType === 11) {
        n.dom = dom;
        for (const k of n.kids ?? []) migrate(k);
        return;
      }
      if (n.nodeType === 3) {
        n.dom = dom;
        n.hid = nextId++;
        instances.set(n.hid, n);
        ops.push({ txt: [n.hid, n.text ?? ""] });
        return;
      }
      if (n.nodeType !== 1 || n.tag == null) return;
      Object.setPrototypeOf(n, kinds[n.tag] ?? Shared);
      n.dom = dom;
      n.hid = nextId++;
      instances.set(n.hid, n);
      n.wired = wire(n);
      ops.push({ el: [n.hid, n.tag, n.wired] });
      for (const k of n.kids ?? []) {
        migrate(k);
        if (k.hid) ops.push({ append: [n.hid, k.hid] });
      }
    };
    migrate(root);
    return root;
  }
  function queueStyleWrite(node: HostElement) {
    if (!restyled.size) queueMicrotask(flushStyleWrites);
    restyled.add(node);
  }

  function flushStyleWrites() {
    for (const n of restyled) if (instances.has(n.hid)) emitProps(n);
    restyled.clear();
    flush();
  }
  // Blocks until the host has laid out everything sent so far, then takes every measured rect: a
  // browser's forced layout. Outside the host (tests) there is nothing to wait for.
  function syncLayout(node: HostElement) {
    if (hostClosed || !process.env.GPUIJS_SYNC) return;
    const started = process.env.GPUIJS_PROFILE === undefined ? undefined : performance.now();
    sheets?.flush();
    flushStyleWrites();
    send({ t: "sync" });
    const { rects } = waitForHost();
    const entries = Object.entries(rects);
    if (started !== undefined) {
      const elapsed = performance.now() - started;
      if (elapsed > 1000 / 60) {
        console.error(`[gpuijs profile] sync layout ${elapsed.toFixed(2)} ms (${entries.length} rects)`);
        if (process.env.GPUIJS_PROFILE_LAYOUT_CALLERS === "1") {
          const stack = new Error().stack?.split("\n").slice(2, 9).join("\n") ?? "";
          console.error(`[gpuijs profile] layout caller for <${node.tag}>\n${stack}`);
        }
      }
    }
    for (const [id, rect] of entries) dispatch({ type: "resize", id: Number(id), rect, sync: true });
  }
  const html = node({ hid: 0, tag: "html", props: {}, parent: null, scrolled: [0, 0] });
  const body = node({ hid: 1, tag: "body", props: {}, parent: html });
  instances.set(0, html).set(1, body);
  // `<body class>` from the app's index.html, which `gpuijs dev` passes on.
  for (const c of (process.env.GPUIJS_BODY_CLASS ?? "").split(/\s+/).filter(Boolean)) body.classList.add(c);

  const wire = (inst: HostElement) => wireProps(inst, dom.loadImage);

  // A React-rendered <style> (shadcn's ChartStyle) styles the window like one in document.head,
  // while it is mounted.
  function syncStyle(inst: HostElement) {
    if (inst.tag !== "style" || !sheets) return;
    const { dangerouslySetInnerHTML: html, children } = inst.props;
    inst.sheet ??= sheets.createStyle();
    inst.sheet.textContent = (html as { __html?: unknown } | null | undefined)?.__html ?? (typeof children === "string" ? children : "");
  }

  function emitProps(inst: HostElement) {
    // Deleted by React and freed in the host: a library may still write to it (FullCalendar's
    // resize handling after the calendar unmounts).
    if (!live(inst)) return;
    const next = wire(inst);
    if (!sameWire(next, inst.wired)) {
      inst.wired = next;
      ops.push({ set: [inst.hid, next] });
    }
  }

  // A portal may target a container gpuijs doesn't own (Radix Select collects items in a detached
  // DocumentFragment); its children are tracked here but never shown.
  const owned = (parent: HostElement): parent is LiveNode => parent.hid != null;
  // Known to the host: created and not freed (see `forget`).
  const live = (n: HostElement): n is LiveNode => n.hid != null && instances.has(n.hid);
  function detach(child: HostElement) {
    if (!child.parent) return;
    editing.removing(child.parent, child);
    editChildren(child.parent, "remove", child);
  }
  function append(parent: HostElement, child: HostElement) {
    if (child.sheet) sheets?.head.appendChild(child.sheet);
    detach(child);
    child.parent = parent;
    editChildren(parent, "append", child);
    editing.inserted(parent, child);
    if (owned(parent) && live(parent) && live(child)) ops.push({ append: [parent.hid, child.hid] });
  }
  function insert(parent: HostElement, child: HostElement, before: HostElement) {
    if (child.sheet) sheets?.head.appendChild(child.sheet);
    detach(child);
    child.parent = parent;
    editChildren(parent, "insert", child, before);
    editing.inserted(parent, child);
    if (!owned(parent) || !live(parent) || !live(child)) return;
    if (live(before)) return void ops.push({ insert: [parent.hid, child.hid, before.hid] });
    // Before a comment (the host doesn't have it): before the next node it has, else last.
    const kin = parent.kids ?? [];
    const next = kin.slice(kin.indexOf(child) + 1).find(live);
    ops.push(next ? { insert: [parent.hid, child.hid, next.hid] } : { append: [parent.hid, child.hid] });
  }
  function remove(parent: HostElement, child: HostElement) {
    detach(child);
    child.parent = null;
    if (!owned(parent) || !live(parent) || !live(child)) return;
    ops.push({ remove: [parent.hid, child.hid] });
    unfocusIfInside(child);
    forget(child);
  }
  // The host frees a removed node's whole subtree at once, library-built nodes in it included, so
  // they're forgotten here too: a later write to one (a library tidying up its own nodes as it
  // unmounts) then sends nothing naming a node the host no longer has.
  function forget(n: HostElement) {
    instances.delete(n.hid);
    for (const k of n.kids ?? []) forget(k);
  }
  // A removed subtree can't stay focused: focus falls back to nothing (<body>), as in a browser.
  function unfocusIfInside(n: HostElement) {
    if (focused && (focused === n || subtree(n).includes(focused))) setFocus(null);
  }
  function sendPixels() {
    flush();
    for (const n of painted) {
      if (!live(n)) continue;
      const { width, height, data } = n.pixels?.() ?? {};
      if (width && height && data) send({ t: "pixels", id: n.hid, width, height, data });
    }
    painted.clear();
  }
  function flush() {
    if (ops.length) {
      send({ t: "commit", ops });
      ops = [];
    }
    editing.sync();
  }

  const reconciler = createHostReconciler({
    append,
    insert,
    remove,
    flush,
    allocateId: () => nextId++,
    createElement: (fields) => {
      const { tag: type } = fields;
      const inst = node(fields);
      reflectReactAttributes(inst, type);
      if (["button", "input", "select", "textarea"].includes(type)) addControlApi(inst);
      if (type === "form") {
        inst.fireSubmit = (prevented) => fire(inst, "submit", {}, prevented);
        inst.fireDelegatedSubmit = (event) => delegatedSubmit(inst, event);
        addFormApi(inst);
      }
      return inst;
    },
    register: (inst) => instances.set(inst.hid, inst),
    unregister: (inst) => instances.delete(inst.hid),
    queue: (op) => ops.push(op),
    wire,
    syncStyle,
    emitProps,
    textChanged: editing.textChanged,
    release: (inst) => {
      if (inst.sheet) sheets?.head.removeChild(inst.sheet);
      unfocusIfInside(inst);
    },
    setPriority: (p) => { priority = p; },
    getPriority: () => priority,
  });

  const logError = (err: unknown) => console.error(err);
  const root = reconciler.createContainer(body, ConcurrentRoot, null, false, null, "", logError, logError, logError, noop, null);

  const ResizeObserver = makeResizeObserver({ emitProps: (target) => emitProps(target as unknown as HostElement), flush, isLive: (id) => instances.has(id) });

  // Focus from JS (`el.focus()`): React handlers run now; the host focuses the native input or
  // shows `:focus` styles.
  function setFocus(node: HostElement | null) {
    if (focused === node) return;
    const prev = focused;
    focused = node;
    const p = priority;
    priority = DiscreteEventPriority;
    try {
      if (prev && instances.has(prev.hid)) fire(prev, "blur");
      if (node) fire(node, "focus");
    } finally {
      priority = p;
    }
    editing.focusChanged(node);
    ops.push({ focus: node?.hid ?? null });
    flush();
  }

  // `requestAnimationFrame`: every callback asked for runs as the display's next frame begins (the
  // host says when), with one timestamp, as in a browser; what they change is drawn in the frame
  // after. Timed by JS alone, they drifted against the display and an
  // animation's frames reached the screen unevenly. None run while the window is hidden
  // (minimised, covered, another Space), as browsers pause it in background tabs; they run once
  // it shows again.
  let hidden = false;
  let dark = false;
  const frameCallbacks = new Map<number, FrameRequestCallback>();
  let nextFrameId = 1;
  let frameAsked = false;
  function scheduleFrame() {
    if (frameAsked || hidden || !frameCallbacks.size) return;
    frameAsked = true;
    send({ t: "frame" });
  }
  function runFrame() {
    frameAsked = false;
    if (hidden) return;
    const now = performance.now();
    const callbacks = [...frameCallbacks.values()];
    frameCallbacks.clear();
    for (const callback of callbacks) {
      // As in a browser, one throwing doesn't stop the rest.
      try {
        callback(now);
      } catch (e) {
        queueMicrotask(() => {
          throw e;
        });
      }
    }
  }
  // The host draws an input's frame as soon as JS is done with it (see `Msg::Settled`): after
  // React's work for the event (microtasks) and anything it set off for "now" (0 ms timers).
  let settling = false;
  function settleSoon() {
    if (settling) return;
    settling = true;
    setTimeout(() => {
      settling = false;
      send({ t: "settled" });
    }, 0);
  }
  // `selectionchange` on `document`, once for any number of caret moves in a task.
  let selectionNotice: ReturnType<typeof setTimeout> | null = null;
  function notifySelection() {
    selectionNotice ??= setTimeout(() => {
      selectionNotice = null;
      globalThis.document?.dispatchEvent?.(new Event("selectionchange"));
    }, 0);
  }
  function setHidden(next: boolean) {
    if (hidden === next) return;
    hidden = next;
    globalThis.document?.dispatchEvent?.(new Event("visibilitychange"));
    scheduleFrame();
  }

  // HTML5 drag and drop (dnd.ts): the session fires its events through the same
  // pipeline as a host event — `document` capture listeners, React handlers, then
  // DOM listeners bubbling to `document`/`window` — and reports whether any of them
  // canceled it (the `dragstart` abort and the drop-allowed test both read that).
  function fireDrag(type: string, target: HostElement, msg: EventFields) {
    const cancelable = ["dragstart", "dragenter", "dragover", "drop"].includes(type);
    const domEv = makeDomEvent(type, { bubbles: true, cancelable }, {
      clientX: msg.clientX ?? 0,
      clientY: msg.clientY ?? 0,
      ctrlKey: Boolean(msg.ctrlKey),
      metaKey: Boolean(msg.metaKey),
      shiftKey: Boolean(msg.shiftKey),
      altKey: Boolean(msg.altKey),
      button: 0,
      buttons: type === "dragend" ? 0 : 1,
      dataTransfer: msg.dataTransfer,
      relatedTarget: msg.relatedTarget ?? null,
    });
    // A native DragEvent (where one exists) would not carry our transfer; ours must win.
    if (msg.dataTransfer && domEv.dataTransfer !== msg.dataTransfer) {
      try {
        Object.defineProperty(domEv, "dataTransfer", { value: msg.dataTransfer, configurable: true });
      } catch {}
    }
    Object.defineProperty(domEv, "target", { value: target, configurable: true });
    const path: HostElement[] = [];
    for (let n: HostElement | null = target; n; n = n.parent) path.push(n);
    Object.defineProperty(domEv, "composedPath", { value: () => [...path, globalThis.document, globalThis].filter(Boolean), configurable: true });
    captureOutside(domEv);
    const prev = priority;
    priority = type === "dragover" || type === "drag" ? ContinuousEventPriority : DiscreteEventPriority;
    try {
      const event = fire(target, type, msg, domEv.defaultPrevented);
      bubbleDomEvent(domEv, target);
      return { defaultPrevented: event.defaultPrevented || domEv.defaultPrevented };
    } finally {
      priority = prev;
    }
  }

  // The drag cursor rides the injected-styles channel (as react-resizable-panels'
  // drag cursor does): one `* { cursor: ... !important }` sheet while a drag runs,
  // swapped between the copy/link/not-allowed cursors the host can show. `move` has
  // no gpui cursor, so it shows `grabbing`.
  let dragCursorStyle: StyleElement | null = null;
  function setDragCursor(effect: "copy" | "link" | "move" | "not-allowed" | null) {
    if (!sheets) return;
    if (!effect) {
      if (dragCursorStyle) {
        sheets.head.removeChild(dragCursorStyle);
        dragCursorStyle = null;
      }
      return;
    }
    dragCursorStyle ??= sheets.createStyle();
    if (dragCursorStyle.parentNode !== sheets.head) sheets.head.appendChild(dragCursorStyle);
    const css = effect === "move" ? "grabbing" : effect === "link" ? "alias" : effect;
    const text = `*{cursor:${css}!important}`;
    if (dragCursorStyle.textContent !== text) dragCursorStyle.textContent = text;
  }

  // The source a press on `target` would drag: the innermost draggable ancestor-or-self.
  // A press starting in a text field never climbs out of it (the field keeps the press).
  function dragSourceOf(target: HostElement) {
    for (let n: HostElement | null = target; n?.tag; n = n.parent) {
      if (isDraggableNode(n)) return n;
      if (n === target && FIELDS.has(n.tag)) return null;
    }
    return null;
  }

  const dnd = createDragSession<HostElement>({
    fireDrag,
    sourceOf: dragSourceOf,
    isAlive: (n) => Boolean(n?.tag && instances.has(n.hid)),
    setCursor: setDragCursor,
  });

  // The node under the pointer for a host message a drag cares about, from the raw
  // message (before pointer capture or press-target rewriting can lose it): `hit`
  // is the deepest hit element the host saw (regardless of wired listeners — an
  // unwired row inside a wired list), so delegated drag handlers get the row as
  // `event.target` and can `closest()` from it. Without it, moves report their
  // innermost wired ancestor (inside an <svg>, the drawn element under the point),
  // a release its own wired element, and the `document` fallback the press stamp
  // for a release (not the release box — `known: false` there) or <body> for a move
  // no element reported. Ordinary (non-drag) routing is untouched: `dispatchTo`
  // still resolves `id`/`target` as before.
  function dragTargetOf(msg: RendererReport) {
    let node = (msg.hit != null && instances.get(msg.hit)) || (msg.type === "document" ? instances.get(msg.target) ?? body : instances.get(msg.id) ?? body);
    if (msg.clientX != null && msg.clientY != null && (msg.type === "mousemove" || msg.type === "mouseup" || msg.type === "document" || msg.type === "filedrop")) node = svgTarget(node, msg.clientX, msg.clientY) ?? node;
    return node;
  }

  // Host event -> React handlers, bubbling through instance parents like react-dom.
  // Pointer capture: moves and the release go to the capturing node wherever the pointer is, and
  // the release ends it (vaul captures on press and ends its drag on the release).
  function dispatch(msg: RendererReport) {
    if (!NOT_INPUT.has(msg.type)) settleSoon();
    if (msg.type === "visibilitychange") return setHidden(Boolean(msg.hidden));
    if (msg.type === "frame") return runFrame();
    // The system's light/dark appearance: `window` hears it for `matchMedia("(prefers-color-scheme)")`.
    if (msg.type === "appearance") {
      dark = Boolean(msg.dark);
      return globalThis.dispatchEvent?.(new Event("appearance"));
    }
    // A benchmark driver (the host's `bench`): where an element is, and when an injected input's
    // events have been handled, their commits (sent in order before this) included.
    if (msg.type === "benchQuery" && msg.selector != null && msg.req != null) {
      const el = body.querySelectorAll(msg.selector)[msg.index ?? 0];
      const r = el?.getBoundingClientRect();
      const active = globalThis.document?.activeElement as unknown as HostElement | null | undefined;
      const activeText = active ? `${active.tag ?? active.tagName ?? ""}${active.id ? "#" + active.id : ""}${active.className ? "." + String(active.className).trim().split(/\s+/).join(".") : ""}` : null;
      const rect = r
        ? {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
            value: (el.value ?? null) as JsonValue,
            checked: el.checked ?? null,
            disabled: el.disabled ?? null,
            text: (el.textContent ?? "").slice(0, 240),
            scrollTop: el.scrollTop ?? 0,
            scrollHeight: el.scrollHeight ?? 0,
            containsActive: active ? el.contains?.(active) === true : false,
            active: activeText,
          }
        : null;
      return send({ t: "bench", req: msg.req, rect });
    }
    if (msg.type === "benchSettle" && msg.req != null) {
      const { req } = msg;
      return setTimeout(() => send({ t: "bench", req }), 0);
    }
    // OS file drops (dnd.ts): the host forwards gpui's platform drag steps
    // instead of the synthetic mouse events it makes from them; the external
    // session turns each step into dragenter/dragover/dragleave/drop. A pending
    // step whose enter was missed starts the session here.
    if (msg.type === "filedrop") {
      const target = dragTargetOf(msg);
      if (msg.phase === "entered") dnd.externalEnter(target, msg, msg.paths);
      else if (msg.phase === "pending") {
        if (!dnd.externalMove(target, msg)) dnd.externalEnter(target, msg, msg.paths);
      } else if (msg.phase === "submit") dnd.externalDrop(target, msg);
      else if (msg.phase === "exited") dnd.externalExit(msg);
      return;
    }
    if (captured && !instances.has(captured.hid)) captured = null;
    // HTML5 drag (dnd.ts) sees pointer messages before pointer capture rewrites them,
    // with their real targets — the capture node is not the element under the pointer.
    // Moves/releases it consumes become drag events; everything else falls through.
    if (msg.type === "mousedown") {
      // A press while a drag is pending/running means its release was never delivered
      // here (released over another window, say): abandon the stale session.
      if (dnd.interested()) dnd.reset();
      dnd.notePress();
    }
    if (msg.type === "keydown" && msg.key === "Escape" && dnd.escape(msg)) return;
    {
      const up = msg.type === "mouseup" || (msg.type === "document" && msg.events?.includes("pointerup"));
      const move = msg.type === "mousemove" || (msg.type === "document" && !up && msg.events?.includes("pointermove"));
      if ((up || move) && dnd.interested()) {
        const done = up
          ? dnd.up(dragTargetOf(msg), msg, {
              // A `document` release is normally stamped with the press box, not the
              // release box (`known: false`); the host's `hit` is the release box.
              known: msg.type !== "document" || (msg.hit != null && instances.has(msg.hit)),
              // Only a click actually bundled into this message was swallowed with
              // it; a click the host sends separately must still be suppressed.
              bundledClick: msg.type === "document" && msg.events?.includes("click"),
            })
          : dnd.move(dragTargetOf(msg), msg);
        if (done) {
          if (up) captured = null;
          return;
        }
      }
    }
    // The click after a real drag is suppressed (a bundled document click is handled
    // in `dispatchTo`, where the other events of its bundle still fire). A script's
    // own `el.click()` carries no host position/target and is not the drag's click.
    if (msg.type === "click" && (dnd.active() || ((msg.clientX != null || msg.target != null) && dnd.takeSuppressClick()))) return;
    if (!captured) return dispatchTo(msg);
    if (msg.type === "mousemove" || msg.type === "mouseup") {
      dispatchTo({ ...msg, id: captured.hid, target: null });
    } else if (msg.type === "document" && msg.events?.some((e) => e === "pointermove" || e === "pointerup")) {
      const up = msg.events.includes("pointerup");
      dispatchTo({ ...msg, type: up ? "mouseup" : "mousemove", id: captured.hid, target: null });
      const rest = msg.events.filter((e) => !["pointermove", "mousemove", "pointerup", "mouseup"].includes(e));
      if (rest.length) dispatchTo({ ...msg, events: rest });
      if (!up) return;
    } else {
      return dispatchTo(msg);
    }
    if (msg.type !== "mousemove") captured = null;
  }

  // The nearest common inclusive ancestor of two nodes (the press and release boxes): a
  // browser's click target when the press and the release land on different elements.
  function commonAncestor(a: HostElement, b: HostElement) {
    const ancestors = new Set();
    for (let n: HostElement | null = a; n; n = n.parent) ancestors.add(n);
    for (let n: HostElement | null = b; n; n = n.parent) if (ancestors.has(n)) return n;
    return a;
  }

  function dispatchTo(msg: RendererReport) {
    const initial = instances.get(msg.id);
    if (!initial) return;
    let target: HostElement = initial;
    // The host reports a press from the innermost listener; the DOM target is the innermost box
    // under the pointer, inside it (FullCalendar finds its event with `ev.target.closest()`).
    if (PRESSES.has(msg.type) && msg.target != null) target = instances.get(msg.target) ?? target;
    if (msg.type === "media" && msg.event) return dom.mediaEvent(target, { ...msg, event: msg.event });
    if (msg.type === "caret" && msg.node != null && msg.offset != null) {
      return editing.hostEvent(target, { ...msg, type: "caret", node: msg.node, offset: msg.offset });
    }
    if ((msg.type === "textinput" || msg.type === "composition") && msg.text != null) {
      return editing.hostEvent(target, { ...msg, type: msg.type, text: msg.text });
    }
    if (msg.type === "resize" && msg.rect) {
      const old = target.rect;
      target.rect = msg.rect;
      if (old?.width !== msg.rect.width || old?.height !== msg.rect.height) {
        // Observers hear about sizes a sync took after the code that asked has run, as in a browser.
        const notify = () => target.observers?.forEach((o) => o.notify(target));
        msg.sync ? queueMicrotask(notify) : notify();
      }
      return;
    }
    if (POINTER.has(msg.type) && msg.clientX != null && msg.clientY != null) {
      const inner = svgTarget(target, msg.clientX, msg.clientY);
      if (msg.type !== "mousedown" && msg.type !== "mouseup" && msg.type !== "click") hoverSvg(msg.type === "mouseleave" ? null : inner, msg);
      if (inner && msg.type !== "mouseenter" && msg.type !== "mouseleave") target = inner;
    }
    if (msg.type === "scroll" && msg.scrollLeft != null && msg.scrollTop != null) {
      const before = [...(target.scrolled ?? [msg.scrollLeft, msg.scrollTop])];
      const at: [number, number] = [msg.scrollLeft, msg.scrollTop];
      target.scrolled ? target.scrolled.splice(0, 2, ...at) : (target.scrolled = at);
      // The first report only says the box scrolls; the page's scroll is `document`'s, heard by `window`.
      if (msg.init) return;
      // The content moved in the window by exactly the scroll delta: shift cached boxes with it,
      // keeping them valid for synchronous readers (svg hit-testing) without a re-measure.
      const [dx, dy] = [at[0] - before[0], at[1] - before[1]];
      if (dx || dy) {
        for (const n of subtree(target).slice(1)) {
          if (n.rect?.x != null && n.rect.y != null) n.rect = { ...n.rect, x: n.rect.x - dx, y: n.rect.y - dy };
        }
      }
      if (target === html) return void globalThis.document?.dispatchEvent?.(new Event("scroll", { bubbles: true }));
    }
    if (msg.type === "change") {
      target.seq = msg.seq;
      // The host already shows what was typed; only library-built inputs keep it as an attribute,
      // and a range, which the host draws from the value it is sent.
      if (target.imperative || isRangeInput(target)) target.value = msg.value;
      else target._value = msg.value;
      if (msg.selStart != null) {
        target._selectionStart = msg.selStart;
        target._selectionEnd = msg.selEnd;
        target._selectionDirection = msg.selDirection ?? "none";
        notifySelection();
      }
    }
    // A caret/selection move in a native field (no edit): fields read back what the host shows.
    if (msg.type === "selection") {
      target._selectionStart = msg.selStart ?? 0;
      target._selectionEnd = msg.selEnd ?? 0;
      target._selectionDirection = msg.selDirection ?? "none";
      notifySelection();
      return;
    }
    // A native input gained or lost focus; skip echoes of focus JS already applied.
    if (msg.type === "focus") {
      if (focused === target) return;
      if (focused && instances.has(focused.hid)) fire(focused, "blur");
      focused = target;
      editing.focusChanged(target);
    }
    if (msg.type === "blur") {
      if (focused !== target) return;
      focused = null;
      editing.focusChanged(null);
    }
    const prev = priority;
    // Like react-dom: presses and keys are discrete; pointer movement is continuous.
    const moving = ["mouseenter", "mouseleave", "mousemove"].includes(msg.type) || msg.events?.includes("pointermove");
    priority = moving ? ContinuousEventPriority : DiscreteEventPriority;
    try {
      if (msg.type === "document") {
        // Pointer events no element reported bubble from the innermost box the host saw under the
        // pointer (else <body>) to `document`.
        const from = (msg.target != null && instances.get(msg.target)) || body;
        // The host also reports where the release landed (`hit`, the deepest box under it).
        // A browser's click targets the nearest common ancestor of the press and release
        // boxes, so a press on a submit button released outside it clicks their shared
        // ancestor (the form), not the button: it must not submit or activate the button.
        // No recorded release keeps the press box as the click target, as before.
        const hit = msg.hit != null ? instances.get(msg.hit) : null;
        const clickTarget = hit ? commonAncestor(from, hit) : from;
        const seen = [];
        for (const type of msg.events ?? []) {
          // A click bundled into a drag's release (or following an Escape-cancelled
          // drag as this bundle) must not fire, though its release still does.
          if (type === "click" && (dnd.active() || dnd.takeSuppressClick())) continue;
          const preToggle = type === "click" ? preFlip(clickTarget) : null;
          const event = domEvent(type, type === "click" ? clickTarget : from, msg, true);
          seen.push(event);
          if (type === "click" && !event.defaultPrevented) {
            submitFrom(clickTarget, { type: "click" });
            activate(clickTarget, preToggle?.input ?? null);
          } else if (preToggle) preToggle.undo();
        }
        // A press no element reported can still start a drag (its innermost box is
        // the stamp): pending like any other, unless a listener canceled it.
        if (msg.events?.includes("mousedown") && !seen.some((e) => e.defaultPrevented)) dnd.begin(from, msg);
        return;
      }
      if (target === html) {
        // Window-level keys go to the app's `document` listeners (Escape to dismiss, shortcuts),
        // from the element JS focused, as a browser targets the active element: MUI's menus close
        // on Escape and move on arrow keys in their own onKeyDown. Fields report their own keys.
        // `keyup` arrives here on the physical release (the host's root listener), never with
        // its keydown: held-key repeats are keydowns with `repeat` set and no keyup between.
        if (msg.type === "keydown" || msg.type === "keyup") {
          const kid = msg.key?.length === 1 ? msg.key.toLowerCase() : msg.key;
          msg.repeat = msg.type === "keydown" && kid != null && downKeys.has(kid);
          if (kid != null) msg.type === "keydown" ? downKeys.add(kid) : downKeys.delete(kid);
        }
        const { t, id, type, ...init } = msg;
        const dom = makeDomEvent(type, { bubbles: true, cancelable: true }, init);
        const el = focused && instances.has(focused.hid) && !FIELDS.has(focused.tag ?? "") ? focused : null;
        if (!el) {
          propagate(dom, body);
        } else {
          captureOutside(dom);
          const event = fire(el, type, msg, dom.defaultPrevented);
          if (event.defaultPrevented) dom.preventDefault();
          if (!event.isPropagationStopped()) bubbleDomEvent(dom, el);
        }
        // A window-level wheel (rare: the host reports wheels from the wired element) is
        // answered like any other, so canceling it stops the host's scrolling too.
        if (type === "wheel" && msg.seq != null) send({ t: "wheel", seq: msg.seq, prevented: dom.defaultPrevented });
        if (type === "keydown") keyDefault(msg, dom.defaultPrevented);
        return;
      }
      // Browser order: `document`'s capture listeners, React's handlers, then DOM listeners bubbling
      // up to `document`, all before any effect React runs for it (Radix registers outside-press
      // listeners after opening). Cancelling in capture cancels for React too: Radix Select ignores
      // the release of the press that opened it that way.
      // Clipboard events carry a DataTransfer as their `clipboardData`: pre-filled and read-only
      // in a `paste` (handlers read what would be pasted), empty and writable in a `copy`/`cut`
      // (a canceled one's `setData` is what reaches the clipboard instead of the selection).
      if (["copy", "cut", "paste"].includes(msg.type) && msg.seq != null) {
        const dt = new DataTransfer();
        if (msg.type === "paste") {
          dt._dragMode("readwrite");
          dt.setData("text/plain", msg.text ?? "");
          dt._dragMode("readonly");
        }
        msg.clipboardData = dt;
      }
      const types: [string, boolean][] = msg.type === "change" && target.tag === "select" ? [...DOM_EVENTS.change, ["change", true]] : DOM_EVENTS[msg.type];
      const dom = (types ?? []).map(([type, bubbles]) => newDomEvent(type, target, msg, bubbles));
      for (const e of dom) captureOutside(e);
      // Legacy pre-activation: flip a checkable under the click target before dispatch
      // (handlers read the new `checked`); a canceled click reverts it below.
      const preToggle = msg.type === "click" ? preFlip(target) : null;
      const event = fire(target, msg.type, msg, dom.some((e) => e.defaultPrevented));
      for (const e of dom) bubbleDomEvent(e, target);
      // Cancelable wheel: the host applied gpui's scrolling for this event synchronously,
      // before JS saw it, and undoes exactly that delta when this answer says a handler
      // canceled. Sent now — before the `settled` this dispatch's start scheduled — so the
      // undo lands before the settled draw presents the scrolled frame.
      if (msg.type === "wheel" && msg.seq != null) {
        send({ t: "wheel", seq: msg.seq, prevented: event.defaultPrevented || dom.some((e) => e.defaultPrevented) });
      }
      // The deferred clipboard default runs only when this answer is not canceled (see the
      // host's `clipboard_answer`): a canceled copy/cut writes what the handler's
      // `clipboardData.setData` collected instead of the selection, a canceled paste inserts
      // nothing. Sent before the `settled`, like the wheel answer.
      if (["copy", "cut", "paste"].includes(msg.type) && msg.seq != null && msg.clipboardData && target.hid != null) {
        const prevented = event.defaultPrevented || dom.some((e) => e.defaultPrevented);
        // An explicit `setData("text/plain", ...)` is the override — even an empty string,
        // which still clears the clipboard in a browser; no `setData` at all is no override.
        const overridden = prevented && msg.type !== "paste" && msg.clipboardData.types.includes("text/plain");
        send({ t: "clipboard", id: target.hid, seq: msg.seq, prevented, ...(overridden ? { text: msg.clipboardData.getData("text/plain") } : {}) });
      }
      if (!event.defaultPrevented) submitFrom(target, msg);
      if (msg.type === "keydown") {
        const preventedHere = event.defaultPrevented || dom.some((e) => e.defaultPrevented);
        if (preventedHere) suppressedKeys.set(msg.key + (msg.shiftKey ? "+shift" : ""), performance.now());
        keyDefault(msg, preventedHere, "input");
      }
      if (msg.type === "click" && !event.defaultPrevented && !dom.some((e) => e.defaultPrevented)) activate(target, preToggle?.input ?? null);
      else if (preToggle) preToggle.undo();
      // An uncanceled press on a draggable element may become a drag (dnd.ts);
      // canceling `mousedown` (React or DOM) is the opt-out, as in a browser.
      if (msg.type === "mousedown" && !event.defaultPrevented && !dom.some((e) => e.defaultPrevented)) dnd.begin(target, msg);
    } finally {
      priority = prev;
    }
  }

  // The element under the pointer inside an <svg> at or below `node`: the host draws the svg as
  // one image and only knows its box, so the element is found by geometry. Null off any drawing.
  function svgTarget(node: HostElement, x: number, y: number) {
    const svgs = node.tag === "svg" ? [node] : subtree(node).filter((n) => n.tag === "svg" && !outermostSvg(n.parent));
    for (const svg of svgs.reverse()) {
      // The pointer can reach a drawing that nothing measured yet (the listener is its container):
      // its box is asked for and reported by the next frame. Laying out on the spot would block
      // every move, as drawings mount under the pointer (a chart tooltip's marks) or stay hidden.
      if (!svg.rect) svg.measure?.();
      const r = svg.rect ?? {};
      if (r.x == null || r.y == null || r.width == null || r.height == null || x < r.x || y < r.y || x > r.x + r.width || y > r.y + r.height) continue;
      const [k, ox, oy] = viewBoxScale(svg, r);
      return (hitTest(svg as unknown as SvgNode, (x - r.x) / k + ox, (y - r.y) / k + oy) as HostElement | null) ?? svg;
    }
    return null;
  }
  // Moving between elements of a drawing fires what a browser would: out/leave on the one left,
  // over/enter on the one entered (ApexCharts' and jsVectorMap's tooltips listen for these).
  let svgHover: HostElement | null = null;
  function hoverSvg(next: HostElement | null, msg: EventFields) {
    if (next === svgHover) return;
    const prev = svgHover;
    svgHover = next;
    // The host matches `:hover` on it (TailAdmin's map regions are filled from CSS).
    ops.push({ hover: next?.hid ?? null });
    flush();
    const chain = (n: HostElement | null) => {
      const out = [];
      for (let e: HostElement | null = n; e?.tag; e = e.parent) {
        out.push(e);
        if (e.tag === "svg" && !outermostSvg(e.parent)) break;
      }
      return out;
    };
    const [from, to] = [chain(prev), chain(next)];
    // React's onPointerEnter/Leave too (MUI X Charts highlights a pie slice so); the outermost
    // <svg> is a box the host reports itself.
    const react = (n: HostElement, type: string) => (n.tag !== "svg" || outermostSvg(n.parent)) && fire(n, type, msg);
    if (prev) for (const type of ["pointerout", "mouseout"]) domEvent(type, prev, msg, true);
    for (const n of from.filter((n) => !to.includes(n))) {
      for (const type of ["pointerleave", "mouseleave"]) domEvent(type, n, msg, false);
      react(n, "mouseleave");
    }
    if (next) for (const type of ["pointerover", "mouseover"]) domEvent(type, next, msg, true);
    for (const n of to.filter((n) => !from.includes(n)).reverse()) {
      for (const type of ["pointerenter", "mouseenter"]) domEvent(type, n, msg, false);
      react(n, "mouseenter");
    }
  }

  // A DOM event at `target`: its listeners, then (if it bubbles) its ancestors', `document`'s and `window`'s.
  function domEvent(type: string, target: HostElement, msg: EventFields, bubbles: boolean) {
    const event = newDomEvent(type, target, msg, bubbles);
    propagate(event, target);
    return event;
  }
  function newDomEvent(type: string, target: HostElement, msg: EventFields, bubbles: boolean) {
    const pressed = pressButtons[type];
    if (pressed != null) buttons = pressed;
    const { clientX = 0, clientY = 0 } = msg;
    // Page coordinates are <body>'s, which scrolls with the page: what an absolutely positioned
    // child of <body> is placed by (jsVectorMap's tooltip follows `pageY`). Measured from the
    // first pointer event on.
    if (!body.measured) body.measure?.();
    const [pageX, pageY] = [clientX - (body.rect?.x ?? 0), clientY - (body.rect?.y ?? 0)];
    const { key, ctrlKey = false, metaKey = false, shiftKey = false, altKey = false } = msg;
    const { deltaX = 0, deltaY = 0, deltaZ = 0, deltaMode = 0 } = msg;
    const { animationName, elapsedTime, propertyName } = msg;
    const init = { button: 0, buttons, isPrimary: true, pointerType: "mouse", clientX, clientY, pageX, pageY, key, repeat: Boolean(msg.repeat), ctrlKey, metaKey, shiftKey, altKey, deltaX, deltaY, deltaZ, deltaMode, animationName, elapsedTime, propertyName, pseudoElement: msg.pseudoElement ?? "", ...(msg.clipboardData ? { clipboardData: msg.clipboardData } : {}) };
    const event = makeDomEvent(type, { bubbles, cancelable: true }, init);
    Object.defineProperty(event, "target", { value: target, configurable: true });
    // The DOM path, not the internal EventTarget a listener ran on: FullCalendar reads the target as
    // `composedPath()[0]`.
    const path: HostElement[] = [];
    for (let n: HostElement | null = target; n; n = n.parent) path.push(n);
    Object.defineProperty(event, "composedPath", { value: () => [...path, globalThis.document, globalThis].filter(Boolean) });
    return event;
  }
  // The target's and its ancestors' listeners, then (if it bubbles) `document`'s and `window`'s.
  // A `document` that keeps capture listeners apart (`dispatchCapture`) ran those already.
  function bubbleDomEvent(event: Event, target: HostElement) {
    propagate(event, target, true);
  }

  // `target` and the host nodes above it in the component tree, innermost first: as in react-dom, a
  // portal's events bubble to the component that rendered it (a Select list in a Drawer), not to
  // the node it is mounted in. Nodes React didn't create follow the host tree.
  function reactPath(target: HostElement) {
    const path: HostElement[] = [];
    if (!target.fiber) {
      for (let node: HostElement | null = target; node; node = node.parent) path.push(node);
      return path;
    }
    // A detached fiber's stateNode is null (React clears it on deletion): no node to fire on.
    for (let f: Fiber | null = target.fiber; f; f = f.return) if (f.tag === HOST_COMPONENT && f.stateNode) path.push(f.stateNode);
    return path;
  }

  // Runs React handlers for `type` from `target` up through its ancestors, like react-dom.
  function fire(target: HostElement, type: string, msg: EventFields = {}, prevented = false) {
    let stopped = false;
    const { key, clientX = 0, clientY = 0 } = msg;
    const { deltaX = 0, deltaY = 0, deltaZ = 0, deltaMode = 0 } = msg;
    const event = {
      type,
      key,
      repeat: Boolean(msg.repeat),
      clientX,
      clientY,
      pageX: clientX,
      pageY: clientY,
      deltaX,
      deltaY,
      deltaZ,
      deltaMode,
      target,
      currentTarget: target,
      // Primary-button press with no modifiers: what routers' links and Radix triggers check for.
      button: 0,
      pointerType: "mouse",
      ctrlKey: msg.ctrlKey ?? false,
      metaKey: msg.metaKey ?? false,
      shiftKey: msg.shiftKey ?? false,
      altKey: msg.altKey ?? false,
      animationName: msg.animationName,
      propertyName: msg.propertyName,
      elapsedTime: msg.elapsedTime,
      pseudoElement: msg.pseudoElement,
      // Drag events carry the session's transfer (and the target left/entered); see dnd.ts.
      ...(msg.dataTransfer ? { dataTransfer: msg.dataTransfer } : {}),
      ...(msg.clipboardData ? { clipboardData: msg.clipboardData } : {}),
      ...(msg.relatedTarget !== undefined ? { relatedTarget: msg.relatedTarget } : {}),
      defaultPrevented: prevented,
      preventDefault() {
        event.defaultPrevented = true;
      },
      isDefaultPrevented: () => event.defaultPrevented,
      stopPropagation() {
        stopped = true;
      },
      isPropagationStopped: () => stopped,
      persist: noop,
    };
    Object.assign(event, { nativeEvent: event });
    const invokeReactHandler = (node: HostElement, prop: string) => {
      const handler = node.props?.[prop];
      if (typeof handler === "function") handler.call(node.props, event);
    };
    // Capture phase (`onPointerDownCapture`...) from the root down, then bubbling back up.
    const path = NON_BUBBLING.has(type) ? [target] : reactPath(target);
    for (const node of NON_BUBBLING.has(type) ? [] : [...path].reverse()) {
      if (stopped) break;
      event.currentTarget = node;
      for (const prop of HANDLERS[type] ?? []) invokeReactHandler(node, prop + "Capture");
    }
    for (const node of path) {
      if (stopped) break;
      event.currentTarget = node;
      for (const prop of HANDLERS[type] ?? []) invokeReactHandler(node, prop);
    }
    return event;
  }

  // A click's default actions for checkable inputs: one toggles itself, and a label clicks its
  // control (a radio hidden `sr-only` behind a styled dot) or focuses a text field.
  function activate(target: HostElement, preInput: HostElement | null = null) {
    for (let n: HostElement | null = target; n?.tag; n = n.parent) {
      if (checkable(n)) {
        // Already flipped before the click dispatched (preFlip): only the
        // input/change tail remains. Otherwise this is a label-forwarded toggle.
        if (n === preInput) return postToggle(n);
        return toggle(n);
      }
      // A details' summary opens and closes it.
      if (n.tag === "summary" && n.parent?.tag === "details" && n.parent.kids?.find((k) => k.tag) === n) {
        n.parent.open = !n.parent.open;
        return flush();
      }
      if (n.tag === "label") {
        const id = n.props.htmlFor;
        const control = id != null ? [...instances.values()].find((i) => i.props?.id === id) : subtree(n).find(LABELABLE);
        if (control && checkable(control)) {
          const pre = flipCheckable(control);
          const ev = fire(control, "click");
          if (pre) {
            if (ev.defaultPrevented) pre.undo();
            else postToggle(control);
          }
        } else control?.focus();
        return;
      }
      // A button or link inside a label is what was clicked.
      if (INTERACTIVE.has(n.tag ?? "")) return;
    }
  }
  // The flip half of a toggle: guards, radio peers, and the `checked` flip itself,
  // with no events. Clicks run this BEFORE dispatching (legacy pre-activation: click
  // handlers read the new `checked`, and ReactDOM dispatches its synthetic `change`
  // during the click); `undo` restores it when the click is canceled.
  function flipCheckable(input: HostElement) {
    const radio = inputTypeOf(input) === "radio";
    if (on(input.props.disabled) || (radio && input.checked)) return null;
    // Uncontrolled radios in the group give up their check; React re-renders controlled ones.
    const peers: HostElement[] = [];
    if (radio && input.props.name != null)
      for (const n of instances.values())
        if (n !== input && checkable(n) && n.props.name === input.props.name && n.checked && n.props.checked == null) peers.push(n);
    for (const n of peers) {
      n.checked = false;
      emitProps(n);
    }
    const before = input.checked;
    input.checked = !before;
    return {
      input,
      undo() {
        input.checked = before;
        for (const n of peers) {
          n.checked = true;
          emitProps(n);
        }
        emitProps(input);
      },
    };
  }
  // The checkable under a click target, resolved the way `activate` resolves it, or
  // null when activation belongs to a label, summary, or interactive element instead.
  function preFlip(target: HostElement) {
    for (let n: HostElement | null = target; n?.tag; n = n.parent) {
      if (checkable(n)) return flipCheckable(n);
      if (n.tag === "summary" && n.parent?.tag === "details" && n.parent.kids?.find((k) => k.tag) === n) return null;
      if (n.tag === "label") return null;
      if (INTERACTIVE.has(n.tag ?? "")) return null;
    }
    return null;
  }
  // The event tail of a toggle whose flip already happened: `change` to React
  // handlers, then DOM `input`/`change` (Vue's checkbox v-model listens for `change`).
  function postToggle(input: HostElement) {
    fire(input, "change");
    for (const type of ["input", "change"]) domEvent(type, input, {}, true);
    // A controlled input keeps the optimistic `_checked` until React commits the new
    // `checked` prop: deleting it here reverts the host's `:checked` before a concurrent
    // re-render (often multi-pass) lands.
    if (input.props.checked != null) input._restoreChecked = true;
    emitProps(input);
    flush();
  }
  function toggle(input: HostElement) {
    if (!flipCheckable(input)) return;
    postToggle(input);
  }

  // A key's default action once its listeners let it: Escape closes the topmost modal
  // dialog, and Tab moves focus through the focusable elements.
  // A press in a native field is reported twice — targeted at the field, and at the window —
  // so the field-targeted copy never runs the default: the window copy always follows, and a
  // held key's repeats then count in full, wherever focus is.
  // A press a field listener cancelled suppresses the default its window copy would run.
  const suppressedKeys = new Map<string, number>();
  function keyDefault(msg: RendererReport, prevented: boolean, copy: "window" | "input" = "window") {
    if (copy !== "window" || prevented || (msg.key != null && editing.keydown({ ...msg, key: msg.key }))) return;
    const sig0 = msg.key + (msg.shiftKey ? "+shift" : "");
    if (performance.now() - (suppressedKeys.get(sig0) ?? -1000) < 100) return;
    // Enter or Space presses the focused summary, button or link: its click handlers run, then
    // the click's default actions (a summary toggles its details), exactly as a mouse click's.
    if ((msg.key === "Enter" || msg.key === " ") && focused && instances.has(focused.hid)) {
      // The pressed element is fixed now: a handler moving focus must not retarget the click.
      const pressed = focused;
      // Links answer Enter only: Space scrolls the page in a browser, it never clicks them.
      const activatable =
        pressed.tag === "summary" ||
        pressed.tag === "button" ||
        (msg.key === "Enter" && pressed.tag === "a" && (pressed.props.href || pressed.hasAttribute?.("href")));
      if (activatable && !on(pressed.props.disabled)) {
        // The same pipeline as a host click: DOM listeners (Vue's, Solid's) hear it too.
        const dom = DOM_EVENTS.click.map(([type, bubbles]) => newDomEvent(type, pressed, msg, bubbles));
        for (const e of dom) captureOutside(e);
        const event = fire(pressed, "click", {}, dom.some((e) => e.defaultPrevented));
        for (const e of dom) bubbleDomEvent(e, pressed);
        if (!event.defaultPrevented && !dom.some((e) => e.defaultPrevented)) {
          submitFrom(pressed, { type: "click" });
          activate(pressed);
        }
      }
      return;
    }
    if (msg.key !== "Escape" && msg.key !== "Tab") return;
    if (msg.key === "Escape") {
      [...instances.values()].findLast((n) => n.tag === "dialog" && n.isModal)?.requestClose?.();
    } else {
      tabNavigate(msg.shiftKey);
    }
  }

  // Tab moves focus as a browser's does: positive `tabindex` first in ascending order, then the
  // interactive elements and `tabindex="0"` ones in tree order. `Shift+Tab` walks backwards.
  function tabNavigate(backward?: boolean) {
    // Hidden means no box, so nothing to focus: a closed dialog or details (their summary
    // excepted), a `hidden` attribute or `display: none` on the node or an ancestor.
    const hidden = (n: HostElement) => {
      for (let e: HostElement | null = n; e?.tag; e = e.parent) {
        if (e !== n && e.tag === "details" && !e.open) {
          // The first summary shows even closed — and so does everything inside it.
          let inside = false;
          for (let a: HostElement | null = n; a && a !== e; a = a.parent) if (a.tag === "summary" && a.parent === e) inside = true;
          if (!inside && !(n.tag === "summary" && n.parent === e)) return true;
        }
        if (e.tag === "dialog" && !e.open) return true;
        if (on(e.props.hidden) || e.hasAttribute?.("hidden")) return true;
        if (((e.props.style as StyleDecl | undefined)?.display ?? e.style?.display) === "none") return true;
      }
      return false;
    };
    const focusable = (n: HostElement) => n.isConnected && !hidden(n) && n.tabIndex >= 0 && !(INTERACTIVE.has(n.tag ?? "") && on(n.props.disabled));
    // A modal dialog traps focus: Tab cycles inside it, as the pointer is blocked outside it.
    const modal = [...instances.values()].findLast((n) => n.tag === "dialog" && n.isModal);
    const order = subtree(modal ?? body).filter((n) => n !== body && focusable(n));
    order.sort((a, b) => {
      const [ta, tb] = [a.tabIndex, b.tabIndex].map((t) => (t > 0 ? t : Number.MAX_SAFE_INTEGER));
      return ta - tb;
    });
    if (!order.length) return;
    const at = focused ? order.indexOf(focused) : -1;
    const next = backward
      ? order[(at <= 0 ? order.length : at) - 1]
      : order[(at + 1) % order.length];
    next?.focus();
  }

  // Delegated `$$submit` handlers (Solid's form) on the form and its ancestors, innermost
  // first, as Solid's document handler would run them. Skipped when Solid registered its own
  // document delegation for submit, which runs them during `domEvent`'s bubble instead.
  function delegatedSubmit(form: HostElement, event: TrackedEvent) {
    if ((globalThis.document as (Document & { _$DX_DELEGATE?: Set<string> }) | undefined)?._$DX_DELEGATE?.has("submit")) return;
    for (let n: HostElement | null = form; n && !event[STOPPED]; n = n.parent) {
      const fn = n.delegated?.submit;
      if (!fn) continue;
      setEventPhase(event, n, 3);
      typeof fn === "function" ? fn.call(n, event) : fn.handleEvent?.(event);
    }
    setEventPhase(event, null, 0);
  }

  // One submit dispatch for every framework: the DOM event (Vue's and Solid's `addEventListener`
  // handlers, a react-dom app's root listener, and an assigned `form.onsubmit`, whose setter
  // registers it as a DOM listener), delegated `$$submit` handlers, then the React `onSubmit`
  // handlers (and the lowercase `onsubmit` prop spelling), seeded with whether the DOM side
  // prevented it.
  function dispatchSubmit(form: HostElement) {
    const domSubmitted = domEvent("submit", form, {}, true);
    delegatedSubmit(form, domSubmitted);
    return fire(form, "submit", {}, domSubmitted.defaultPrevented);
  }

  // One reset dispatch, mirroring `dispatchSubmit`: DOM listeners first, then the React
  // `onReset` handlers (and the lowercase `onreset` spelling).
  function dispatchReset(form: HostElement) {
    const domReset = domEvent("reset", form, {}, true);
    return fire(form, "reset", {}, domReset.defaultPrevented);
  }

  // A reset's other half: every control of the form goes back to its default value (its
  // `defaultValue`/`defaultChecked`, a select's `defaultSelected` option or its first).
  function resetFormControls(form: HostElement) {
    for (const c of formControls(form)) {
      if (c.tag === "button") continue;
      if (c.tag === "select") {
        const options: HostElement[] = [];
        const walk = (n: HostElement): void => {
          for (const k of n.kids ?? []) (k.tag === "option" ? options.push(k) : walk(k));
        };
        walk(c);
        const chosen = options.find((o) => o.props?.defaultSelected ?? o.props?.selected) ?? options[0];
        c.value = chosen ? String(chosen.props?.value ?? chosen.getAttribute?.("value") ?? (chosen.kids ?? []).map((k) => k.text ?? "").join("")) : "";
      } else if (controlType(c) === "checkbox" || controlType(c) === "radio") {
        c.checked = Boolean(c.props?.defaultChecked ?? (c.getAttribute?.("checked") != null && c.getAttribute?.("checked") !== "false"));
        if (c.props?.checked != null) c._restoreChecked = true;
      } else {
        c.value = String(c.props?.defaultValue ?? c.getAttribute?.("value") ?? "");
      }
      emitProps(c);
    }
    flush();
  }

  // The browser's default actions for form buttons: clicking a submit button submits its
  // form, clicking a reset button resets it, and Enter in a text field submits.
  function submitFrom(target: HostElement, msg: Pick<RendererReport, "type" | "key">) {
    let source: HostElement | null = null;
    if (msg.type === "click") {
      for (let n: HostElement | null = target; n && !source; n = n.parent)
        if (n.tag === "button" || (n.tag === "input" && ["submit", "reset"].includes(String(n.props?.type ?? n.getAttribute?.("type") ?? "").trim().toLowerCase()))) source = n;
      // A button's type is ASCII case-insensitive, and `disabled` is a presence attribute:
      // `disabled=""` (or any value) disables, so "" must not read as false here.
      const buttonType = String(source?.props?.type ?? source?.getAttribute?.("type") ?? "submit").trim().toLowerCase();
      if (source && (on(source.props?.disabled) || source.hasAttribute?.("disabled"))) return;
      if (source && buttonType === "reset") {
        const form = ownerForm(source);
        if (form && !dispatchReset(form).defaultPrevented) resetFormControls(form);
        return;
      }
      if (source && buttonType !== "submit") return;
    } else if (msg.type === "keydown" && msg.key === "Enter" && target.tag === "input") {
      source = target;
    }
    if (!source) return;
    const formId = source.props.form;
    let form: HostElement | null | undefined = null;
    if (formId) form = [...instances.values()].find((i) => i.tag === "form" && i.props.id === formId);
    else for (let n = source.parent; n && !form; n = n.parent) if (n.tag === "form") form = n;
    if (!form) return;
    // Constraint validation runs first, unless the form or submitter opts out; an invalid
    // control blocks the submit event itself.
    const noValidate = form.props?.noValidate || form.hasAttribute("novalidate") || source.props?.formNoValidate || source.hasAttribute?.("formnovalidate");
    if (!noValidate && !validateForm(form)) return;
    const submitted = dispatchSubmit(form);
    // `<form method="dialog">` closes its dialog instead, returning the submit button's value.
    if (submitted.defaultPrevented || String(form.props.method ?? "").toLowerCase() !== "dialog") return;
    let dialog = form.parent;
    while (dialog && dialog.tag !== "dialog") dialog = dialog.parent;
    dialog?.close?.(source.tag === "button" ? (source.getAttribute("value") ?? undefined) : undefined);
  }

  return {
    render(element: ReactNode) {
      reconciler.updateContainer(element, root, null, null);
    },
    /** The `<body>` host node, for `document.body` (portals mount into it). */
    body,
    ResizeObserver,
    /** Whether `node` belongs to this renderer's window. */
    owns: (node: unknown) => (node as { dom?: unknown } | null | undefined)?.dom === dom,
    measureElements(elements: readonly Element[]): DOMRect[] {
      const nodes: HostElement[] = [];
      for (const element of elements) {
        const node = element as unknown as HostElement;
        if (node?.dom !== dom) throw new TypeError("Expected elements from the same GPUiJS window");
        nodes.push(node);
      }
      if (nodes.length) {
        for (const node of nodes) markMeasured(node);
        flush();
        syncLayout(nodes[0]);
      }
      return nodes.map((node) => domRect(node.rect ?? {}));
    },
    /** Marks the native window closed: pending callbacks stop and forced layout becomes a no-op. */
    close() {
      hostClosed = true;
      frameCallbacks.clear();
      dnd.reset();
    },
    /** `document.activeElement`: the focused host node, or <body>. */
    activeElement: () => focused ?? body,
    setRootClass(className: string) {
      html.props = { ...html.props, className };
      emitProps(html);
      flush();
    },
    /** An attribute on <html> (MUI's `data-mui-color-scheme`); `null` removes it. */
    setRootAttribute(name: string, value: string | null) {
      const { [name]: _, ...rest } = html.props;
      html.props = value == null ? rest : { ...rest, [name]: String(value) };
      emitProps(html);
      flush();
    },
    /** Whether the system appearance is dark, as `(prefers-color-scheme: dark)` matches. */
    prefersDark: () => dark,
    dispatch,
    requestAnimationFrame(callback: FrameRequestCallback) {
      const id = nextFrameId++;
      frameCallbacks.set(id, callback);
      scheduleFrame();
      return id;
    },
    cancelAnimationFrame: (id: number) => frameCallbacks.delete(id),
    /** `document.visibilityState`: "hidden" while the window is minimised, covered or on another Space. */
    visibilityState: () => (hidden ? "hidden" : "visible"),
    /** `document.createElement(NS)`, `createTextNode`, `createComment`, `createDocumentFragment` for library-built DOM. */
    createElement: (tag: string, svg?: boolean) => dom.createElement(tag, svg),
    createTextNode: (text: string) => dom.createText(text),
    createComment: (data: string) => dom.createComment(data),
    createDocumentFragment: () => dom.createFragment(),
  };
}
