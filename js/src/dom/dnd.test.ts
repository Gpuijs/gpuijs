import { isOp, lastSetProps, opsOf } from "../../test-validation.ts";
import type { AppFrame } from "../protocol/messages.ts";
import {
  waitForRender as tick,
  captureRender as setup,
  testListener,
  type TestEvent,
  h,
} from "../../test-fixtures.ts";
import type { HostElement } from "./host-node.ts";
import type { RendererReport } from "./renderer.ts";
import { expect, test } from "bun:test";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DataTransfer, osFileFromPath } from "./data-transfer.ts";
import { createHead } from "./head.ts";
import { createRenderer } from "./renderer.ts";

// The host's message shapes (see src/render/events.rs): a press reports its innermost box
// as `target`, a move its innermost wired element as `id`, and a release both (the
// release's own element as `id`, the press box still as `target`).
type Hit = { hid?: number };
const down = (el: Hit, inner: Hit, x = 0, y = 0, extra: Partial<RendererReport> = {}): RendererReport => ({ t: "event", id: el.hid, target: inner.hid, type: "mousedown", clientX: x, clientY: y, ...extra });
const move = (el: Hit, x: number, y = 0, extra: Partial<RendererReport> = {}): RendererReport => ({ t: "event", id: el.hid, type: "mousemove", clientX: x, clientY: y, ...extra });
const up = (el: Hit, inner: Hit, x: number, y = 0, extra: Partial<RendererReport> = {}): RendererReport => ({ t: "event", id: el.hid, target: inner.hid, type: "mouseup", clientX: x, clientY: y, ...extra });
const click = (el: Hit, inner: Hit): RendererReport => ({ t: "event", id: el.hid, target: inner.hid, type: "click" });
// The host's OS file-drop steps (src/render/events.rs `filedrop`): id is `<html>`, the
// deepest hit under the pointer rides along as `hit`, like a move's.
const filedrop = (phase: RendererReport["phase"], hit: Hit | null, paths: readonly string[], x = 100, y = 0, extra: Partial<RendererReport> = {}): RendererReport => ({ t: "event", id: 0, type: "filedrop", phase, paths, hit: hit?.hid, clientX: x, clientY: y, ...extra });

test("DataTransfer carries data, types and items, with the drag modes", () => {
  const dt = new DataTransfer();
  dt.setData("text", "hello");
  dt.setData("TEXT/HTML", "<b>hi</b>");
  dt.setData("url", "https://example.test/");
  expect(dt.getData("text/plain")).toBe("hello");
  expect(dt.getData("text/html")).toBe("<b>hi</b>");
  expect(dt.getData("text/uri-list")).toBe("https://example.test/");
  expect(dt.types).toEqual(["text/plain", "text/html", "text/uri-list"]);
  expect(Array.from(dt.files)).toEqual([]);
  expect(dt.items).toHaveLength(3);
  expect(dt.items[0]).toMatchObject({ kind: "string", type: "text/plain" });
  let asString: string | null = null;
  dt.items[0].getAsString((s) => (asString = s));
  expect<string | null>(asString).toBe("hello");
  expect(dt.items[0].getAsFile()).toBeNull();

  dt.items.add("added", "text/plain");
  expect(dt.getData("text")).toBe("added");
  dt.clearData("text/html");
  expect(dt.types).toEqual(["text/plain", "text/uri-list"]);
  expect(dt.items).toHaveLength(2);

  // effectAllowed/dropEffect take only their enumerated values.
  dt.effectAllowed = "move";
  dt.effectAllowed = "bogus";
  expect(dt.effectAllowed).toBe("move");
  dt.dropEffect = "copy";
  dt.dropEffect = "bogus";
  expect(dt.dropEffect).toBe("copy");

  // Protected (moving over a target): data hidden, writes ignored, effects locked.
  dt._dragMode("protected");
  expect(dt.getData("text/plain")).toBe("");
  expect(dt.types).toContain("text/plain");
  dt.setData("text/plain", "nope");
  dt.effectAllowed = "all";
  dt._dragMode("readwrite");
  expect(dt.getData("text/plain")).toBe("added");
  expect<string>(dt.effectAllowed).toBe("move");

  // Readonly (drop): data reads, writes are ignored.
  dt._dragMode("readonly");
  expect(dt.getData("text/plain")).toBe("added");
  dt.setData("text/plain", "nope");
  dt._dragMode("readwrite");
  expect(dt.getData("text/plain")).toBe("added");
});

test("draggable is a reflected property and wires press/move/release to the host", async () => {
  let src!: HostElement, zone!: HostElement;
  const { sent } = setup(
    h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; } }, "x"),
      h("div", { id: "zone", ref: (n) => { zone = n; }, onDragOver: (e) => e.preventDefault(), onDrop: () => {} })),

  );
  await tick();
  expect(src.draggable).toBe(true);
  src.draggable = false;
  expect(src.draggable).toBe(false);
  expect(src.getAttribute("draggable")).toBe("false");
  src.draggable = true;
  expect(src.getAttribute("draggable")).toBe("true");

  const eventsOf = (el: HostElement) => opsOf(sent).filter(isOp("el")).find(({ el: [id] }) => id === el.hid)?.el[2].events
    ?? lastSetProps(opsOf(sent), el.hid)?.events;
  await tick();
  expect(eventsOf(src)).toEqual(expect.arrayContaining(["mousedown", "mousemove", "mouseup"]));
  expect(eventsOf(zone)).toEqual(expect.arrayContaining(["mousemove", "mouseup"]));
});

test("a full drag round-trips its data and suppresses the click", async () => {
  const log: string[] = [];
  let src!: HostElement, inner!: HostElement, zone!: HostElement, clicks = 0;
  const name = (n: HostElement | null) => n?.getAttribute?.("id");
  function App() {
    return h("div", { onClick: () => clicks++ },
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { log.push(`dragstart@${name(e.currentTarget)}`); e.dataTransfer.setData("text/plain", "item-1"); e.dataTransfer.effectAllowed = "move"; },
        onDragEnd: (e) => log.push(`dragend@${name(e.currentTarget)}:${e.dataTransfer.dropEffect}`),
        onDrag: (e) => log.push(`drag@${name(e.currentTarget)}`),
      }, h("b", { id: "inner", ref: (n) => { inner = n; } }, "label")),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragEnter: (e) => log.push(`dragenter@${name(e.currentTarget)}<-${name(e.relatedTarget) ?? "null"}`),
        onDragOver: (e) => { log.push(`dragover@${name(e.currentTarget)}:${JSON.stringify(e.dataTransfer.getData("text/plain"))}`); e.preventDefault(); e.dataTransfer.dropEffect = "move"; },
        onDrop: (e) => { log.push(`drop@${name(e.currentTarget)}:${e.dataTransfer.getData("text/plain")}:${e.dataTransfer.dropEffect}`); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();

  r.dispatch(down(src, inner));
  r.dispatch(move(src, 2)); // below the threshold: a plain mousemove, no drag yet
  expect(log).toEqual([]);
  r.dispatch(move(zone, 100));
  r.dispatch(move(zone, 120));
  r.dispatch(up(zone, inner, 120));
  r.dispatch(click(src, inner));
  expect(log).toEqual([
    "dragstart@src",
    "dragenter@zone<-null",
    'dragover@zone:""',
    "drag@src",
    'dragover@zone:""',
    "drag@src",
    "drop@zone:item-1:move",
    "dragend@src:move",
  ]);
  expect(clicks).toBe(0);
});

test("without a canceled dragover there is no drop, but dragend still fires", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x"), onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`) }),
      h("div", { id: "zone", ref: (n) => { zone = n; }, onDragOver: () => log.push("dragover"), onDrop: () => log.push("drop") }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch(up(zone, src, 100));
  expect(log).toEqual(["dragover", "dragend:none"]);
});

test("canceling dragstart aborts the drag and leaves the press ordinary", async () => {
  const log: string[] = [];
  let src!: HostElement;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { log.push("dragstart"); e.preventDefault(); },
        onDragEnd: () => log.push("dragend"),
        onMouseMove: () => log.push("mousemove"),
        onMouseUp: () => log.push("mouseup"),
        onClick: () => log.push("click"),
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(src, 100));
  r.dispatch(move(src, 120));
  r.dispatch(up(src, src, 120));
  r.dispatch(click(src, src));
  expect(log).toEqual(["dragstart", "mousemove", "mouseup", "click"]);
});

test("canceling mousedown prevents the drag from starting", async () => {
  const log: string[] = [];
  let src!: HostElement;
  function App() {
    return h("span", {
      id: "src", draggable: true, ref: (n) => { src = n; },
      onMouseDown: (e) => e.preventDefault(),
      onDragStart: () => log.push("dragstart"),
      onMouseMove: () => log.push("mousemove"),
    });
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(src, 100));
  expect(log).toEqual(["mousemove"]);
});

test("dragleave/dragenter pair across nested targets, with relatedTarget", async () => {
  const log: string[] = [];
  let src!: HostElement, outer!: HostElement, innerZone!: HostElement;
  const name = (n: HostElement | null) => n?.getAttribute?.("id") ?? "null";
  const rec = (type: string) => (e: TestEvent) => log.push(`${type}:t=${name(e.target)}:c=${name(e.currentTarget)}:r=${name(e.relatedTarget)}`);
  function App() {
    return h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("div", {
        id: "outer", ref: (n) => { outer = n; },
        onDragEnter: rec("dragenter"), onDragLeave: rec("dragleave"),
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push(`drop:t=${name(e.target)}:c=${name(e.currentTarget)}`); e.preventDefault(); },
      }, h("div", { id: "innerZone", ref: (n) => { innerZone = n; }, onDragEnter: rec("dragenter"), onDragLeave: rec("dragleave"), onDragOver: (e) => e.preventDefault() })));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(outer, 50));
  r.dispatch(move(innerZone, 60));
  r.dispatch(move(outer, 50));
  r.dispatch(up(outer, src, 50));
  expect(log).toEqual([
    "dragenter:t=outer:c=outer:r=null",
    "dragleave:t=outer:c=outer:r=innerZone",
    "dragenter:t=innerZone:c=innerZone:r=outer",
    "dragenter:t=innerZone:c=outer:r=outer",
    "dragleave:t=innerZone:c=innerZone:r=outer",
    "dragleave:t=innerZone:c=outer:r=outer",
    "dragenter:t=outer:c=outer:r=innerZone",
    "drop:t=outer:c=outer",
  ]);
});

test("Escape cancels the drag: dragend fires, no drop, the click is suppressed", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => e.dataTransfer.setData("text/plain", "x"),
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`),
        onMouseUp: () => log.push("mouseup"),
        onClick: () => log.push("click"),
      }),
      h("div", { id: "zone", ref: (n) => { zone = n; }, onDragOver: (e) => e.preventDefault(), onDrop: () => log.push("drop") }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch({ t: "event", id: 0, type: "keydown", key: "Escape" });
  // The release after an Escape-cancel is an ordinary mouseup; its click is eaten.
  r.dispatch(up(zone, src, 100));
  r.dispatch(click(src, src));
  expect(log).toEqual(["dragend:none", "mouseup"]);
});

test("a dropEffect the source did not allow negotiates to no drop", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "copy"; },
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => { e.preventDefault(); e.dataTransfer.dropEffect = "move"; },
        onDrop: () => log.push("drop"),
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch(up(zone, src, 100));
  expect(log).toEqual(["dragend:none"]);
});

test("DOM drag listeners (Vue/Solid style) drive a drag", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true,
        ref: (n) => {
          if (!n || (n as HostElement & { _dndWired?: boolean })._dndWired) return;
          (n as HostElement & { _dndWired?: boolean })._dndWired = true;
          src = n;
          n.addEventListener("dragstart", testListener((e) => { log.push("dragstart"); e.dataTransfer.setData("text/plain", "dom"); }));
          n.addEventListener("dragend", testListener((e) => log.push(`dragend:${e.dataTransfer.dropEffect}`)));
        },
      }),
      h("div", {
        id: "zone",
        ref: (n) => {
          if (!n || (n as HostElement & { _dndWired?: boolean })._dndWired) return;
          (n as HostElement & { _dndWired?: boolean })._dndWired = true;
          zone = n;
          n.addEventListener("dragover", testListener((e) => { log.push("dragover"); e.preventDefault(); e.dataTransfer.dropEffect = "copy"; }));
          n.addEventListener("drop", testListener((e) => { log.push(`drop:${e.dataTransfer.getData("text/plain")}`); e.preventDefault(); }));
        },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch(up(zone, src, 100));
  expect(log).toEqual(["dragstart", "dragover", "drop:dom", "dragend:copy"]);
});

test("the drag cursor sheet follows the negotiated effect and is removed after", async () => {
  const styleSent: AppFrame[] = [];
  const sent: AppFrame[] = [];
  const r = createRenderer((msg) => sent.push(msg), createHead((msg) => styleSent.push(msg)));
  let src!: HostElement, zone!: HostElement;
  r.render(
    h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => { e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "move"; } }),
      h("div", { id: "zone", ref: (n) => { zone = n; }, onDragOver: (e) => { e.preventDefault(); e.dataTransfer.dropEffect = "move"; }, onDrop: (e) => e.preventDefault() })),
  );
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  await tick();
  // "move" has no gpui cursor: the sheet shows grabbing (see events.md).
  expect(styleSent.at(-1)).toEqual({ t: "styles", sheets: ["*{cursor:grabbing!important}"] });
  r.dispatch(up(zone, src, 100));
  await tick();
  expect(styleSent.at(-1)).toEqual({ t: "styles", sheets: [] });
});

test("a document release drops on the last dragover target", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push(`drop:${e.dataTransfer.getData("text/plain")}`); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  // No element reported the release: the host bundles pointerup/mouseup/click at `document`.
  r.dispatch({ t: "event", id: 0, type: "document", events: ["pointerup", "mouseup", "click"], target: src.hid, clientX: 100, clientY: 0 });
  expect(log).toEqual(["drop:x"]);
});

test("issue 1: a document release without a bundled click still suppresses the separate click", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement, ancestor!: HostElement;
  function App() {
    return h("div", { id: "ancestor", ref: (n) => { ancestor = n; }, onClick: () => log.push("ancestor-click") },
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push("drop"); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  // The release lands on the clickable ancestor's unwired area, so the host
  // reports it at `document` without a click (the click it sends separately).
  r.dispatch({ t: "event", id: 0, type: "document", events: ["pointerup", "mouseup"], target: src.hid, clientX: 100, clientY: 0 });
  r.dispatch(click(ancestor, src));
  expect(log).toEqual(["drop"]);
});

test("issue 1: a click bundled into the document release is swallowed once, not the next click", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", { onClick: () => log.push("click") },
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push("drop"); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch({ t: "event", id: 0, type: "document", events: ["pointerup", "mouseup", "click"], target: src.hid, clientX: 100, clientY: 0 });
  // A later, genuine press+click is not the drag's click and must fire.
  r.dispatch(down(src, src));
  r.dispatch(click(src, src));
  expect(log).toEqual(["drop", "click"]);
});

test("issue 2: delegated drag handlers see the deepest hit row as the target", async () => {
  const log: string[] = [];
  let src!: HostElement, list!: HostElement, rows: Record<string, HostElement> = {};
  const idOf = (n: HostElement | null) => n?.getAttribute?.("id");
  function App() {
    return h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("ul", {
        id: "list", ref: (n) => { list = n; },
        onMouseMove: (e) => log.push(`mousemove:t=${idOf(e.target)}:c=${idOf(e.currentTarget)}`),
        onDragOver: (e) => { log.push(`dragover:t=${idOf(e.target)}:c=${idOf(e.currentTarget)}:row=${idOf(e.target.closest("li"))}`); e.preventDefault(); },
        onDrop: (e) => { log.push(`drop:t=${idOf(e.target)}:c=${idOf(e.currentTarget)}:row=${idOf(e.target.closest("li"))}`); e.preventDefault(); },
      },
        h("li", { id: "row1", ref: (n) => { if (n) rows.row1 = n; } }, "one"),
        h("li", { id: "row2", ref: (n) => { if (n) rows.row2 = n; } }, "two")));
  }
  const { r } = setup(h(App));
  await tick();
  // Ordinary moves keep their wired routing (`hit` is for drags): target stays the list.
  r.dispatch(move(list, 10, 0, { hit: rows.row2.hid }));
  r.dispatch(down(src, src));
  // The host shapes after the fix: `id` is the innermost wired element (the list),
  // `hit` the deepest element under the pointer (the unwired row).
  r.dispatch(move(list, 100, 0, { hit: rows.row2.hid }));
  r.dispatch(up(list, src, 100, 0, { hit: rows.row2.hid }));
  expect(log).toEqual([
    "mousemove:t=list:c=list",
    "dragover:t=row2:c=list:row=row2",
    "drop:t=row2:c=list:row=row2",
  ]);
});

test("issue 2: a document release uses its hit as the release target", async () => {
  const log: string[] = [];
  let src!: HostElement, list!: HostElement, rows: Record<string, HostElement> = {};
  const idOf = (n: HostElement | null) => n?.getAttribute?.("id");
  function App() {
    return h("div", null,
      h("span", { id: "src", draggable: true, ref: (n) => { src = n; }, onDragStart: (e) => e.dataTransfer.setData("text/plain", "x") }),
      h("ul", {
        id: "list", ref: (n) => { list = n; },
        onDragOver: (e) => { log.push(`dragover:${idOf(e.target)}`); e.preventDefault(); },
        onDrop: (e) => { log.push(`drop:${idOf(e.target)}`); e.preventDefault(); },
      },
        h("li", { id: "row1", ref: (n) => { if (n) rows.row1 = n; } }, "one"),
        h("li", { id: "row2", ref: (n) => { if (n) rows.row2 = n; } }, "two")));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(list, 100, 0, { hit: rows.row1.hid }));
  // No move over row2 was reported, but the document release's `hit` is row2:
  // the drag enters/overs it first, then drops there (not on the press stamp).
  r.dispatch({ t: "event", id: 0, type: "document", events: ["pointerup", "mouseup"], target: src.hid, hit: rows.row2.hid, clientX: 110, clientY: 0 });
  expect(log).toEqual(["dragover:row1", "dragover:row2", "drop:row2"]);
});

test("issue 3: an uncanceled drop reports dropEffect none at dragend", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "move"; },
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => { e.preventDefault(); e.dataTransfer.dropEffect = "move"; },
        // No preventDefault on the drop: no operation is performed.
        onDrop: (e) => log.push(`drop:${e.dataTransfer.dropEffect}`),
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100));
  r.dispatch(up(zone, src, 100));
  // The handler saw the negotiated effect; dragend must not claim a move happened.
  expect(log).toEqual(["drop:move", "dragend:none"]);
});

test("issue 4: host modifier fields reach drag events and negotiate the operation", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  const mods = (e: TestEvent) => [e.ctrlKey, e.shiftKey, e.altKey, e.metaKey].join(",");
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { log.push(`dragstart:${mods(e)}`); e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "copyMove"; },
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => { log.push(`dragover:${mods(e)}`); e.preventDefault(); },
        onDrop: (e) => { log.push(`drop:${e.dataTransfer.dropEffect}`); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  // The real host payload shape (`src/render/events.rs` `at`): modifier booleans on the
  // element move/release messages. Shift asks for move (else copy would win).
  const hostMods = { ctrlKey: false, metaKey: false, shiftKey: true, altKey: false };
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100, 0, hostMods));
  r.dispatch(up(zone, src, 100, 0, hostMods));
  // Ctrl asks for copy.
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100, 0, { ctrlKey: true, metaKey: false, shiftKey: false, altKey: false }));
  r.dispatch(up(zone, src, 100, 0, { ctrlKey: true, metaKey: false, shiftKey: false, altKey: false }));
  expect(log).toEqual([
    "dragstart:false,true,false,false",
    "dragover:false,true,false,false",
    "drop:move",
    "dragend:move",
    "dragstart:true,false,false,false",
    "dragover:true,false,false,false",
    "drop:copy",
    "dragend:copy",
  ]);
});

test("issue 5: withdrawing dragover acceptance on the same target cancels the drop", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement, overs = 0;
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => e.dataTransfer.setData("text/plain", "x"),
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => { overs++; log.push("dragover"); if (overs === 1) e.preventDefault(); },
        onDrop: () => log.push("drop"),
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100)); // accepted
  r.dispatch(move(zone, 120)); // same target, no longer canceled: withdrawn
  r.dispatch(up(zone, src, 120));
  expect(log).toEqual(["dragover", "dragover", "dragend:none"]);
});

test("stale modifiers: releasing Shift before mouse-up renegotiates the drop to copy", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  const noMods = { ctrlKey: false, metaKey: false, shiftKey: false, altKey: false };
  const shiftMods = { ctrlKey: false, metaKey: false, shiftKey: true, altKey: false };
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "copyMove"; },
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}:shift=${e.shiftKey}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push(`drop:${e.dataTransfer.dropEffect}:shift=${e.shiftKey}`); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100, 0, shiftMods)); // Shift held: negotiates move
  r.dispatch(up(zone, src, 100, 0, noMods)); // Shift released with no further move
  expect(log).toEqual(["drop:copy:shift=false", "dragend:copy:shift=false"]);
});

test("stale modifiers: pressing Shift just before mouse-up renegotiates the drop to move", async () => {
  const log: string[] = [];
  let src!: HostElement, zone!: HostElement;
  const noMods = { ctrlKey: false, metaKey: false, shiftKey: false, altKey: false };
  const shiftMods = { ctrlKey: false, metaKey: false, shiftKey: true, altKey: false };
  function App() {
    return h("div", null,
      h("span", {
        id: "src", draggable: true, ref: (n) => { src = n; },
        onDragStart: (e) => { e.dataTransfer.setData("text/plain", "x"); e.dataTransfer.effectAllowed = "copyMove"; },
        onDragEnd: (e) => log.push(`dragend:${e.dataTransfer.dropEffect}:shift=${e.shiftKey}`),
      }),
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragOver: (e) => e.preventDefault(),
        onDrop: (e) => { log.push(`drop:${e.dataTransfer.dropEffect}:shift=${e.shiftKey}`); e.preventDefault(); },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(down(src, src));
  r.dispatch(move(zone, 100, 0, noMods)); // no modifiers: negotiates copy
  r.dispatch(up(zone, src, 100, 0, shiftMods)); // Shift pressed with no further move
  expect(log).toEqual(["drop:move:shift=true", "dragend:move:shift=true"]);
});

test("osFileFromPath reads lazily from disk with stat metadata", async () => {
  const dir = mkdtempSync(join(tmpdir(), "gpuijs-dnd-"));
  const path = join(dir, "hello.txt");
  writeFileSync(path, "hello os drop");
  const file = osFileFromPath(path);
  expect(file.name).toBe("hello.txt");
  expect(file.path).toBe(path);
  expect(file.size).toBe(13);
  expect(file.type).toBe("text/plain");
  expect(file.lastModified).toBeGreaterThan(0);
  expect(await file.text()).toBe("hello os drop");
  expect(new TextDecoder().decode(await file.arrayBuffer())).toBe("hello os drop");
  expect(await file.bytes()).toBeInstanceOf(Uint8Array);
  expect(await file.slice(6, 8).text()).toBe("os");
  const missing = osFileFromPath(join(dir, "nope.txt"));
  expect(missing.size).toBe(0);
  await expect(missing.text()).rejects.toThrow();
});

test("an OS file drop fills dataTransfer.files and drops where dragover is canceled", async () => {
  const dir = mkdtempSync(join(tmpdir(), "gpuijs-dnd-"));
  const dropped = join(dir, "hello.txt");
  writeFileSync(dropped, "hello os drop");
  const log: string[] = [];
  let zone!: HostElement, clicks = 0;
  const name = (n: HostElement | null) => n?.getAttribute?.("id") ?? "null";
  function App() {
    return h("div", { onClick: () => clicks++ },
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragEnter: (e) => log.push(`dragenter@${name(e.currentTarget)} files=${e.dataTransfer.files.length} types=${e.dataTransfer.types.join(",")}`),
        onDragOver: (e) => {
          const f = e.dataTransfer.files[0];
          log.push(`dragover@${name(e.currentTarget)} name=${f?.name} size=${f?.size} items=${e.dataTransfer.items.length}:${e.dataTransfer.items[0]?.kind}:${e.dataTransfer.items[0]?.getAsFile()?.name}`);
          e.preventDefault();
        },
        onDrop: async (e) => {
          const f = e.dataTransfer.files[0];
          log.push(`drop@${name(e.currentTarget)} effect=${e.dataTransfer.dropEffect} text=${await f.text()}`);
          e.preventDefault();
        },
      }));
  }
  const { r } = setup(h(App));
  await tick();
  r.dispatch(filedrop("entered", zone, [dropped]));
  r.dispatch(filedrop("pending", zone, [dropped], 120));
  r.dispatch(filedrop("submit", zone, [dropped], 120));
  await tick();
  expect(log).toEqual([
    "dragenter@zone files=1 types=Files",
    "dragover@zone name=hello.txt size=13 items=1:file:hello.txt",
    "dragover@zone name=hello.txt size=13 items=1:file:hello.txt",
    "drop@zone effect=copy text=hello os drop",
  ]);
  // No click follows an OS drop, and none is eaten from a later genuine press.
  r.dispatch(down(zone, zone));
  r.dispatch(click(zone, zone));
  expect(clicks).toBe(1);
});

test("an OS drag that leaves or is not accepted fires no drop", async () => {
  const dir = mkdtempSync(join(tmpdir(), "gpuijs-dnd-"));
  const dropped = join(dir, "hello.txt");
  writeFileSync(dropped, "hello os drop");
  const log: string[] = [];
  let zone!: HostElement;
  function App() {
    return h("div", null,
      h("div", {
        id: "zone", ref: (n) => { zone = n; },
        onDragEnter: () => log.push("dragenter"),
        onDragLeave: () => log.push("dragleave"),
        onDragOver: (e) => log.push(`dragover files=${e.dataTransfer.files.length}`),
        onDrop: () => log.push("drop"),
      }));
  }
  const { r } = setup(h(App));
  await tick();
  // Entered, then leaving the window: dragleave, no drop.
  r.dispatch(filedrop("entered", zone, [dropped]));
  r.dispatch(filedrop("exited", zone, []));
  // Entered and released without a canceled dragover: still no drop.
  r.dispatch(filedrop("entered", zone, [dropped]));
  r.dispatch(filedrop("submit", zone, [dropped]));
  // A second exited after the drop is a no-op.
  r.dispatch(filedrop("exited", zone, []));
  expect(log).toEqual([
    "dragenter", "dragover files=1", "dragleave",
    "dragenter", "dragover files=1",
  ]);
});
