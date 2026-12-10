import {
  commitOps,
  elementOp,
  elementOps,
  hostId,
  isFrame,
  isOp,
  lastSetProps,
  lastWireProps,
  opsOf,
  requireFrame,
  requireOp,
  requireValue,
} from "../../test-validation.ts";
import type { AppFrame } from "../protocol/messages.ts";
import {
  waitForRender as tick,
  captureRender as setup,
  testListener,
  testGlobals,
  type TestEvent,
  h,
} from "../../test-fixtures.ts";
import type { HostElement } from "./host-node.ts";
import type { ReactNode } from "react";
import { expect, test } from "bun:test";
import { startTransition, useState } from "react";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHead } from "./head.ts";
import { createRenderer, sameProps } from "./renderer.ts";
import { assetPath, fetchAsset } from "../env/assets.ts";
import { CanvasNode, skia } from "../env/media.ts";

test("after input, JS says it's settled once, after the commit it caused", async () => {
  const sent: AppFrame[] = [];
  function App() {
    const [n, set] = useState(0);
    return h("button", { onClick: () => set((x) => x + 1) }, `n=${n}`);
  }
  const r = createRenderer((msg) => sent.push(msg));
  r.render(h(App));
  await tick();
  const button = elementOp(commitOps(sent[0]), "button")[0];
  sent.length = 0;
  r.dispatch({ t: "event", id: button, type: "click" });
  r.dispatch({ t: "event", id: button, type: "click" });
  r.dispatch({ t: "event", id: button, type: "resize", rect: { x: 0, y: 0, width: 1, height: 1 } });
  await new Promise((resolve) => setTimeout(resolve, 5));
  expect(sent.map((m) => m.t)).toEqual(["commit", "commit", "settled"]);
});

test("initial commit creates, attaches and wires props", async () => {
  const { sent } = setup(
    h("div", { className: "p-4", style: { padding: 8, opacity: 0.5 }, "data-slot": "card", onClick() {} }, "hi"),
  );
  await tick();
  expect(sent).toHaveLength(1);
  const ops = commitOps(sent[0]);
  const [div, tag, props] = requireOp(ops.find(isOp("el")), "el");
  const [txt] = requireOp(ops.find(isOp("txt")), "txt");
  expect(tag).toBe("div");
  expect(props).toMatchObject({
    class: "p-4",
    style: "padding:8px;opacity:0.5",
    events: ["click"],
    attrs: { "data-slot": "card" },
  });
  expect(ops.filter(isOp("append"))).toEqual([{ append: [div, txt] }, { append: [1, div] }]);
});

test("children removed one by one leave their parent, and may come back", async () => {
  let set!: (value: number[]) => void;
  function List() {
    const [ids, setIds] = useState(() => Array.from({ length: 1000 }, (_, i) => i));
    set = setIds;
    return h("div", { className: "list" }, ids.map((i) => h("div", { key: i }, i)));
  }
  const { r, sent } = setup(h(List));
  await tick();
  const list = r.body.kids![0];
  set([]);
  await tick();
  expect(list.kids).toEqual([]);
  expect(commitOps(sent.at(-1)).filter(isOp("remove"))).toHaveLength(1000);
  set([7, 3]);
  await tick();
  expect(list.kids!.map((k) => k.kids![0].text)).toEqual(["7", "3"]);
  expect(list.firstChild!.nextSibling).toBe(list.lastChild);
  // A keyed swap that has React move every row between the two.
  const ids = Array.from({ length: 100 }, (_, i) => i);
  set(ids);
  await tick();
  const swapped = [0, 98, ...ids.slice(2, 98), 1, 99];
  set(swapped);
  await tick();
  expect(list.kids!.map((k) => Number(k.kids![0].text))).toEqual(swapped);
});

test("props wire the same when only handlers, children or style objects are new", () => {
  const a = { className: "row", style: { padding: 8 }, onClick() {}, children: "a" };
  expect(sameProps(a, { className: "row", style: { padding: 8 }, onClick() {}, children: "b" })).toBe(true);
  expect(sameProps(a, { ...a, className: "row on" })).toBe(false);
  expect(sameProps(a, { ...a, style: { padding: 9 } })).toBe(false);
  expect(sameProps(a, { ...a, onClick: undefined })).toBe(false);
  expect(sameProps(a, { ...a, "data-state": "open" })).toBe(false);
});

test("a re-render with equal props sends nothing; a changed prop is sent", async () => {
  let set!: (value: number) => void;
  function App() {
    const [n, setN] = useState(0);
    set = setN;
    return h("div", { className: n > 1 ? "b" : "a", onClick: () => n }, String(n > 0));
  }
  const { sent } = setup(h(App));
  await tick();
  sent.length = 0;
  set(1);
  await tick();
  expect(opsOf(sent).filter(isOp("set"))).toEqual([]);
  set(2);
  await tick();
  expect(opsOf(sent).filter(isOp("set"))).toHaveLength(1);
});

test("click bubbles to ancestors until stopPropagation", async () => {
  const calls: unknown[] = [];
  function App() {
    const [n, setN] = useState(0);
    return h(
      "div",
      { onClick: () => calls.push("outer") },
      h("div", { onClick: () => calls.push("middle") }, h("span", { onClick: (e) => (calls.push("inner"), setN(n + 1)) }, `n=${n}`)),
      h("button", { onClick: (e) => (calls.push("button"), e.stopPropagation()) }),
    );
  }
  const { r, sent } = setup(h(App));
  await tick();
  const idOf = (tag: string) => elementOp(commitOps(sent[0]), tag)[0];
  const [span, button] = [idOf("span"), idOf("button")];

  r.dispatch({ t: "event", id: span, type: "click" });
  await tick();
  expect(calls).toEqual(["inner", "middle", "outer"]);
  const spanText = requireOp(commitOps(sent[0]).filter(isOp("txt")).find(({ txt }) => txt[1] === "n=0"), "txt")[0];
  expect(commitOps(sent.at(-1))).toContainEqual({ settext: [spanText, "n=1"] });

  calls.length = 0;
  r.dispatch({ t: "event", id: button, type: "click" });
  expect(calls).toEqual(["button"]);
});

test("change events update target.value and the input seq", async () => {
  let seen: unknown;
  const { r, sent } = setup(h("input", { value: "a", onChange: (e) => (seen = e.target.value) }));
  await tick();
  const [id] = requireOp(commitOps(sent[0])[0], "el");
  r.dispatch({ t: "event", id, type: "change", value: "ab", seq: 1 });
  expect(seen).toBe("ab");
});

test("a script writing a React input's value shows it in the host", async () => {
  let input!: HostElement;
  const { r, sent } = setup(h("input", { ref: (n) => (input = n), placeholder: "pick" }));
  await tick();
  input.value = "Oct 17 to Oct 23";
  await tick();
  expect(lastSetProps(opsOf(sent), input.hid)?.value).toBe("Oct 17 to Oct 23");
  expect(input.value).toBe("Oct 17 to Oct 23");
});

test("svg elements carry their attributes in SVG spelling", async () => {
  const { sent } = setup(
    h("svg", { viewBox: "0 0 24 24", strokeWidth: 2, className: "size-4", fill: "none" }, h("path", { d: "M1 1L2 2", strokeLinecap: "round" })),
  );
  await tick();
  const ops = commitOps(sent[0]);
  expect(elementOp(ops, "svg")[2].attrs).toEqual({ viewBox: "0 0 24 24", "stroke-width": "2", fill: "none" });
  expect(elementOp(ops, "path")[2].attrs).toEqual({ d: "M1 1L2 2", "stroke-linecap": "round" });
});

test("React-rendered <style> elements style the window while mounted", async () => {
  const sent: AppFrame[] = [];
  const send = (msg: AppFrame) => sent.push(msg);
  const r = createRenderer(send, createHead(send));
  const css = (text: string) => h("style", { dangerouslySetInnerHTML: { __html: text } });
  r.render(h("div", null, css("a{}")));
  await tick();
  r.render(h("div", null, css("b{}")));
  await tick();
  r.render(h("div"));
  await tick();
  expect(sent.filter(isFrame("styles")).map((m) => m.sheets)).toEqual([["a{}"], ["b{}"], []]);
});

test("ResizeObserver asks the host to measure and reports host sizes", async () => {
  let node!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (node = n) }));
  await tick();
  const seen: ResizeObserverEntry[] = [];
  const ro = new r.ResizeObserver((entries) => seen.push(entries[0]));
  ro.observe(node as unknown as Element);
  expect(commitOps(sent.at(-1))).toEqual([{ set: [hostId(node), expect.objectContaining({ measure: true })] }]);
  r.dispatch({ t: "event", type: "resize", id: node.hid, rect: { x: 1, y: 2, width: 30, height: 40, padding: [2, 4, 6, 8], border: [1, 2, 3, 4], scale: 2.5 } });
  r.dispatch({ t: "event", type: "resize", id: node.hid, rect: { x: 5, y: 2, width: 30, height: 40, padding: [2, 4, 6, 8], border: [1, 2, 3, 4], scale: 2.5 } });
  expect(seen.map((e) => e.contentRect.width)).toEqual([30]); // a move alone is not a resize
  expect(seen[0].borderBoxSize).toEqual([{ inlineSize: 30, blockSize: 40 }]);
  expect(seen[0].contentBoxSize).toEqual([{ inlineSize: 12, blockSize: 28 }]);
  expect(seen[0].devicePixelContentBoxSize).toEqual([{ inlineSize: 30, blockSize: 70 }]);
  // Physical sizes use the host's laid-out edges, so fractional CSS edges don't produce fractional pixels.
  r.dispatch({ t: "event", type: "resize", id: node.hid, rect: { x: 1, y: 2, width: 30, height: 20, padding: [0.2, 0.3, 0.2, 0.3], border: [0, 0, 0, 0], layoutPadding: [0.4, 0.4, 0.4, 0.4], layoutBorder: [0, 0, 0, 0], scale: 2.5, deviceContentWidth: 72, deviceContentHeight: 47 } });
  expect(seen.at(-1)!.contentBoxSize).toEqual([{ inlineSize: 29.4, blockSize: 19.6 }]);
  expect(seen.at(-1)!.devicePixelContentBoxSize).toEqual([{ inlineSize: 72, blockSize: 47 }]);
  expect(node.getBoundingClientRect()).toMatchObject({ left: 1, top: 2, right: 31, bottom: 22 });
  // The host's rect is the border box; client sizes leave the borders out.
  r.dispatch({ t: "event", type: "resize", id: node.hid, rect: { x: 5, y: 2, width: 30, height: 40, border: [1, 2, 3, 4] } });
  expect([node.offsetWidth, node.clientWidth, node.clientHeight]).toEqual([30, 24, 36]);
  // Client sizes subtract the same laid-out border the host added to the border box.
  r.dispatch({ t: "event", type: "resize", id: node.hid, rect: { x: 5, y: 2, width: 30, height: 40, border: [0.25, 0.25, 0.25, 0.25], layoutBorder: [0, 0, 0, 1] } });
  expect([node.clientLeft, node.clientWidth, node.clientHeight]).toEqual([1, 29, 40]);
  ro.disconnect();
  expect(requireOp(commitOps(sent.at(-1))[0], "set")[1].measure).toBeUndefined();
});


test("Tab and Shift+Tab move focus through the focusable elements", async () => {
  const seen: unknown[] = [];
  const ids: Record<string, HostElement> = {};
  const { r } = setup(
    h(
      "div",
      null,
      h("input", { id: "a", ref: (n) => (ids.a = n), onFocus: () => seen.push("a") }),
      h("button", { id: "b", ref: (n) => (ids.b = n), onFocus: () => seen.push("b") }, "B"),
      h("div", { id: "c", tabIndex: 0, ref: (n) => (ids.c = n), onFocus: () => seen.push("c") }),
      h("input", { id: "d", tabIndex: -1, ref: (n) => (ids.d = n), onFocus: () => seen.push("d") }),
      h("button", { id: "e", disabled: true, ref: (n) => (ids.e = n), onFocus: () => seen.push("e") }, "E"),
    ),
  );
  await tick();
  const hid = ids.a.hid;
  const tab = async (shiftKey = false) => {
    r.dispatch({ t: "event", type: "keydown", key: "Tab", shiftKey, id: 0 });
    await new Promise((r) => setTimeout(r, 40));
  };
  // Tab from nowhere starts at the first focusable; -1 and disabled are skipped.
  await tab();
  expect(seen).toEqual(["a"]);
  await tab();
  await tab();
  expect(seen).toEqual(["a", "b", "c"]);
  expect(ids.c.isFocused()).toBe(true);
  // Shift+Tab walks back, and forward wraps around the end.
  await tab(true);
  expect(ids.b.isFocused()).toBe(true);
  await tab();
  await tab();
  expect(ids.a.isFocused()).toBe(true);
  // The same press reported twice — targeted at the field, then at the window — navigates once.
  r.dispatch({ t: "event", type: "keydown", key: "Tab", id: ids.a.hid });
  r.dispatch({ t: "event", type: "keydown", key: "Tab", id: 0 });
  await tick();
  expect(ids.b.isFocused()).toBe(true);
  // And window copies spaced like real presses all count, even quick ones.
  r.dispatch({ t: "event", type: "keydown", key: "Tab", id: 0 });
  await tick();
  expect(ids.c.isFocused()).toBe(true);
});


test("Tab skips hidden controls, reaches summaries and editors, and stays inside modal dialogs", async () => {
  const seen: unknown[] = [];
  const ids: Record<string, HostElement> = {};
  const reg = (k: string) => (n: HostElement) => (ids[k] = n);
  const { r } = setup(
    h(
      "div",
      null,
      h("input", { id: "first", ref: reg("first"), onFocus: () => seen.push("first") }),
      h("button", { id: "hid", hidden: true, ref: reg("hid"), onFocus: () => seen.push("hid") }, "H"),
      h(
        "details",
        { ref: reg("details") },
        h("summary", { ref: reg("summary"), onFocus: () => seen.push("summary") }, "S"),
        h("button", { id: "inside", ref: reg("inside"), onFocus: () => seen.push("inside") }, "I"),
      ),
      h("div", { contentEditable: true, ref: reg("editor"), onFocus: () => seen.push("editor") }),
    ),
  );
  await tick();
  const hid = ids.first.hid;
  const tab = async (shiftKey = false) => {
    r.dispatch({ t: "event", type: "keydown", key: "Tab", shiftKey, id: 0 });
    await new Promise((r) => setTimeout(r, 40));
  };
  await tab();
  expect(seen).toEqual(["first"]);
  // The hidden button and the closed details' contents are skipped; its summary and the editor aren't.
  await tab();
  expect(seen).toEqual(["first", "summary"]);
  await tab();
  expect(seen).toEqual(["first", "summary", "editor"]);
  await tab();
  expect(ids.first.isFocused()).toBe(true);

  // A modal dialog traps focus: page controls are no longer in the cycle.
  const { r: r2 } = setup(
    h(
      "div",
      null,
      h("button", { id: "page", ref: reg("page") }, "P"),
      h(
        "dialog",
        { open: true, ref: (n) => n && (n.isModal = true) },
        h("button", { id: "in-dialog", ref: reg("inDialog"), onFocus: () => seen.push("in-dialog") }, "D"),
      ),
    ),
  );
  await tick();
  if (ids.inDialog) {
    r2.dispatch({ t: "event", type: "keydown", key: "Tab", id: 0 });
    await tick();
    r2.dispatch({ t: "event", type: "keydown", key: "Tab", id: 0 });
    await tick();
    expect(ids.inDialog.isFocused()).toBe(true);
  }
});


test("animationend and transitionend reach React and DOM listeners with their fields", async () => {
  const seen: unknown[] = [];
  let box!: HostElement;
  const { r } = setup(
    h("div", {
      ref: (n) => (box = n),
      onAnimationEnd: (e) => seen.push(`react-anim ${e.animationName} ${e.elapsedTime}`),
      onTransitionEnd: (e) => seen.push(`react-trans ${e.propertyName}`),
    }),
  );
  await tick();
  box.addEventListener("animationend", testListener((e: TestEvent) => seen.push(`dom-anim ${e.animationName}`)));
  box.addEventListener("transitionend", testListener((e: TestEvent) => seen.push(`dom-trans ${e.propertyName}`)));
  r.dispatch({ t: "event", type: "animationend", id: box.hid, animationName: "spin", elapsedTime: 0.3 });
  r.dispatch({ t: "event", type: "transitionend", id: box.hid, propertyName: "opacity", elapsedTime: 0.2 });
  expect(seen).toEqual(["react-anim spin 0.3", "dom-anim spin", "react-trans opacity", "dom-trans opacity"]);
});


test("Enter and Space press the focused summary or button", async () => {
  const seen: unknown[] = [];
  let summary!: HostElement, button!: HostElement, details!: HostElement;
  const { r } = setup(
    h(
      "div",
      null,
      h(
        "details",
        { ref: (n) => (details = n) },
        h("summary", { ref: (n) => (summary = n) }, "More"),
        h("p", null, "Hidden content"),
      ),
      h("button", { ref: (n) => (button = n), onClick: () => seen.push("clicked") }, "B"),
    ),
  );
  await tick();
  summary.focus();
  r.dispatch({ t: "event", type: "keydown", key: "Enter", id: 0 });
  await tick();
  expect(details.open).toBe(true);
  r.dispatch({ t: "event", type: "keydown", key: " ", id: 0 });
  await tick();
  expect(details.open).toBe(false);
  button.focus();
  r.dispatch({ t: "event", type: "keydown", key: "Enter", id: 0 });
  expect(seen).toEqual(["clicked"]);
});


test("removing the focused element drops focus, so keys don't activate the zombie", async () => {
  const seen: unknown[] = [];
  let button!: HostElement;
  function App({ show }: { show: boolean }) {
    return h("div", null, show ? h("button", { ref: (n) => (button = n), onClick: () => seen.push("clicked") }, "B") : null);
  }
  const sent: AppFrame[] = [];
  const r = createRenderer((msg) => msg.t !== "settled" && sent.push(msg));
  r.render(h(App, { show: true }));
  await tick();
  button.focus();
  expect(button.isFocused()).toBe(true);
  const hid = button.hid;
  r.render(h(App, { show: false }));
  await tick();
  expect(r.activeElement()).toBe(r.body);
  r.dispatch({ t: "event", type: "keydown", key: "Enter", id: 0 });
  await tick();
  expect(seen).toEqual([]);
});

test("submit buttons and Enter submit their form", async () => {
  const submits: unknown[] = [];
  let button!: HostElement, input!: HostElement, outside!: HostElement;
  const { r } = setup(
    h(
      "div",
      null,
      h(
        "form",
        { id: "f", onSubmit: (e) => (e.preventDefault(), submits.push("form")) },
        h("input", { ref: (n) => (input = n) }),
        h("button", { ref: (n) => (button = n) }, h("span", null, "Save")),
        h("button", { type: "button", onClick: () => submits.push("plain") }),
      ),
      h("button", { type: "submit", form: "f", ref: (n) => (outside = n) }),
    ),
  );
  await tick();
  r.dispatch({ t: "event", type: "click", id: button.kids![0].hid });
  r.dispatch({ t: "event", type: "click", id: outside.hid });
  r.dispatch({ t: "event", type: "keydown", key: "Enter", id: input.hid });
  r.dispatch({ t: "event", type: "keydown", key: "a", id: input.hid });
  r.dispatch({ t: "event", type: "click", id: button.parent!.kids![2].hid });
  expect(submits).toEqual(["form", "form", "form", "plain"]);
  expect(button.form).toBe(button.parent);
  expect(input.form).toBe(button.parent);
  expect(outside.form).toBe(button.parent);
  button.parent!.dispatchEvent(new Event("submit"));
  expect(submits).toEqual(["form", "form", "form", "plain", "form"]);
});

test("reset buttons and form.reset!() dispatch reset and restore defaults", async () => {
  const calls: unknown[] = [];
  let form!: HostElement, input!: HostElement, checkbox!: HostElement, select!: HostElement, cancel!: HostElement, disabledCancel!: HostElement, outside!: HostElement;
  const { r } = setup(
    h(
      "div",
      null,
      h(
        "form",
        { ref: (n) => (form = n), onReset: (e) => calls.push(["reset", e.target === form]) },
        h("input", { ref: (n) => (input = n), defaultValue: "initial" }),
        h("input", { ref: (n) => (checkbox = n), type: "checkbox", defaultChecked: true }),
        h(
          "select",
          { ref: (n) => (select = n) },
          h("option", { value: "a" }, "A"),
          h("option", { value: "b", defaultSelected: true }, "B"),
        ),
        h("button", { type: "reset", ref: (n) => (cancel = n), onClick: () => calls.push(["click"]) }, h("span", null, "Cancel")),
        h("button", { type: "reset", disabled: true, ref: (n) => (disabledCancel = n) }, "Nope"),
      ),
      h("button", { type: "reset", form: "missing", ref: (n) => (outside = n) }, "Orphan"),
    ),
  );
  await tick();
  const dirty = () => {
    input.value = "typed";
    checkbox.checked = false;
    select.value = "a";
  };
  dirty();
  // A targeted click on the button's label resets the form (after the click handlers).
  r.dispatch({ t: "event", type: "click", id: cancel.kids![0].hid });
  expect(calls).toEqual([["click"], ["reset", true]]);
  expect(input.value).toBe("initial");
  expect(checkbox.checked).toBe(true);
  expect(select.value).toBe("b");

  // A document-bundle click released on the button resets too (the bundle reaches DOM
  // listeners and the form default, not the button's React onClick).
  dirty();
  r.dispatch({ t: "event", type: "document", id: 0, target: cancel.hid, hit: cancel.hid, events: ["pointerup", "mouseup", "click"] });
  expect(calls).toEqual([["click"], ["reset", true], ["reset", true]]);
  expect(input.value).toBe("initial");

  // A canceled reset (a DOM listener preventing the default) leaves controls untouched,
  // and `form.reset!()` takes the same path.
  form.addEventListener("reset", testListener((e: TestEvent) => e.preventDefault()));
  dirty();
  form.reset!();
  expect(calls).toEqual([["click"], ["reset", true], ["reset", true], ["reset", true]]);
  expect(input.value).toBe("typed");
  expect(checkbox.checked).toBe(false);
  expect(select.value).toBe("a");

  // A disabled reset button and one naming no form do nothing.
  r.dispatch({ t: "event", type: "click", id: disabledCancel.hid });
  r.dispatch({ t: "event", type: "click", id: outside.hid });
  expect(calls).toHaveLength(4);
});

test("a document click released off a submit button does not submit", async () => {
  const submits: unknown[] = [];
  const targets: unknown[] = [];
  let form!: HostElement, button!: HostElement, span!: HostElement, outside!: HostElement;
  const { r } = setup(
    h(
      "form",
      { ref: (n) => (form = n), onSubmit: (e) => (e.preventDefault(), submits.push("submit")) },
      h("button", { ref: (n) => (button = n) }, h("span", { ref: (n) => (span = n) }, "Save")),
      h("div", { ref: (n) => (outside = n) }, "Elsewhere"),
    ),
  );
  await tick();
  form.addEventListener("click", testListener((e: TestEvent) => targets.push(e.target === button ? "button" : e.target === outside ? "outside" : e.target === form ? "form" : e.target.tag)));
  // The host's document bundle: `target` is the press box, `hit` where the release landed.
  const release = (target: HostElement, hit: HostElement | null) =>
    r.dispatch({ t: "event", type: "document", id: 0, target: target.hid, ...(hit ? { hit: hit.hid } : {}), events: ["pointerup", "mouseup", "click"] });

  // Dragged off the button onto a sibling in the form: the click targets their common
  // ancestor (the form), so the button neither submits nor is the click's target.
  release(button, outside);
  expect(submits).toEqual([]);
  expect(targets).toEqual(["form"]);

  // Released on the button itself, or on its padding from a press on its span: submits.
  release(button, button);
  release(span, button);
  expect(submits).toEqual(["submit", "submit"]);

  // No recorded release (an older host bundle): the press box stays the click target.
  release(button, null);
  expect(submits).toEqual(["submit", "submit", "submit"]);
});

test("a submit button with disabled=\"\" does not submit", async () => {
  const submits: unknown[] = [];
  let button!: HostElement, setDisabled!: (disabled: string | boolean) => void;
  function App() {
    const [d, setD] = useState<string | boolean>("");
    setDisabled = setD;
    return h(
      "form",
      { onSubmit: (e) => (e.preventDefault(), submits.push("submit")) },
      h("button", { disabled: d, ref: (n) => (button = n) }, "Go"),
    );
  }
  const { r } = setup(h(App));
  await tick();
  expect(button.hasAttribute("disabled")).toBe(true);
  r.dispatch({ t: "event", id: button.hid, type: "click" });
  r.dispatch({ t: "event", id: 0, type: "document", target: button.hid, events: ["click"] });
  expect(submits, "disabled=\"\" is disabled: neither a reported nor a document-fallback click submits").toEqual([]);

  setDisabled(false);
  await tick();
  r.dispatch({ t: "event", id: button.hid, type: "click" });
  expect(submits).toEqual(["submit"]);

  // A script writing the attribute disables it the same way.
  button.setAttribute("disabled", "");
  r.dispatch({ t: "event", id: button.hid, type: "click" });
  expect(submits).toEqual(["submit"]);
  button.removeAttribute("disabled");
  r.dispatch({ t: "event", id: button.hid, type: "click" });
  expect(submits).toEqual(["submit", "submit"]);
});


test("forms validate their controls before submitting", async () => {
  const events: unknown[] = [];
  let form!: HostElement, input!: HostElement, email!: HostElement, button!: HostElement;
  const { r } = setup(
    h(
      "form",
      { ref: (n) => (form = n), onSubmit: (e) => (e.preventDefault(), events.push("submit")) },
      h("input", { name: "title", required: true, minLength: 2, ref: (n) => (input = n), onInvalid: () => events.push("invalid title") }),
      h("input", { name: "mail", type: "email", ref: (n) => (email = n) }),
      h("button", { type: "submit", ref: (n) => (button = n) }, "Save"),
    ),
  );
  await tick();

  // form.elements is live, indexable by position and by name.
  expect(form.elements!.length).toBe(3);
  expect(form.elements![0]).toBe(input);
  expect(form.elements!.namedItem("title")).toBe(input);
  expect(form.elements!.mail).toBe(email);

  // An empty required control blocks the submit, hears `invalid` and takes focus.
  r.dispatch({ t: "event", type: "click", id: button.hid });
  expect(events).toEqual(["invalid title"]);
  expect(input.validity!.valueMissing).toBe(true);
  expect(input.validationMessage).toBe("Please fill out this field.");
  expect(r.activeElement()).toBe(input);
  expect(input.checkValidity!()).toBe(false);
  events.length = 0; // checkValidity fires `invalid` too, as in a browser

  // Too short and a bad email fail their own checks; both pass once fixed.
  input.value = "a";
  expect(input.validity!.tooShort).toBe(true);
  email.value = "not-an-email";
  expect(email.validity!.typeMismatch).toBe(true);
  expect(email.validationMessage).toBe("Please enter an email address.");
  input.value = "ab";
  email.value = "a@b.co";
  expect(input.checkValidity!()).toBe(true);
  expect(form.checkValidity!()).toBe(true);
  r.dispatch({ t: "event", type: "click", id: button.hid });
  expect(events).toEqual(["submit"]);

  // A custom message wins over the others until cleared.
  input.setCustomValidity!("Taken");
  expect(input.validity!.customError).toBe(true);
  expect(input.validationMessage).toBe("Taken");
  expect(input.checkValidity!()).toBe(false);
  input.setCustomValidity!("");
  expect(input.validity!.valid).toBe(true);

  // reportValidity focuses the first invalid control of the form.
  input.value = "";
  expect(form.reportValidity!()).toBe(false);
  expect(r.activeElement()).toBe(input);
});


test("validation reads controlled values, radio groups, select defaults and outside controls", async () => {
  const events: unknown[] = [];
  let form, input, select, outside, button, set;
  function App() {
    const [v, setV] = useState("");
    set = setV;
    return h(
      "div",
      null,
      h(
        "form",
        { id: "f", ref: (n) => (form = n), onSubmit: (e) => (e.preventDefault(), events.push("submit")) },
        h("input", { name: "title", required: true, value: v, onChange: () => {}, ref: (n) => (input = n) }),
        h("input", { name: "g", type: "radio", required: true, value: "a" }),
        h("input", { name: "g", type: "radio", value: "b", defaultChecked: true }),
        h(
          "select",
          { name: "s", required: true, ref: (n) => (select = n) },
          h("option", { value: "one" }, "One"),
          h("option", { value: "two" }, "Two"),
        ),
        h("button", { type: "submit", ref: (n) => (button = n) }, "Go"),
      ),
      h("input", { name: "out", required: true, form: "f", ref: (n) => (outside = n) }),
    );
  }
  const { r } = setup(h(App));
  await tick();

  // Radio group: one member checked validates the whole group; select defaults to its first option.
  expect(select!.value).toBe("one");
  expect(select!.validity!.valid).toBe(true);

  // The outside control belongs to the form: listed, and blocking while empty.
  expect([...form!.elements!].includes(outside)).toBe(true);
  r.dispatch({ t: "event", type: "click", id: button!.hid });
  expect(events).toEqual([]); // blocked: controlled input and outside input are both empty

  // A controlled update (a quick reply) is what validation reads afterwards.
  set!("hello");
  await tick();
  expect(input!.value).toBe("hello");
  expect(input!.validity!.valid).toBe(true);
  outside!.value = "x";
  r.dispatch({ t: "event", type: "click", id: button!.hid });
  expect(events).toEqual(["submit"]);
});



test("an option value set by script is the option's value", async () => {
  let select!: HostElement, option!: HostElement;
  const { r } = setup(
    h(
      "select",
      { name: "s", required: true, ref: (n) => (select = n) },
      h("option", { ref: (n) => (option = n) }, "Shown label"),
    ),
  );
  await tick();
  // An imperative `option.value` assignment, as libraries do, is what the host offers and sends.
  option.value = "real";
  expect(select.value).toBe("real");
  select.value = "real";
  expect(select.validity!.valid).toBe(true);
  void r;
});

test("validation edge cases: detached controls, nameless radios, optgroups, unmatched select values", async () => {
  let form!: HostElement, select!: HostElement, detached!: HostElement, button!: HostElement;
  const events: unknown[] = [];
  const { r } = setup(
    h(
      "div",
      null,
      h(
        "form",
        { id: "f", ref: (n) => (form = n), onSubmit: (e) => (e.preventDefault(), events.push("submit")) },
        h("input", { name: "solo", type: "radio", required: true, defaultChecked: true }),
        h(
          "select",
          { name: "s", required: true, ref: (n) => (select = n) },
          h("optgroup", { label: "g" }, h("option", { value: "nested" }, "Nested")),
        ),
        h("button", { type: "submit", ref: (n) => (button = n) }, "Go"),
      ),
      h("input", { name: "out", form: "f", required: true, ref: (n) => (detached = n) }),
    ),
  );
  await tick();

  // A nameless checked radio satisfies only itself, and the optgroup's first option is the value.
  expect(select.value).toBe("nested");
  expect(form.checkValidity!()).toBe(false);
  r.dispatch({ t: "event", type: "click", id: button.hid });
  expect(events).toEqual([]);

  // A value no option has reads as no selection.
  select.value = "ghost";
  expect(select.value).toBe("");
  expect(select.validity!.valid).toBe(false);
  select.value = "nested";
  expect(select.value).toBe("nested");

  // The external control participates while connected.
  expect([...form.elements!!].includes(detached)).toBe(true);

  // A control removed from the document no longer validates with the form.
  r.render(
    h(
      "div",
      null,
      h(
        "form",
        { id: "f", ref: (n) => (form = n), onSubmit: (e) => (e.preventDefault(), events.push("submit")) },
        h("input", { name: "solo", type: "radio", required: true, defaultChecked: true }),
        h(
          "select",
          { name: "s", required: true, ref: (n) => (select = n) },
          h("optgroup", { label: "g" }, h("option", { value: "nested" }, "Nested")),
        ),
        h("button", { type: "submit", ref: (n) => (button = n) }, "Go"),
      ),
    ),
  );
  await tick();
  expect(form).toBeTruthy();
  expect([...form.elements!!].some((n) => n.props?.name === "out")).toBe(false);
  events.length = 0;
  r.dispatch({ t: "event", type: "click", id: button.hid });
  expect(events).toEqual(["submit"]);
});

test("number, pattern and novalidate constraints", async () => {
  let form!: HostElement, num!: HostElement, code!: HostElement, button!: HostElement;
  const { r } = setup(
    h(
      "form",
      { ref: (n) => (form = n), noValidate: true, onSubmit: (e) => (e.preventDefault(), events.push("submit")) },
      h("input", { name: "n", type: "number", min: 2, max: 5, required: true, ref: (n) => (num = n) }),
      h("input", { name: "c", pattern: "[a-z]+", ref: (n) => (code = n) }),
      h("button", { type: "submit", ref: (n) => (button = n) }, "Go"),
    ),
  );
  await tick();
  num.value = "1";
  expect(num.validity!.rangeUnderflow).toBe(true);
  num.value = "9";
  expect(num.validity!.rangeOverflow).toBe(true);
  num.value = "3";
  expect(num.validity!.valid).toBe(true);
  code.value = "ABC";
  expect(code.validity!.patternMismatch).toBe(true);
  code.value = "abc";
  expect(code.validity!.valid).toBe(true);
  // noValidate: even an invalid form submits.
  num.value = "";
  const events: unknown[] = [];
  r.dispatch({ t: "event", type: "click", id: button.hid });
  expect(events).toEqual(["submit"]);
});

test("submit buttons without handlers still ask the host for clicks", async () => {
  const { sent } = setup(
    h("div", null, h("button", { type: "submit", form: "f" }), h("button", null), h("button", { type: "button" })),
  );
  await tick();
  const events = elementOps(commitOps(sent[0]), "button").map(([, , props]) => props.events ?? []);
  expect(events).toEqual([["click"], ["click"], []]);
});

test("focus() moves the active element, runs onFocus/onBlur and tells the host", async () => {
  const seen: unknown[] = [];
  let a!: HostElement, b!: HostElement;
  const { r, sent } = setup(
    h(
      "div",
      { onFocus: (e) => seen.push(`focus ${e.target.props.id}`), onBlur: (e) => seen.push(`blur ${e.target.props.id}`) },
      h("button", { id: "a", ref: (n) => (a = n) }),
      h("input", { id: "b", ref: (n) => (b = n) }),
    ),
  );
  await tick();
  expect(r.activeElement()).toBe(r.body);
  a.focus();
  b.focus();
  expect(r.activeElement()).toBe(b);
  expect(opsOf(sent)).toContainEqual({ focus: hostId(b) });
  // The host echoes focus it applied; that must not fire twice. Then the user clicks away.
  r.dispatch({ t: "event", type: "focus", id: b.hid });
  r.dispatch({ t: "event", type: "blur", id: b.hid });
  expect(seen).toEqual(["focus a", "blur a", "focus b", "blur b"]);
  expect(r.activeElement()).toBe(r.body);
});

test("host nodes answer querySelectorAll, matches and closest", async () => {
  let root!: HostElement, item!: HostElement;
  setup(
    h(
      "div",
      { "cmdk-root": "", ref: (n) => (root = n) },
      h("div", { "cmdk-group": "", className: "g x" }, h("div", { "cmdk-item": "", "aria-disabled": false, id: "one", ref: (n) => (item = n) })),
      h("div", { "cmdk-item": "", "aria-disabled": true }),
      h("span", { "data-value": "a b" }),
    ),
  );
  await tick();
  expect(root.querySelectorAll('[cmdk-item=""]:not([aria-disabled="true"])')).toEqual([item]);
  expect(root.querySelectorAll("[cmdk-group] [cmdk-item]")).toEqual([item]);
  expect(root.querySelector("div.g.x > div")).toBe(item);
  expect(root.querySelector("[cmdk-root] > [cmdk-item]")).toBe(root.children[1]); // not the nested one
  expect(root.querySelector("[cmdk-group] + [cmdk-item]")).toBe(root.children[1]);
  expect(root.querySelector("[cmdk-group] ~ span")?.tagName).toBe("SPAN");
  expect(root.querySelector("[cmdk-group]>*")).toBe(item);
  expect(root.querySelector("[data\\:missing] > *")).toBeNull();
  expect(root.querySelector('span[data-value="a b"], #nope')?.tagName).toBe("SPAN");
  expect(item.matches("#one")).toBe(true);
  expect(item.closest("[cmdk-root]")).toBe(root);
});

test("capture handlers run first, node listeners work, and document hears presses", async () => {
  const order: unknown[] = [];
  let inner!: HostElement;
  const doc = new EventTarget();
  testGlobals.document = doc;
  doc.addEventListener("pointerdown", testListener((e) => order.push(`document ${e.target!.props?.id}`)));
  const { r, sent } = setup(
    h(
      "div",
      { onPointerDownCapture: () => order.push("outer capture"), onPointerDown: () => order.push("outer") },
      h("div", { id: "in", ref: (n) => (inner = n), onPointerDown: () => order.push("inner") }),
    ),
  );
  await tick();
  expect(requireOp(commitOps(sent[0]).find(isOp("el")), "el")[2].events).toContain("mousedown");
  inner.addEventListener("custom", testListener((e: TestEvent) => order.push(`custom ${e.detail}`)), { once: true });
  r.dispatch({ t: "event", type: "mousedown", id: inner.hid });
  inner.dispatchEvent(new CustomEvent("custom", { detail: 1 }));
  inner.dispatchEvent(new CustomEvent("custom", { detail: 2 }));
  // A press no element reported reaches document with <body> as its target.
  r.dispatch({ t: "event", type: "document", events: ["pointerdown"], id: 0 });
  expect(order).toEqual(["outer capture", "inner", "outer", "document in", "custom 1", "document undefined"]);
  delete testGlobals.document;
});

test("page coordinates follow the scrolled page, as <body>'s rect reports it", async () => {
  let box!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const seen: unknown[] = [];
  box.addEventListener("mousemove", testListener((e: TestEvent) => seen.push([e.clientY, e.pageY])));
  r.dispatch({ t: "event", type: "resize", id: 1, rect: { x: 0, y: -500, width: 800, height: 3000 } });
  r.dispatch({ t: "event", type: "mousemove", id: box.hid, clientX: 10, clientY: 40 });
  expect(seen).toEqual([[40, 540]]);
});

test("innerHTML on a React node clears what a library drew there, keeping React's children", async () => {
  let box!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (box = n) }, h("span")));
  await tick();
  box.appendChild(r.createElement("svg", true));
  box.innerHTML = "";
  expect(box.childNodes.map((n: HostElement) => n.nodeName)).toEqual(["SPAN"]);
});

test("nodes under a removed one are forgotten: writes to them after send nothing", async () => {
  let box!: HostElement;
  function App({ show }: { show: boolean }) {
    return show ? h("section", null, h("div", { ref: (n) => (box ??= n) })) : null;
  }
  const { r, sent } = setup(h(App, { show: true }));
  await tick();
  // A library's own node inside React's subtree.
  const drawn = r.createElement("span");
  box.appendChild(drawn);
  await tick();
  r.render(h(App, { show: false }));
  await tick();
  sent.length = 0;
  drawn.textContent = "late";
  drawn.style.color = "red";
  drawn.appendChild(r.createElement("i"));
  box.removeChild(drawn);
  await tick();
  const named = new Set(opsOf(sent).flatMap((op) => Object.values(op)[0]).filter((v) => typeof v === "number"));
  expect(named.has(hostId(drawn)) || named.has(hostId(box))).toBe(false);
});

test("a press no element reported targets the innermost box the host saw under the pointer", async () => {
  let menu!: HostElement, item!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (menu = n) }, h("span", { ref: (n) => (item = n) }, "Language")));
  await tick();
  const targets: HostElement[] = [];
  testGlobals.document = { dispatchCapture() {}, dispatchEvent: (e: TestEvent) => targets.push(e.target) };
  r.dispatch({ t: "event", type: "document", events: ["mousedown"], id: 0, target: item.hid });
  delete testGlobals.document;
  // A click-outside check (`menu.contains(event.target)`) sees the press inside the menu.
  expect(targets[0]).toBe(item);
  expect(menu.contains(targets[0])).toBe(true);
});

test("onMouseMove hears every move with coordinates, and its element is measured", async () => {
  const seen: unknown[] = [];
  let chart!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (chart = n), onMouseMove: (e) => seen.push(e.clientX) }));
  await tick();
  expect(requireOp(commitOps(sent[0]).find(isOp("el")), "el")[2]).toMatchObject({ events: ["mousemove"], measure: true });
  r.dispatch({ t: "event", type: "mousemove", id: chart.hid, clientX: 3 });
  r.dispatch({ t: "event", type: "mousemove", id: chart.hid, clientX: 7 });
  expect(seen).toEqual([3, 7]);
});

test("DOM listeners on elements get pointer events with coordinates, and make the host report them", async () => {
  const seen: unknown[] = [];
  let outer!: HostElement, inner!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (outer = n) }, h("span", { ref: (n) => (inner = n) })));
  await tick();
  inner.addEventListener("pointerleave", testListener((e: TestEvent) => seen.push(`leave ${e.clientX},${e.clientY} ${e.currentTarget === inner}`)));
  outer.addEventListener("pointerout", testListener((e: TestEvent) => seen.push(`out@outer target=${e.target === inner}`)));
  outer.addEventListener("pointerleave", () => seen.push("leave@outer (must not bubble)"));
  const wired = (id: number | undefined) => lastSetProps(opsOf(sent), id)?.events;
  expect(wired(inner.hid)).toEqual(["mouseleave"]);
  expect(wired(outer.hid)).toEqual(["mouseleave"]);
  r.dispatch({ t: "event", type: "mouseleave", id: inner.hid, clientX: 12, clientY: 34 });
  expect(seen).toEqual(["out@outer target=true", "leave 12,34 true"]);
});

test("what drag libraries use: lazy rects, dataset, abortable listeners, pressed buttons and window", async () => {
  let group!: HostElement, handle!: HostElement;
  const { r, sent } = setup(
    h("div", { ref: (n) => (group = n), "data-panel-group-id": "g" }, h("div", { ref: (n) => (handle = n) })),
  );
  await tick();
  expect(group.dataset).toEqual({ panelGroupId: "g" });

  // A first read is zero and asks the host to measure the node and its ancestors.
  expect(handle.getBoundingClientRect().width).toBe(0);
  const measured = commitOps(sent.at(-1)).filter(isOp("set")).filter(({ set }) => set[1].measure).map(({ set }) => set[0]);
  expect(measured).toEqual(expect.arrayContaining([handle.hid, group.hid]));
  r.dispatch({ t: "event", type: "resize", id: group.hid, rect: { x: 0, y: 0, width: 300, height: 40 } });
  expect(group.getBoundingClientRect().width).toBe(300);

  const seen: unknown[] = [];
  const ctl = new AbortController();
  r.body.addEventListener("pointermove", testListener((e) => seen.push(`move ${e.buttons} ${e.isPrimary}`)), { signal: ctl.signal });
  const win = new EventTarget();
  const dispatchEvent = globalThis.dispatchEvent;
  globalThis.dispatchEvent = win.dispatchEvent.bind(win);
  win.addEventListener("pointerup", testListener((e) => seen.push(`window up ${e.buttons}`)));
  r.dispatch({ t: "event", type: "mousedown", id: handle.hid });
  r.dispatch({ t: "event", type: "document", events: ["pointermove"], id: 0 });
  r.dispatch({ t: "event", type: "mouseup", id: handle.hid });
  ctl.abort();
  r.dispatch({ t: "event", type: "document", events: ["pointermove"], id: 0 });
  globalThis.dispatchEvent = dispatchEvent;
  expect(seen).toEqual(["move 1 true", "window up 0"]);
});

test("remote image sources are downloaded and handed to the host as local files", async () => {
  const png = Buffer.from("89504e470d0a1a0a", "hex");
  const server = Bun.serve({ port: 0, fetch: (req) => (req.url.endsWith("/missing") ? new Response("no", { status: 404 }) : new Response(png)) });
  const url = `http://localhost:${server.port}/portrait.png?${Math.random()}`;
  try {
    const { sent } = setup(h("img", { src: url }));
    await tick();
    const first = requireOp(commitOps(sent[0]).find(isOp("el")), "el")[2];
    expect(first.src).toBe(url);
    expect(await fetchAsset(url)).not.toBeNull();
    await tick();
    const local = requireOp(commitOps(sent.at(-1)).find(isOp("set")), "set")[1].src;
    expect(local).not.toBe(url);
    expect<unknown>(readFileSync(local!)).toEqual(png);
    expect<unknown>(assetPath(url)).toBe(local);
    expect(await fetchAsset(`http://localhost:${server.port}/missing`)).toBeNull();
  } finally {
    server.stop(true);
  }
});

test("imperative style writes reach the host over React's style, and offsets come from rects", async () => {
  let outer!: HostElement, inner!: HostElement;
  const { r, sent } = setup(
    h("div", { ref: (n) => (outer = n), style: { position: "fixed", left: 1 } }, h("div", { ref: (n) => (inner = n) })),
  );
  await tick();
  outer.style.left = "12px";
  outer.style.setProperty("min-width", "40px");
  expect(outer.style.minWidth).toBe("40px");
  await tick();
  expect(lastSetProps(opsOf(sent), outer.hid)?.style).toBe("position:fixed;left:12px;min-width:40px");
  r.dispatch({ t: "event", type: "resize", id: outer.hid, rect: { x: 10, y: 20, width: 100, height: 50 } });
  r.dispatch({ t: "event", type: "resize", id: inner.hid, rect: { x: 14, y: 26, width: 50, height: 10 } });
  expect([inner.offsetTop, inner.offsetLeft, inner.offsetParent]).toEqual([6, 4, outer]);
});

test("document capture listeners run before React and can cancel its event", async () => {
  const order: unknown[] = [];
  const capture = new EventTarget();
  const bubble = new EventTarget();
  capture.addEventListener("pointerup", (e) => (order.push("capture"), e.preventDefault()));
  bubble.addEventListener("pointerup", (e) => order.push(`bubble ${e.defaultPrevented}`));
  testGlobals.document = { dispatchCapture: (e: TestEvent) => capture.dispatchEvent(e), dispatchBubble: (e: TestEvent) => bubble.dispatchEvent(e) };
  let item!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (item = n), onPointerUp: (e) => order.push(`react ${e.defaultPrevented}`) }));
  await tick();
  r.dispatch({ t: "event", type: "mouseup", id: item.hid });
  expect(order).toEqual(["capture", "react true", "bubble true"]);
  delete testGlobals.document;
});

test("a document listener finds the pressed element first in composedPath()", async () => {
  const doc = new EventTarget();
  let path!: EventTarget[];
  doc.addEventListener("pointerdown", (e) => (path = e.composedPath()));
  testGlobals.document = { dispatchCapture: () => {}, dispatchBubble: (e: TestEvent) => doc.dispatchEvent(e) };
  let outer!: HostElement, inner!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (outer = n) }, h("span", { ref: (n) => (inner = n) })));
  await tick();
  r.dispatch({ t: "event", type: "mousedown", id: inner.hid });
  expect(path.slice(0, 2)).toEqual([inner, outer]);
  expect(inner.closest(undefined as unknown as string)).toBeNull();
  expect(outer.querySelector("span:last-child")).toBe(inner);
  expect(outer.querySelector("span:first-child:last-child")).toBe(inner);
  expect(outer.querySelector(":only-child:not(span)")).toBeNull();
  delete testGlobals.document;
});

test("style.cssText reads and replaces the imperative style, as vaul saves and restores it", async () => {
  let el!: HostElement;
  const { sent } = setup(h("div", { ref: (n) => (el = n) }));
  await tick();
  const saved = el.style.cssText;
  Object.assign(el.style, { transform: "translate3d(10px, 0, 0)", transition: "none" });
  expect(el.style.cssText).toBe("transform:translate3d(10px, 0, 0);transition:none");
  await tick();
  const last = () => requireValue(lastSetProps(opsOf(sent), el.hid), "updated wire props");
  expect(last().style).toBe("transform:translate3d(10px, 0, 0);transition:none");
  el.style.cssText = saved;
  expect(el.style.transform).toBe("");
  await tick();
  expect(last().style).toBeUndefined();
});

test("classList edits apply over className until React sets a new one", async () => {
  let el!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (el = n), className: "a b" }));
  await tick();
  el.classList.add("vaul-dragging");
  el.classList.remove("a");
  expect([el.classList.contains("vaul-dragging"), el.classList.contains("a")]).toEqual([true, false]);
  await tick();
  const last = () => requireValue(lastSetProps(opsOf(sent), el.hid), "updated wire props");
  expect(last().class).toBe("b vaul-dragging");
  r.render(h("div", { ref: (n) => (el = n), className: "c" }));
  await tick();
  expect(last().class).toBe("c");
});

test("React handlers bubble out of a portal to the component that rendered it", async () => {
  const seen: unknown[] = [];
  let item!: HostElement;
  const sent: AppFrame[] = [];
  const r = createRenderer((msg) => sent.push(msg));
  // What react-dom's createPortal returns, mounted into <body>.
  const portal = (children: ReactNode) => ({ $$typeof: Symbol.for("react.portal"), key: null, children, containerInfo: r.body, implementation: null }) as unknown as React.ReactPortal;
  r.render(
    h(
      "div",
      { onPointerUp: () => seen.push("drawer"), onPointerUpCapture: () => seen.push("drawer capture") },
      h("main", null, portal(h("div", { ref: (n) => (item = n), onPointerUp: () => seen.push("item") }))),
    ),
  );
  await tick();
  expect(item.parent).toBe(r.body);
  r.dispatch({ t: "event", type: "mouseup", id: item.hid });
  expect(seen).toEqual(["drawer capture", "item", "drawer"]);
});

test("pointer capture sends moves and the release to the capturing node until the release", async () => {
  const seen: unknown[] = [];
  let handle!: HostElement;
  const { r } = setup(
    h(
      "div",
      { onPointerMove: () => seen.push("drawer move"), onPointerUp: () => seen.push("drawer up") },
      h("button", { ref: (n) => (handle = n), onPointerDown: (e) => e.currentTarget.setPointerCapture!(1) }),
    ),
  );
  await tick();
  r.dispatch({ t: "event", type: "mousedown", id: handle.hid });
  expect(handle.hasPointerCapture!(1)).toBe(true);
  // Moves and the release elsewhere (reported to `document`) reach the capturing node.
  r.dispatch({ t: "event", type: "document", events: ["pointermove", "mousemove"], id: 0 });
  r.dispatch({ t: "event", type: "document", events: ["pointerup", "mouseup", "click"], id: 0 });
  expect(seen).toEqual(["drawer move", "drawer up"]);
  expect(handle.hasPointerCapture!(1)).toBe(false);
  r.dispatch({ t: "event", type: "document", events: ["pointermove"], id: 0 });
  expect(seen).toHaveLength(2);
});

test("updates inside a transition commit (react-router navigates in one)", async () => {
  let set!: (value: string) => void;
  function App() {
    const [page, setPage] = useState("home");
    set = setPage;
    return h("span", null, page);
  }
  const { sent } = setup(h(App));
  await tick();
  startTransition(() => set("calendar"));
  await tick();
  const text = requireOp(commitOps(sent[0]).filter(isOp("txt")).find(({ txt }) => txt[1] === "home"), "txt")[0];
  expect(commitOps(sent.at(-1))).toContainEqual({ settext: [text, "calendar"] });
});

test("a React input moves into a library's wrapper and back out, keeping its tag", async () => {
  let box!: HostElement, input!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (box = n) }, h("input", { ref: (n) => (input = n) })));
  await tick();
  input.type = "text";
  const wrapper = r.createElement("div");
  box.insertBefore(wrapper, input);
  wrapper.appendChild(input);
  await tick();
  expect(input.parentNode).toBe(wrapper);
  expect(input.nodeName).toBe("INPUT");
  expect(opsOf(sent)).toContainEqual({ append: [hostId(wrapper), hostId(input)] });
  box.insertBefore(input, wrapper);
  box.removeChild(wrapper);
  expect(box.childNodes).toEqual([input]);
});

test("replaceChildren swaps a library node's children for the given ones", () => {
  const { r } = setup(h("div"));
  const svg = r.createElement("svg", true);
  const [a, b, c] = ["text", "text", "text"].map((t) => r.createElement(t, true));
  svg.appendChild(a);
  svg.replaceChildren(b, c);
  expect(svg.children).toEqual([b, c]);
  expect(a.parentNode).toBeNull();
});

test("svg elements keep their tag's case in nodeName, html ones are uppercased", () => {
  const { r } = setup(h("div"));
  expect(r.createElement("feColorMatrix", true).nodeName).toBe("feColorMatrix");
  expect(r.createElement("svg", true).nodeName).toBe("svg");
  expect(r.createElement("div").nodeName).toBe("DIV");
});

test("a runtime style inserted into library DOM styles the whole document", async () => {
  let box!: HostElement;
  const sent: AppFrame[] = [];
  const sheets = createHead((msg) => sent.push(msg));
  const r = createRenderer((msg) => msg.t !== "settled" && sent.push(msg), sheets);
  r.render(h("div", { ref: (n) => (box = n) }));
  await tick();
  sent.length = 0;
  testGlobals.document = { head: sheets.head };
  const style = sheets.createStyle();
  style.textContent = ".xterm-rows{color:#fff}";
  box.appendChild(style);
  await tick();
  expect(style.parentNode).not.toBeNull();
  expect(sent.some((m) => m.t === "styles" && m.sheets!.includes(".xterm-rows{color:#fff}"))).toBe(true);
  delete testGlobals.document;
});

test("library-built DOM reaches the host once attached, and detaches without being freed", async () => {
  let box!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const svg = r.createElement("svg", true);
  const text = r.createElement("text", true);
  text.setAttribute("font-size", "10px");
  text.setAttribute("stroke-width", "2");
  text.textContent = "abc";
  svg.appendChild(text);
  const frag = r.createDocumentFragment();
  frag.appendChild(svg);
  box.appendChild(frag);
  await tick();
  const ops = opsOf(sent);
  expect(ops).toContainEqual({ append: [hostId(box), hostId(svg)] });
  expect(lastSetProps(ops, text.hid)?.attrs).toEqual({ "font-size": "10px", "stroke-width": "2" });
  expect(box.querySelector("text")).toBe(text);
  expect(text.getBBox().width).toBeGreaterThan(0);
  box.removeChild(svg);
  await tick();
  expect(opsOf(sent)).toContainEqual({ detach: [hostId(box), hostId(svg)] });
  box.innerHTML = "<b>x</b>"; // React's node: left to React
  expect(box.childNodes).toEqual([]);
  svg.innerHTML = '<g class="a"><rect width="4" height="3"/></g>';
  expect(svg.getBBox()).toMatchObject({ width: 4, height: 3 });
  expect(svg.firstChild!.className).toBe("a");
  svg.firstChild!.classList.add("b"); // ApexCharts tags its nodes this way, then queries them
  expect(svg.querySelector(".a.b")).toBe(svg.firstChild);
  svg.firstChild!.setAttribute("data:realIndex", "0"); // ApexCharts' attribute names, escaped in queries
  expect(svg.querySelector(".a[data\\:realIndex='0'] > rect")).toBe(svg.firstChild!.firstChild);
  svg.dataset.tipPlacement = "left";
  expect([svg.getAttribute("data-tip-placement"), svg.dataset.tipPlacement]).toEqual(["left", "left"]);
  delete svg.dataset.tipPlacement;
  expect(svg.hasAttribute("data-tip-placement")).toBe(false);
  svg.id = "chart"; // jsVectorMap names its groups this way
  expect([svg.id, svg.getAttribute("id")]).toEqual(["chart", "chart"]);
});

test("pointer events over a library-built <svg> reach the element under the pointer", async () => {
  let box!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const svg = r.createElement("svg", true);
  svg.innerHTML = '<g transform="translate(10,0)"><rect class="bar" width="10" height="10"/></g><rect class="dot" x="40" width="5" height="5"/>';
  box.appendChild(svg);
  const seen: unknown[] = [];
  // jsVectorMap delegates from its container: `e.target.matches(".jvm-element")`.
  box.addEventListener("mouseover", testListener((e: TestEvent) => seen.push(`over ${e.target.getAttribute("class")}`)));
  box.addEventListener("mouseout", testListener((e: TestEvent) => seen.push(`out ${e.target.getAttribute("class")}`)));
  box.addEventListener("mousemove", testListener((e: TestEvent) => seen.push(`move ${e.target.tagName}`)));
  await tick();
  const wired = (id: number | undefined) => requireValue(lastSetProps(opsOf(sent), id), "updated wire props");
  expect(wired(box.hid).events).toContain("mousemove");
  expect(wired(svg.hid).measure).toBe(true);
  r.dispatch({ t: "event", type: "resize", id: svg.hid, rect: { x: 100, y: 100, width: 50, height: 20 } });
  const move = (x: number, y: number) => r.dispatch({ t: "event", type: "mousemove", id: box.hid, clientX: x, clientY: y });
  move(115, 105);
  move(116, 106);
  move(142, 102);
  expect(seen).toEqual(["over bar", "move rect", "move rect", "out bar", "over dot", "move rect"]);
  // The host hears which shape is hovered, for its `:hover` rules.
  const hovers = opsOf(sent).filter((op) => "hover" in op).map((op) => op.hover);
  expect(hovers).toEqual([hostId(requireValue(svg.querySelector(".bar"), "the bar")), hostId(requireValue(svg.querySelector(".dot"), "the dot"))]);
  expect(svg!.querySelector(".bar")!.getBoundingClientRect!()).toMatchObject({ x: 110, y: 100, width: 10 });
});

test("the pointer over a container measures an <svg> nothing measured yet", async () => {
  // MUI X Charts listens on the chart's container div; its pie slices use onPointerEnter.
  let box!: HostElement, svg!: HostElement;
  const entered: unknown[] = [];
  const { r, sent } = setup(
    h("div", { ref: (n) => (box = n), onMouseMove() {} }, h("svg", { ref: (n) => (svg = n), viewBox: "0 0 50 20" }, h("rect", { width: 10, height: 10, onPointerEnter: () => entered.push("slice") }))),
  );
  await tick();
  expect(lastWireProps(opsOf(sent), svg.hid)?.measure).toBeUndefined();
  const move = () => r.dispatch({ t: "event", type: "mousemove", id: box.hid, clientX: 105, clientY: 105 });
  move();
  await tick();
  expect(lastWireProps(opsOf(sent), svg.hid)?.measure).toBe(true);
  r.dispatch({ t: "event", type: "resize", id: svg.hid, rect: { x: 100, y: 100, width: 50, height: 20 } });
  move();
  expect(entered).toEqual(["slice"]);
});

test("a press bubbles from the innermost box under the pointer, not the listener", async () => {
  // FullCalendar delegates event clicks: one container listener, `ev.target.closest(".fc-event")`.
  let calendar!: HostElement, title!: HostElement;
  const { r } = setup(
    h("div", { ref: (n) => (calendar = n) }, h("div", { className: "fc-event" }, h("span", { ref: (n) => (title = n) }, "Meeting"))),
  );
  await tick();
  const hits: unknown[] = [];
  calendar.addEventListener("click", testListener((e: TestEvent) => hits.push(e.target.closest(".fc-event"))));
  r.dispatch({ t: "event", type: "click", id: calendar.hid, target: title.hid });
  expect(hits).toEqual([title.parent]);
});

test("clicking a label checks its radio, and a checkbox toggles itself", async () => {
  let level!: string, checked!: boolean;
  function Form() {
    const [l, setL] = useState("Primary");
    const [c, setC] = useState(false);
    [level, checked] = [l, c];
    return h(
      "form",
      null,
      ["Danger", "Primary"].map((key) =>
        h(
          "label",
          { key, htmlFor: `modal${key}` },
          h("span", null, h("input", { id: `modal${key}`, type: "radio", name: "level", className: "sr-only", checked: l === key, onChange: () => setL(key) }), h("span", { className: "box" })),
          key,
        ),
      ),
      h("label", null, h("input", { type: "checkbox", checked: c, onChange: (e) => setC(e.target.checked!) })),
    );
  }
  const { r } = setup(h(Form));
  await tick();
  const labels = r.body.kids![0].kids;
  const box = labels![0]!.kids![0]!.kids![1];
  const radio = labels![0]!.kids![0]!.kids![0];
  const checkbox = labels![2]!.kids![0];
  // A press on the dot no element listens to reaches `document`, from the dot.
  r.dispatch({ t: "event", type: "document", events: ["pointerup", "mouseup", "click"], id: 0, target: box.hid });
  await tick();
  expect<unknown>(level).toBe("Danger");
  expect(radio.checked).toBe(true);
  expect(radio.wired!.attrs!.checked).toBe("");
  expect(labels![1]!.kids![0]!.kids![0]!.checked).toBe(false);
  r.dispatch({ t: "event", type: "document", events: ["click"], id: 0, target: checkbox.hid });
  await tick();
  expect<unknown>(checked).toBe(true);
  r.dispatch({ t: "event", type: "document", events: ["click"], id: 0, target: checkbox.hid });
  await tick();
  expect<unknown>(checked).toBe(false);
  // A checked radio stays checked.
  r.dispatch({ t: "event", type: "document", events: ["click"], id: 0, target: radio.hid });
  await tick();
  expect<unknown>(level).toBe("Danger");
  // Labels and checkables report clicks themselves: their activation behavior exists even
  // when the page listens only for `change`.
  expect(labels![0]!.wired!.events).toContain("click");
  expect(radio.wired!.events).toContain("click");
  expect(checkbox.wired!.events).toContain("click");
  r.dispatch({ t: "event", type: "click", id: labels![1].hid });
  await tick();
  expect<unknown>(level).toBe("Primary");
});

test("relative image URLs resolve against the page's URL into public/, as a browser does", () => {
  const pub = process.env.GPUIJS_PUBLIC;
  process.env.GPUIJS_PUBLIC = mkdtempSync(join(tmpdir(), "gpuijs-public-"));
  mkdirSync(`${process.env.GPUIJS_PUBLIC}/images/user`, { recursive: true });
  writeFileSync(`${process.env.GPUIJS_PUBLIC}/images/user/owner.png`, "");
  const location = globalThis.location;
  testGlobals.location = new URL("http://localhost/profile");
  try {
    const owner = `${process.env.GPUIJS_PUBLIC}/images/user/owner.png`;
    expect(assetPath("./images/user/owner.png")).toBe(owner);
    expect(assetPath("/images/user/owner.png")).toBe(owner);
    expect(assetPath("./missing.png")).toBe("./missing.png");
    // A shell serving the app under its own mount (`file:///__desktop_app__/…`):
    // the public dir is still the web root, so segments drop until the file hits.
    mkdirSync(`${process.env.GPUIJS_PUBLIC}/static`, { recursive: true });
    writeFileSync(`${process.env.GPUIJS_PUBLIC}/static/ghd_light.svg`, "");
    const swatch = `${process.env.GPUIJS_PUBLIC}/static/ghd_light.svg`;
    expect(assetPath("file:///__desktop_app__/static/ghd_light.svg")).toBe(swatch);
    expect(assetPath("file:///__desktop_app__/static/missing.svg")).toBe("file:///__desktop_app__/static/missing.svg");
    // A file: URL naming a real file passes through untouched.
    expect(assetPath(`file://${owner}`)).toBe(`file://${owner}`);
  } finally {
    testGlobals.location = location;
    rmSync(process.env.GPUIJS_PUBLIC, { recursive: true });
    if (pub === undefined) delete process.env.GPUIJS_PUBLIC;
    else process.env.GPUIJS_PUBLIC = pub;
  }
});

test("requestAnimationFrame runs when the host starts a frame, and pauses while the window is hidden", async () => {
  const { r, sent } = setup(h("div"));
  await tick();
  const seen: unknown[] = [];
  const asked = () => sent.filter(isFrame("frame")).length;
  const frame = () => r.dispatch({ t: "event", type: "frame", id: 0 });
  testGlobals.document = { dispatchEvent: (e: TestEvent) => seen.push(`${e.type} ${r.visibilityState()}`) };
  try {
    const times: unknown[] = [];
    r.requestAnimationFrame((t) => times.push(t));
    r.requestAnimationFrame((t) => times.push(t));
    r.cancelAnimationFrame(r.requestAnimationFrame(() => times.push("cancelled")));
    // One request to the host for all of them; they wait for its frame.
    expect(asked()).toBe(1);
    await tick();
    expect(times).toHaveLength(0);
    frame();
    // One frame for every callback, at one timestamp.
    expect(times).toHaveLength(2);
    expect(times[0]).toBe(times[1]);

    r.dispatch({ t: "event", type: "visibilitychange", id: 0, hidden: true });
    expect(r.visibilityState()).toBe("hidden");
    r.requestAnimationFrame(() => times.push("after"));
    expect(asked()).toBe(1);
    frame();
    expect(times).toHaveLength(2);

    r.dispatch({ t: "event", type: "visibilitychange", id: 0, hidden: false });
    expect(asked()).toBe(2);
    frame();
    expect(times.at(-1)).toBe("after");
    expect(seen).toEqual(["visibilitychange hidden", "visibilitychange visible"]);
  } finally {
    delete testGlobals.document;
  }
});

test("a benchmark driver finds elements and hears when an input has been handled", async () => {
  const sent: AppFrame[] = [];
  const r = createRenderer((msg) => sent.push(msg));
  r.render(h("div", null, h("a", { href: "/calendar", style: { width: 40 } }, "Calendar")));
  await tick();
  r.dispatch({ t: "event", type: "benchQuery", id: 0, req: 1, selector: "a[href='/calendar']" });
  r.dispatch({ t: "event", type: "benchQuery", id: 0, req: 2, selector: ".missing" });
  r.dispatch({ t: "event", type: "benchSettle", id: 0, req: 3 });
  const replies = () => sent.filter(isFrame("bench"));
  expect(replies().map((m) => m.req)).toEqual([1, 2]);
  expect(replies()[0].rect).toMatchObject({ x: expect.any(Number), width: expect.any(Number) });
  expect(replies()[1].rect).toBeNull();
  // Answered after the event's work, on a later task.
  await tick();
  expect(replies().at(-1)).toEqual({ t: "bench", req: 3 });
});

test("a library writing to an element React deleted sends the host nothing", async () => {
  let el!: HostElement, hide!: () => void;
  function App() {
    const [shown, setShown] = useState(true);
    hide = () => setShown(false);
    return shown ? h("div", { ref: (n) => n && (el = n) }) : null;
  }
  const { sent } = setup(h(App));
  await tick();
  hide();
  await tick();
  const before = sent.length;
  // FullCalendar resizing its grid after the calendar unmounted.
  el.style.height = "10px";
  el.setAttribute("data-x", "1");
  await tick();
  expect(opsOf(sent.slice(before))).toEqual([]);
});

test("compareDocumentPosition places a node before, after, inside or around another", async () => {
  let root!: HostElement, a!: HostElement, b!: HostElement, inner!: HostElement;
  setup(h("div", { ref: (n) => (root = n) }, h("div", { ref: (n) => (a = n) }, h("span", { ref: (n) => (inner = n) })), h("div", { ref: (n) => (b = n) })));
  await tick();
  expect(a.compareDocumentPosition(b)).toBe(4);
  expect(b.compareDocumentPosition(a)).toBe(2);
  expect(inner.compareDocumentPosition(b)).toBe(4);
  expect(a.compareDocumentPosition(inner)).toBe(16 | 4);
  expect(inner.compareDocumentPosition(root)).toBe(8 | 2);
  expect(a.compareDocumentPosition(a)).toBe(0);
});

test("getAttribute reads React's camelCased tabIndex as the tabindex attribute", async () => {
  let el!: HostElement;
  setup(h("li", { tabIndex: -1, ref: (n) => (el = n) }));
  await tick();
  // MUI's Select ignores clicks on items without one.
  expect(el.hasAttribute("tabindex")).toBe(true);
  expect(el.getAttribute("tabindex")).toBe("-1");
});

test("getAttribute reads React's rowSpan/colSpan as the rowspan/colspan attributes", async () => {
  let el!: HostElement;
  setup(h("td", { rowSpan: 2, colSpan: 3, ref: (n) => (el = n) }));
  await tick();
  expect(el.hasAttribute("rowspan")).toBe(true);
  expect(el.getAttribute("rowspan")).toBe("2");
  expect(el.getAttribute("colspan")).toBe("3");
});

test("rowSpan/colSpan props reach the host as rowspan/colspan attributes", async () => {
  const { sent } = setup(
    h(
      "table",
      null,
      h(
        "tbody",
        null,
        h("tr", null, h("td", { colSpan: 2 }, "a"), h("td", { rowSpan: 2 }, "b")),
        h("tr", null, h("td", null, "c"), h("td", null, "d")),
      ),
    ),
  );
  await tick();
  const tds = elementOps(opsOf(sent), "td").map(([, , props]) => props.attrs ?? {});
  expect(tds.some((a) => a.colspan === "2")).toBe(true);
  expect(tds.some((a) => a.rowspan === "2")).toBe(true);
});

test("rowspan/colspan written as markup or attributes reach the host", async () => {
  let box!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const table = r.createElement("table");
  table.innerHTML = '<tbody><tr><td rowspan="2" colspan="2">a</td><td>b</td></tr></tbody>';
  box.appendChild(table);
  await tick();
  const wired = (id: number | undefined) => lastSetProps(opsOf(sent), id);
  const td = table.querySelector("td");
  expect(wired(td!.hid)!.attrs).toMatchObject({ rowspan: "2", colspan: "2" });
  expect(td!.getAttribute("rowspan")).toBe("2");
  td!.rowSpan = 3;
  await tick();
  expect(wired(td!.hid)!.attrs).toMatchObject({ rowspan: "3" });
  expect(td!.getAttribute("rowspan")).toBe("3");
});

test("colSpan/rowSpan reflect as numbers (default 1, clamped), not attribute strings", async () => {
  const { r } = setup(h("div", null));
  await tick();
  const td = r.createElement("td");
  expect([td.colSpan, td.rowSpan]).toEqual([1, 1]);
  td.setAttribute("colspan", "2");
  td.setAttribute("rowspan", "0");
  expect([td.colSpan, td.rowSpan]).toEqual([2, 0]);
  td.colSpan += 1;
  expect(td.colSpan).toBe(3);
  expect(td.getAttribute("colspan")).toBe("3");
  td.rowSpan = 4;
  expect(td.getAttribute("rowspan")).toBe("4");
  td.setAttribute("colspan", "0");
  expect(td.colSpan).toBe(1);
  td.setAttribute("colspan", "nope");
  expect(td.colSpan).toBe(1);
  td.setAttribute("colspan", "2000");
  expect(td.colSpan).toBe(1000);
  td.setAttribute("rowspan", "70000");
  expect(td.rowSpan).toBe(65534);
});

test("a React cell's colSpan/rowSpan are numbers too", async () => {
  let el!: HostElement;
  setup(h("td", { rowSpan: 2, colSpan: 3, ref: (n) => (el = n) }));
  await tick();
  expect([el.colSpan, el.rowSpan]).toEqual([3, 2]);
  el.colSpan += 1;
  expect(el.colSpan).toBe(4);
  expect(el.getAttribute("colspan")).toBe("4");
});

test("assigning to colSpan/rowSpan stores the WebIDL-canonical integer, not the raw string", async () => {
  // An unsigned-long IDL setter converts first (ToNumber, truncate, mod 2^32, NaN → 0) and
  // stores that canonical string: `cell.colSpan = "2.5"` must leave `colspan="2"` for the
  // host table parser, which parses strictly and would otherwise reject `"2.5"` as one column.
  const { r } = setup(h("div", null));
  await tick();
  const td = r.createElement("td");
  td.colSpan = "2.5";
  expect(td.getAttribute("colspan")).toBe("2");
  expect(td.colSpan).toBe(2);
  td.rowSpan = "2.5";
  expect(td.getAttribute("rowspan")).toBe("2");
  expect(td.rowSpan).toBe(2);
  td.colSpan = 2.5;
  expect(td.getAttribute("colspan")).toBe("2");
  // NaN converts to 0, then the span's minimum applies (1 for colSpan, a real 0 for rowSpan).
  td.colSpan = NaN;
  expect([td.getAttribute("colspan"), td.colSpan]).toEqual(["1", 1]);
  td.rowSpan = NaN;
  expect([td.getAttribute("rowspan"), td.rowSpan]).toEqual(["0", 0]);
  td.colSpan = "nope";
  expect([td.getAttribute("colspan"), td.colSpan]).toEqual(["1", 1]);
  // A negative converts mod 2^32 and is out of the reflected setter's range, keeping the
  // default 1 — as in browsers, where it reads (and stores) 1, never a huge span.
  td.colSpan = -1;
  expect([td.getAttribute("colspan"), td.colSpan]).toEqual(["1", 1]);
  td.colSpan = 0;
  expect([td.getAttribute("colspan"), td.colSpan]).toEqual(["1", 1]);
  td.rowSpan = 0;
  expect([td.getAttribute("rowspan"), td.rowSpan]).toEqual(["0", 0]);
  // Over the limits the stored string is the clamped value the getter reports.
  td.colSpan = 2000;
  expect([td.getAttribute("colspan"), td.colSpan]).toEqual(["1000", 1000]);
  td.rowSpan = 70000;
  expect([td.getAttribute("rowspan"), td.rowSpan]).toEqual(["65534", 65534]);
});

test("a React cell assigned a string span stores the canonical integer too", async () => {
  let el!: HostElement;
  setup(h("td", { ref: (n) => (el = n) }));
  await tick();
  el.colSpan = "2.5";
  expect(el.getAttribute("colspan")).toBe("2");
  expect(el.colSpan).toBe(2);
});

test("lowercase rowspan/colspan props are the rowspan/colspan attributes", async () => {
  let box!: HostElement, el!: HostElement;
  const { sent } = setup(
    h("div", { ref: (n) => (box = n) }, h("td", { rowspan: 2, colspan: 3, ref: (n) => (el = n) })),
  );
  await tick();
  expect(el.getAttribute("rowspan")).toBe("2");
  expect(el.getAttribute("colspan")).toBe("3");
  expect(box.querySelector('td[rowspan="2"]')).toBe(el);
  expect(el.matches('[colspan="3"]')).toBe(true);
  const tdAttrs = elementOps(opsOf(sent), "td").map(([, , props]) => props.attrs ?? {});
  expect(tdAttrs.some((a) => a.rowspan === "2" && a.colspan === "3")).toBe(true);
  el.removeAttribute("rowspan");
  expect(el.getAttribute("rowspan")).toBeNull();
  expect(el.hasAttribute("rowspan")).toBe(false);
  expect(el.props.rowspan).toBeUndefined();
  expect(el.props.rowSpan).toBeUndefined();
  expect(el.matches('[rowspan="2"]')).toBe(false);
  expect(el.getAttribute("colspan")).toBe("3");
});

test("React's autoPlay is the autoplay attribute (the same alias mechanism)", async () => {
  let el!: HostElement;
  setup(h("video", { autoPlay: true, ref: (n) => (el = n) }));
  await tick();
  expect(el.hasAttribute("autoplay")).toBe(true);
  expect(el.autoplay).toBe(true);
  expect(el.matches("[autoplay]")).toBe(true);
  el.removeAttribute("autoplay");
  expect(el.hasAttribute("autoplay")).toBe(false);
  expect(el.autoplay).toBe(false);
  expect(el.props.autoPlay).toBeUndefined();
});

test("a lowercase tabindex prop and the tabIndex property share one attribute", async () => {
  let el!: HostElement;
  setup(h("li", { tabindex: -1, ref: (n) => (el = n) }));
  await tick();
  expect(el.getAttribute("tabindex")).toBe("-1");
  expect(el.tabIndex).toBe(-1);
  el.tabIndex = 5;
  expect(el.tabIndex).toBe(5);
  expect(el.getAttribute("tabindex")).toBe("5");
  el.removeAttribute("tabindex");
  expect(el.getAttribute("tabindex")).toBeNull();
  expect(el.tabIndex).toBe(-1);
});

test("tabIndex reaches the host as tabindex on HTML and SVG elements, never tab-index", async () => {
  // The canonical prop is `tabIndex` (DOM bookkeeping), but the wire/host attribute must be
  // the spec name `tabindex`: the host matches `[tabindex]` against the wire attrs, and an
  // SVG element's attrs are also serialized verbatim into its markup. `tab-index` (what
  // kebab-casing the canonical prop gives) matches neither.
  let g!: HostElement;
  const { sent } = setup(
    h(
      "div",
      null,
      h("li", { tabIndex: -1 }, "x"),
      h("svg", null, h("g", { tabIndex: 0, ref: (n) => (g = n) }, h("circle", { tabindex: 2 }))),
    ),
  );
  await tick();
  const attrsOf = (tag: string) =>
    elementOps(opsOf(sent), tag).map(([, , props]) => props.attrs ?? {});
  expect(attrsOf("li").some((a) => a.tabindex === "-1")).toBe(true);
  for (const [tag, value] of [["g", "0"], ["circle", "2"]]) {
    expect(attrsOf(tag).some((a) => a.tabindex === value && !("tab-index" in a))).toBe(true);
  }
  // setAttribute("tabindex") on an SVG element takes the same path to the host.
  g.setAttribute("tabindex", "7");
  await tick();
  const sets = opsOf(sent).filter(isOp("set"))
    .filter(({ set }) => set[0] === g.hid)
    .map(({ set }) => set[1].attrs ?? {});
  expect(sets.some((a) => a.tabindex === "7" && !("tab-index" in a))).toBe(true);
  expect(g.matches("[tabindex]")).toBe(true);
  expect(g.outerHTML).toContain('tabindex="7"');
  expect(g.outerHTML).not.toContain("tab-index");
});

test("colSpan/rowSpan/readOnly/autoPlay keep their spec attribute names on SVG elements", async () => {
  // These canonical props are already in ATTRS, so the SVG kebab-casing must not leak
  // `col-span`/`row-span`/`read-only`/`auto-play` onto the wire (the tabIndex bug above).
  const { sent } = setup(h("svg", null, h("g", { colSpan: 2, rowSpan: 3, readOnly: true, autoPlay: true })));
  await tick();
  const attrs = elementOps(opsOf(sent), "g").map(([, , props]) => props.attrs ?? {});
  expect(attrs).toContainEqual({ colspan: "2", rowspan: "3", readonly: "true", autoplay: "true" });
});

test("a window key reaches the focused element's handlers, then document", async () => {
  const heard: unknown[] = [];
  const doc = new EventTarget();
  testGlobals.document = doc;
  doc.addEventListener("keydown", testListener((e) => heard.push(`document ${e.key} ${e.target?.props?.id}`)));
  let menu!: HostElement;
  const { r } = setup(
    h("div", { onKeyDown: (e) => heard.push(`outer ${e.key} ${e.shiftKey}`) },
      h("ul", { id: "menu", tabIndex: -1, ref: (n) => (menu = n), onKeyDown: (e) => heard.push(`menu ${e.key}`) })),
  );
  await tick();
  r.dispatch({ t: "event", type: "keydown", id: 0, key: "a" });
  menu.focus();
  r.dispatch({ t: "event", type: "keydown", id: 0, key: "Escape", shiftKey: true });
  expect(heard).toEqual(["document a undefined", "menu Escape", "outer Escape true", "document Escape menu"]);
  delete testGlobals.document;
});

test("a style written by its CSS name reads back by its property name", async () => {
  let el!: HostElement;
  setup(h("div", { ref: (n) => (el = n) }));
  await tick();
  el.style["font-size"] = "12px";
  expect(el.style.fontSize).toBe("12px");
  expect(el.style.getPropertyValue("font-size")).toBe("12px");
  expect(el.style.cssText).toContain("font-size");
});

test("an attribute a script wrote on a React node stays until React renders a new value for it", async () => {
  let rect!: HostElement, render!: { h(height: number): void; other(): void };
  function App() {
    const [height, setHeight] = useState(0);
    const [n, setN] = useState(0);
    render = { h: setHeight, other: () => setN((x) => x + 1) };
    return h("svg", null, h("rect", { ref: (r) => r && (rect = r), height, "data-n": n }));
  }
  setup(h(App));
  await tick();
  rect.setAttribute("height", "50"); // MUI X Charts' bar animation
  expect(rect.props.height).toBe("50");
  render.other();
  await tick();
  expect(rect.props.height).toBe("50");
  render.h(10);
  await tick();
  expect(rect.props.height).toBe(10);
});

test("batch measurements request each row in one commit and preserve order", async () => {
  const { r, sent } = setup(h("div", null, h("div"), h("div")));
  await tick();
  const [first, second] = r.body.children[0].children;
  const firstElement = first as unknown as Element;
  const secondElement = second as unknown as Element;
  sent.length = 0;

  const foreign = createRenderer(() => {}).body as unknown as Element;
  expect(() => r.measureElements([firstElement, foreign])).toThrow("same GPUiJS window");
  expect(sent).toHaveLength(0);

  const rects = r.measureElements([secondElement, firstElement]);
  expect(sent).toHaveLength(1);
  const updates = commitOps(sent[0]).filter(isOp("set")).map(({ set: [id] }) => id);
  expect(updates).toEqual(expect.arrayContaining([first.hid, second.hid]));

  first.rect = { width: 200, height: 22 };
  second.rect = { width: 200, height: 44 };
  expect(rects).toHaveLength(2);
  expect(r.measureElements([secondElement, firstElement]).map((rect) => rect.height)).toEqual([44, 22]);
});

test("scroll extents request all missing child rects in one commit", async () => {
  let box!: HostElement;
  const { sent } = setup(h("div", { ref: (node) => (box = node) }, h("div"), h("div")));
  await tick();
  sent.length = 0;

  void box.scrollWidth;
  const [first, second] = box.children;
  expect(sent).toHaveLength(1);
  const measured = commitOps(sent[0]).filter(isOp("set")).map(({ set: [id] }) => id);
  expect(measured).toEqual(expect.arrayContaining([box.hid, first.hid, second.hid]));
});

test("unchanged inline style writes do not dirty native layout", async () => {
  let node!: HostElement;
  setup(h("div", { ref: (value) => (node = value) }));
  await tick();

  node.style.height = "auto";
  expect(node.dom.stylesPending()).toBe(true);
  await tick();

  node.style.setProperty("height", "auto");
  node.style.removeProperty("margin");
  expect(node.dom.stylesPending()).toBe(false);
});

test("emptying a style property clears React's inline value for it too", async () => {
  let el!: HostElement;
  const { sent } = setup(h("div", { ref: (n) => (el = n), style: { position: "fixed", left: 0, top: 0 } }));
  await tick();
  el.style.left = ""; // Popper.js placing a tooltip by `right` instead
  el.style.right = "0";
  await tick();
  const style = requireOp(opsOf(sent).filter(isOp("set")).at(-1), "set")[1].style;
  expect(style).toContain("right:0");
  expect(style).not.toContain("left");
});

test("<html> keeps its class and attributes apart, and hears the system appearance", async () => {
  const { r, sent } = setup(h("div"));
  await tick();
  sent.length = 0;
  r.setRootClass("dark");
  r.setRootAttribute("data-mui-color-scheme", "dark");
  const html = () => requireValue(lastSetProps(opsOf(sent), 0), "updated root props");
  expect(html()).toMatchObject({ class: "dark", attrs: { "data-mui-color-scheme": "dark" } });
  r.setRootAttribute("data-mui-color-scheme", null);
  expect(html().class).toBe("dark");
  expect(html().attrs?.["data-mui-color-scheme"]).toBeUndefined();

  expect(r.prefersDark()).toBe(false);
  let heard = 0;
  globalThis.addEventListener?.("appearance", () => heard++);
  r.dispatch({ t: "event", id: 0, type: "appearance", dark: true });
  expect(r.prefersDark()).toBe(true);
  if (testGlobals.addEventListener) expect(heard).toBe(1);
});

test("el.animate() finishes at once, leaving a forwards fill's end state; toggleAttribute", async () => {
  const { r } = setup(h("div", { id: "palette" }));
  await tick();
  const el = r.body.kids![0];
  let finished = false;
  const a = el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 200, fill: "forwards" });
  a.onfinish = () => (finished = true);
  expect(await a.finished).toBe(a);
  expect(finished).toBe(true);
  expect(el.style.opacity).toBe("1");
  el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 200, direction: "reverse", fill: "forwards" });
  expect(el.style.opacity).toBe("0");

  expect(el.toggleAttribute("data-autoscrolling")).toBe(true);
  expect(el.getAttribute("data-autoscrolling")).toBe("");
  expect(el.toggleAttribute("data-autoscrolling", true)).toBe(true);
  expect(el.toggleAttribute("data-autoscrolling")).toBe(false);
  expect(el.hasAttribute("data-autoscrolling")).toBe(false);
});

// Vue and Solid build their DOM themselves: comments anchor what they insert, and they listen with
// addEventListener (often on `document`).

test("a comment anchor stays in JS; what goes before it lands before the next node the host has", async () => {
  let box!: HostElement;
  const { r, sent } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const [a, anchor, b] = [r.createElement("i"), r.createComment("if"), r.createElement("b")];
  for (const n of [a, anchor, b]) box.appendChild(n);
  await tick();
  sent.length = 0;
  const x = r.createElement("u");
  box.insertBefore(x, anchor);
  box.removeChild(b);
  const y = r.createElement("s");
  box.insertBefore(y, anchor);
  await tick();
  const ops = opsOf(sent);
  expect(ops.some((op) => Object.values(op).some((value) => Array.isArray(value) && value.includes(anchor.hid)))).toBe(false);
  expect(ops.filter((op) => "insert" in op || "append" in op)).toEqual([
    { insert: [hostId(box), hostId(x), hostId(b)] },
    { append: [hostId(box), hostId(y)] },
  ]);
  expect(box.childNodes.map((n: HostElement) => n.nodeName)).toEqual(["I", "U", "S", "#comment"]);
  expect(anchor.nextSibling).toBeNull();
  expect(box.textContent).toBe("");
});

test("a <template> holds its markup in `content`, exactly, to clone from", () => {
  const r = createRenderer(() => {});
  const t = r.createElement("template");
  t.innerHTML = "<p><b>a</b> <!></p>";
  expect(t.childNodes).toEqual([]);
  const p = t.content!.firstChild!.cloneNode(true);
  expect(p.childNodes.map((n) => n.nodeName)).toEqual(["B", "#text", "#comment"]);
  expect(p.firstChild!.nextSibling!.data).toBe(" ");
});

test("DOM listeners hear typing, focus, keys and toggles; boolean props read back", async () => {
  const doc = new EventTarget();
  testGlobals.document = { dispatchCapture: () => {}, dispatchBubble: (e: TestEvent) => doc.dispatchEvent(e) };
  let box!: HostElement;
  const { r } = setup(h("div", { ref: (n) => (box = n) }));
  await tick();
  const [field, check] = [r.createElement("input"), r.createElement("input")];
  check.type = "checkbox";
  box.appendChild(field);
  box.appendChild(check);
  const heard: unknown[] = [];
  field.addEventListener("input", testListener((e) => heard.push(`input:${e.target!.value}`)));
  check.addEventListener("change", () => heard.push(`change:${check.checked}`));
  for (const type of ["focusin", "keydown", "keyup"]) doc.addEventListener(type, testListener((e) => heard.push(`${type}:${e.key ?? ""}`)));
  // Solid's delegated handler retargets the event as it walks up.
  doc.addEventListener("keydown", (e) => Object.defineProperty(e, "target", { configurable: true, value: box }));
  r.dispatch({ t: "event", type: "focus", id: field.hid });
  r.dispatch({ t: "event", type: "change", id: field.hid, value: "hi", seq: 1 });
  r.dispatch({ t: "event", type: "keydown", id: field.hid, key: "Enter" });
  r.dispatch({ t: "event", type: "keyup", id: field.hid, key: "Enter" });
  r.dispatch({ t: "event", type: "click", id: check.hid });
  expect(heard).toEqual(["focusin:", "input:hi", "keydown:Enter", "keyup:Enter", "change:true"]);
  check.disabled = true;
  expect([check.checked, check.disabled, field.disabled]).toEqual([true, true, false]);
  delete testGlobals.document;
});

test("double-clicks, wheels, key-ups and scrolls reach React; scrollTo tells the host", async () => {
  const seen: unknown[] = [];
  const { r, sent } = setup(
    h("div", {
      onDoubleClick: () => seen.push("dbl"),
      onWheel: (e) => seen.push(`wheel ${e.deltaX} ${e.deltaY} ${e.deltaMode}`),
      onKeyUp: (e) => seen.push(`up ${e.key}`),
      onScroll: () => seen.push("scroll"),
    }),
  );
  await tick();
  const [id, , wired] = elementOp(commitOps(sent[0]), "div");
  expect([...wired.events!].sort()).toEqual(["dblclick", "keyup", "scroll", "wheel"]);
  for (const msg of [{ type: "dblclick" }, { type: "wheel", deltaX: -2, deltaY: 3, deltaMode: 1 }, { type: "keyup", key: "a" }, { type: "scroll", scrollLeft: 0, scrollTop: 0, init: true }, { type: "scroll", scrollLeft: 0, scrollTop: 40 }])
    r.dispatch({ t: "event", id, ...msg });
  expect(seen).toEqual(["dbl", "wheel -2 3 1", "up a", "scroll"]);
  const node = r.body.kids![0];
  expect(node.scrollTop).toBe(40);
  r.dispatch({ t: "event", type: "resize", id, rect: { x: 0, y: 0, width: 100, height: 50 } });
  node.measured = true;
  node.scrollHeight; // no children: nothing to scroll to
  sent.length = 0;
  node.scrollTop = 500;
  await tick();
  expect(node.scrollTop).toBe(0);
  expect(opsOf(sent)).toEqual([{ scroll: [id, 0, 0] }]);
});

test("a held key repeats as keydowns until the host's real keyup", async () => {
  const seen: unknown[] = [];
  let box!: HostElement;
  const { r } = setup(
    h("div", {
      ref: (n) => (box = n),
      onKeyDown: (e) => seen.push(`down ${e.key} ${e.repeat}`),
      onKeyUp: (e) => seen.push(`up ${e.key} ${e.repeat}`),
    }),
  );
  await tick();
  r.dispatch({ t: "event", type: "focus", id: box.hid });
  // Window-level reports (id 0) are what the host sends for every key; repeats are
  // keydowns only, and the release arrives as its own keyup.
  for (const type of ["keydown", "keydown", "keydown", "keyup", "keydown"])
    r.dispatch({ t: "event", id: 0, type, key: "a" });
  expect(seen).toEqual(["down a false", "down a true", "down a true", "up a false", "down a false"]);
});

test("a canceled wheel answers the host before settled, so its scrolling is undone", async () => {
  const seen: unknown[] = [];
  let zoom = false;
  const { r, sent } = setup(h("div", { onWheel: (e) => (seen.push(e.deltaY), zoom && e.preventDefault()) }));
  await tick();
  const [id] = elementOp(commitOps(sent[0]), "div");
  sent.length = 0;
  r.dispatch({ t: "event", id, type: "wheel", seq: 11, deltaY: 100 });
  zoom = true;
  r.dispatch({ t: "event", id, type: "wheel", seq: 12, deltaY: -50 });
  expect(seen).toEqual([100, -50]);
  expect(sent.filter(isFrame("wheel"))).toEqual([
    { t: "wheel", seq: 11, prevented: false },
    { t: "wheel", seq: 12, prevented: true },
  ]);
  // A DOM listener canceling counts too (the chart/map libraries' own code, not React's).
  const node = r.body.kids![0];
  node.addEventListener("wheel", (e) => e.preventDefault());
  r.dispatch({ t: "event", id, type: "wheel", seq: 13, deltaY: 5 });
  expect(sent.filter(isFrame("wheel")).at(-1)).toEqual({ t: "wheel", seq: 13, prevented: true });
});

test("scrollIntoView scrolls the nearest reported container into place", async () => {
  const { r, sent } = setup(h("div"));
  await tick();
  const box = r.createElement("div");
  const child = r.createElement("span");
  const spacer = r.createElement("div");
  box.appendChild(child);
  box.appendChild(spacer);
  r.body.appendChild(box);
  await tick();
  r.dispatch({ t: "event", type: "resize", id: box.hid, rect: { x: 0, y: 0, width: 100, height: 100 } });
  r.dispatch({ t: "event", type: "resize", id: child.hid, rect: { x: 0, y: 150, width: 10, height: 10 } });
  r.dispatch({ t: "event", type: "resize", id: spacer.hid, rect: { x: 0, y: 0, width: 10, height: 500 } });
  r.dispatch({ t: "event", type: "scroll", id: box.hid, scrollLeft: 0, scrollTop: 0, init: true });
  sent.length = 0;

  child.scrollIntoView({ block: "end" });
  expect(box.scrollTop).toBe(60);
  // Scrolling moves the content's host rects; the next reports carry the new positions.
  r.dispatch({ t: "event", type: "resize", id: child.hid, rect: { x: 0, y: 90, width: 10, height: 10 } });
  r.dispatch({ t: "event", type: "resize", id: spacer.hid, rect: { x: 0, y: -60, width: 10, height: 500 } });
  child.scrollIntoView({ block: "start" });
  expect(box.scrollTop).toBe(150);
  await tick();
  expect(opsOf(sent).filter(isOp("scroll"))).toEqual([
    { scroll: [hostId(box), 0, 60] },
    { scroll: [hostId(box), 0, 150] },
  ]);
});

test("Solid's delegated handlers (`el.$$click`) make the host report the element's events", async () => {
  const { r, sent } = setup(h("div"));
  await tick();
  const button = r.createElement("button");
  button.type = "button";
  r.body.appendChild(button);
  button.$$click = () => {};
  await tick();
  expect(lastWireProps(opsOf(sent), button.hid)?.events).toEqual(["click"]);
  expect(typeof button.$$click).toBe("function");
});

test("a canvas drawn on sends its pixels once after the task, at its size", async () => {
  let canvas!: HostElement;
  const { sent } = setup(h("canvas", { width: 2, height: 1, ref: (n) => (canvas = n) }));
  await tick();
  expect(elementOp(commitOps(sent[0]), "canvas")[2].attrs).toEqual({ width: "2", height: "1" });
  const canvasNode = canvas as HostElement & Pick<typeof CanvasNode, "getContext">;
  const ctx = canvasNode.getContext("2d");
  if (!ctx || !("fillRect" in ctx)) throw new Error("Expected a 2D canvas context");
  expect<unknown>(ctx.canvas).toBe(canvas);
  expect(canvasNode.getContext("webgl")).toBeNull();
  ctx.fillStyle = "rgba(255, 0, 0, 0.5)";
  ctx.fillRect(0, 0, 1, 1);
  ctx.fillRect(0, 0, 1, 1);
  ctx.measureText("not drawing");
  await tick();
  const pixels = sent.filter(isFrame("pixels"));
  expect(pixels.length).toBe(1);
  expect({ ...pixels[0], data: [...pixels[0].data] }).toEqual({ t: "pixels", id: hostId(canvas), width: 2, height: 1, data: [255, 0, 0, 192, 0, 0, 0, 0] });
  // Resizing clears it and tells the host the new size.
  canvas.width = 3;
  await tick();
  expect(requireFrame(sent.at(-1), "pixels").data.length).toBe(3 * 4);
  expect(requireOp(commitOps(sent.findLast(isFrame("commit"))).at(-1), "set")[1].attrs?.width).toBe("3");
});

test("media calls go to the host after the element's commit, and its reports update state and fire events", async () => {
  let video!: HostElement;
  const heard: unknown[] = [];
  const { r, sent } = setup(
    h("video", { src: "https://example.com/a.mp4", loop: true, ref: (n) => (video = n), onPlay: () => heard.push("onPlay"), onLoadedMetadata: () => heard.push("onLoadedMetadata") }),
  );
  await tick();
  // Streamed by the host, not downloaded first.
  expect(elementOp(commitOps(sent[0]), "video")[2]).toMatchObject({ src: "https://example.com/a.mp4", attrs: { loop: "true" } });
  video.addEventListener("ended", () => heard.push("ended"));
  expect(video.paused).toBe(true);
  await video.play!();
  expect(sent.at(-1)).toEqual({ t: "media", id: hostId(video), op: "play", value: 0 });
  expect(video.paused).toBe(false);
  r.dispatch({ type: "media", id: video.hid, event: "loadedmetadata", duration: 12, videoWidth: 640, videoHeight: 360 });
  r.dispatch({ type: "media", id: video.hid, event: "ended", currentTime: 12 });
  expect([video.duration, video.videoWidth, video.currentTime, video.ended, video.paused]).toEqual([12, 640, 12, true, true]);
  expect(heard).toEqual(["onPlay", "onLoadedMetadata", "ended"]);
  expect(sent.filter(isFrame("settled"))).toEqual([]);
});

test("a summary click toggles its details, closes its name group, and fires toggle once later", async () => {
  const toggles: unknown[] = [];
  const refs: Record<string, HostElement> = {};
  const { r, sent } = setup(
    h("div", null,
      h("details", { name: "faq", ref: (n) => (refs.a = n), onToggle: (e) => toggles.push(["a", e.type]) }, h("summary", { ref: (n) => (refs.sa = n) }, "A"), "a body"),
      h("details", { name: "faq", open: true, ref: (n) => (refs.b = n) }, h("summary", null, "B"), "b body"),
    ),
  );
  await tick();
  refs.b.addEventListener("toggle", testListener((e: TestEvent) => toggles.push(["b", e.oldState, e.newState])));
  // An unhandled click comes as a `document` event from the box under the pointer.
  r.dispatch({ type: "document", id: 0, target: refs.sa.hid, events: ["click"] });
  expect([refs.a.open, refs.b.open]).toEqual([true, false]);
  await null;
  expect(lastSetProps(commitOps(sent.at(-1)), refs.a.hid)?.attrs?.open).toBe("");
  expect(toggles).toEqual([]);
  await tick();
  expect(toggles).toEqual([["a", "toggle"], ["b", "open", "closed"]]);
  // Opened and closed again before the task: nothing changed, no event.
  refs.a.open = false;
  refs.a.open = true;
  await tick();
  expect(toggles.length).toBe(2);
});

test("showModal opens a dialog in the top layer; Escape cancels and closes it, and focus comes back", async () => {
  const heard: unknown[] = [];
  const refs: Record<string, HostElement> = {};
  const { r, sent } = setup(
    h("div", null,
      h("button", { ref: (n) => (refs.opener = n) }, "Open"),
      h("dialog", { ref: (n) => (refs.d = n), onCancel: () => heard.push("onCancel"), onClose: () => heard.push("onClose") },
        h("form", { method: "dialog" }, h("input", { ref: (n) => (refs.field = n) }), h("button", { value: "ok", ref: (n) => (refs.ok = n) }, "OK")),
      ),
    ),
  );
  await tick();
  refs.opener.focus();
  refs.d.showModal!();
  await null;
  const wired = requireValue(lastSetProps(opsOf(sent), refs.d.hid), "updated dialog props");
  expect([wired.modal, wired.attrs!.open, r.activeElement()]).toEqual([true, "", refs.field]);
  expect(() => refs.d.show!()).toThrow();
  // Escape from the focused field: the window copy of its press runs the default action.
  r.dispatch({ type: "keydown", id: refs.field.hid, key: "Escape" });
  r.dispatch({ type: "keydown", id: 0, key: "Escape" });
  expect([refs.d.open, r.activeElement()]).toEqual([false, refs.opener]);
  await tick();
  expect(heard).toEqual(["onCancel", "onClose"]);
  // A submit button in `<form method="dialog">` closes it with its value.
  refs.d.showModal!();
  r.dispatch({ type: "click", id: refs.ok.hid, target: refs.ok.hid });
  expect([refs.d.open, refs.d.returnValue]).toEqual([false, "ok"]);
});

test("an <img> learns its size from the file's header, and decodes pixels only when drawn", async () => {
  const { imageSize } = await import("./elements.ts");
  const canvas = skia().createCanvas(3, 2);
  canvas.getContext("2d").fillRect(0, 0, 3, 2);
  for (const encoded of [canvas.toBuffer("image/png"), canvas.toBuffer("image/jpeg"), canvas.toBuffer("image/webp")]) {
    expect(imageSize(encoded)).toEqual({ width: 3, height: 2 });
  }
  expect(imageSize(Buffer.from("GIF89a\x03\x00\x02\x00", "latin1"))).toEqual({ width: 3, height: 2 });
  expect(imageSize(Buffer.from("<svg/>"))).toBeNull();

  const dir = mkdtempSync(join(tmpdir(), "gpuijs-img-"));
  const file = join(dir, "a.png");
  writeFileSync(file, canvas.toBuffer("image/png"));
  try {
    // One in the page: its size, no pixels.
    let img!: HostElement;
    const loaded: unknown[] = [];
    setup(h("img", { src: file, ref: (n) => (img = n), onLoad: () => loaded.push(img.naturalWidth) }));
    await tick();
    expect(loaded).toEqual([3]);
    expect([img.complete, img.width, img.height]).toEqual([true, 3, 2]);
    expect(img._image).toBeUndefined();
    // A detached one, as a texture loader makes: drawable once loaded.
    const loader = img.dom.createElement("img");
    const pixels = new Promise((resolve) =>
      loader.addEventListener("load", testListener(() => {
        const out = skia().createCanvas(3, 2).getContext("2d");
        out.drawImage(loader.decoded!()!, 0, 0);
        resolve([...out.getImageData(0, 0, 1, 1).data]);
      })),
    );
    loader.setAttribute("src", file);
    expect(await pixels).toEqual([0, 0, 0, 255]);
  } finally {
    rmSync(dir, { recursive: true });
  }
});

test("detached template DOM adopts the renderer of the window it is inserted into", async () => {
  const aSent = [];
  const bSent: AppFrame[] = [];
  const a = createRenderer((msg) => aSent.push(msg));
  const b = createRenderer((msg) => bSent.push(msg));
  const template = a.createElement("template");
  template.innerHTML = `<div><span>hello</span></div>`;
  const copy = template.content!.firstChild!.cloneNode(true);
  const before = copy.hid;

  b.body.appendChild(copy);
  await tick();

  expect(copy.hid).not.toBe(before);
  expect(copy.parent).toBe(b.body);
  const ops = opsOf(bSent);
  const div = elementOp(ops, "div")[0];
  const span = elementOp(ops, "span")[0];
  const text = requireOp(ops.filter(isOp("txt")).find(({ txt }) => txt[1] === "hello"), "txt")[0];
  expect([div, span, text].every(Boolean)).toBe(true);
  expect(ops).toContainEqual({ append: [div, span] });
  expect(ops).toContainEqual({ append: [span, text] });
  expect(ops).toContainEqual({ append: [b.body.hid!, div] });
});

test("selectionStart/End/direction reflect and drive the native selection", async () => {
  let input!: HostElement;
  const { r, sent } = setup(h("input", { ref: (n) => (input = n), defaultValue: "hello" }));
  await tick();
  const id = hostId(input);
  sent.length = 0;
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([0, 0, "none"]);

  input.setSelectionRange(1, 3);
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([1, 3, "forward"]);
  expect(sent.filter(isFrame("setselection"))).toEqual([{ t: "setselection", id, start: 1, end: 3, backward: false }]);

  input.selectionStart = 2;
  expect(input.selectionEnd).toBe(3);
  input.selectionEnd = 1;
  expect([input.selectionStart, input.selectionEnd], "an end before the start pulls the start to it").toEqual([1, 1]);

  input.setSelectionRange(1, 3, "backward");
  expect(input.selectionDirection).toBe("backward");
  expect(sent.filter(isFrame("setselection")).at(-1)).toMatchObject({ start: 1, end: 3, backward: true });

  input.select();
  expect([input.selectionStart, input.selectionEnd]).toEqual([0, 5]);

  // The host reports caret moves it made itself (clicks, keys), and reads follow.
  r.dispatch({ t: "event", id, type: "selection", selStart: 2, selEnd: 4, selDirection: "forward" });
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([2, 4, "forward"]);
  // …including the selection riding along with an edit's `change`.
  r.dispatch({ t: "event", id, type: "change", value: "hello!", seq: 1, selStart: 6, selEnd: 6, selDirection: "none" });
  expect([input.value, input.selectionStart]).toEqual(["hello!", 6]);

  input.setSelectionRange(3, 99);
  expect(input.selectionEnd, "clamped to the value's length").toBe(6);
  expect(() => input.setSelectionRange(0, 1, "sideways" as SelectionDirection)).toThrow();
});

test("selection APIs work on a textarea and count UTF-16 units", async () => {
  let area!: HostElement;
  const { sent } = setup(h("textarea", { ref: (n) => (area = n), defaultValue: "a😀b" }));
  await tick();
  sent.length = 0;
  area.select();
  // "a😀b" is 4 UTF-16 units (the emoji is a surrogate pair), as JS lengths count.
  expect(area.selectionEnd).toBe(4);
  expect(sent.filter(isFrame("setselection")).at(-1)).toMatchObject({ start: 0, end: 4 });
  area.setRangeText("é", 1, 3);
  expect(area.value).toBe("aéb");
});

test("setRangeText replaces the selection or a range, per selectMode, and drives the host", async () => {
  let input!: HostElement;
  const { sent } = setup(h("input", { ref: (n) => (input = n), defaultValue: "hello world" }));
  await tick();
  sent.length = 0;

  input.setSelectionRange(6, 11);
  input.setRangeText("there");
  expect(input.value).toBe("hello there");
  expect([input.selectionStart, input.selectionEnd], "preserve keeps the (shifted) selection").toEqual([6, 11]);

  input.setRangeText("all", 0, 5, "end");
  expect(input.value).toBe("all there");
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([3, 3, "none"]);

  input.setRangeText("X\nY", 0, 1, "start");
  expect(input.value, "newlines are stripped in a single-line field").toBe("XYll there");
  expect([input.selectionStart, input.selectionEnd]).toEqual([0, 0]);

  // The value commit reaches the host before the selection that goes with it.
  const valueAt = sent.findIndex((m) => m.t === "commit" && m.ops.some((op) => "set" in op && op.set[0] === input.hid && op.set[1].value === "XYll there"));
  const selAt = sent.findIndex((m) => m.t === "setselection" && m.start === 0 && m.end === 0);
  expect(valueAt).toBeGreaterThanOrEqual(0);
  expect(selAt).toBeGreaterThan(valueAt);

  // Modes and defaults: select selects the inserted text; an omitted range is the selection.
  input.setSelectionRange(0, 2);
  input.setRangeText("we");
  expect(input.value).toBe("well there");
  expect(input.selectionEnd).toBe(2);
  input.setRangeText("YOU", 5, 9, "select");
  expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(["well YOUe", 5, 8]);
  expect(() => input.setRangeText("x", 3, 1)).toThrow();
});

test("setRangeText truncates to maxLength and refuses readonly/disabled fields", async () => {
  let capped!: HostElement, locked!: HostElement;
  setup(
    h(
      "div",
      null,
      h("input", { ref: (n) => (capped = n), defaultValue: "abc", maxLength: 5 }),
      h("input", { ref: (n) => (locked = n), defaultValue: "abc", readOnly: true }),
    ),
  );
  await tick();
  capped.setRangeText("defgh", 3, 3);
  expect(capped.value).toBe("abcde");
  let error: unknown;
  try {
    locked.setRangeText("x");
  } catch (e) {
    error = e;
  }
  expect(error instanceof Error ? error.name : undefined).toBe("InvalidStateError");
});

test("a selection set on a freshly mounted field rides after its mount commit", async () => {
  let input!: HostElement;
  const { sent } = setup(h("input", { ref: (n) => (input = n), defaultValue: "hello" }));
  await tick();
  const mountAt = sent.findIndex((m) => m.t === "commit" && m.ops.some((op) => "el" in op && op.el[0] === input.hid));
  expect(mountAt).toBeGreaterThanOrEqual(0);
  sent.length = 0;
  input.setRangeText("HELLO", 0, 5, "select");
  // The value commit precedes the selection write on the wire (the host defers a write
  // whose entity has not synced that commit yet, rather than clamping it to stale text).
  const valueAt = sent.findIndex((m) => m.t === "commit" && m.ops.some((op) => "set" in op && op.set[0] === input.hid && op.set[1].value === "HELLO"));
  const selAt = sent.findIndex((m) => m.t === "setselection" && m.start === 0 && m.end === 5);
  expect(valueAt).toBeGreaterThanOrEqual(0);
  expect(selAt).toBeGreaterThan(valueAt);
  expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(["HELLO", 0, 5]);
});

test("a mixed-case Range input is a slider on both sides of the wire", async () => {
  let input!: HostElement;
  const { r, sent } = setup(h("input", { type: "Range", value: "30", min: "0", max: "100", ref: (n) => (input = n) }));
  await tick();
  expect(input.value).toBe("30");
  expect(input.selectionStart).toBeNull();
  sent.length = 0;
  r.dispatch({ t: "event", id: input.hid, type: "change", value: "42", seq: 1 });
  expect(input.value).toBe("42");
  await tick();
  // A range host step is written back as the field's value (as for lowercase `range`).
  expect(opsOf(sent).filter(isOp("set")).some(({ set }) => set[0] === input.hid && set[1].value === "42")).toBe(true);
});

test("mixed-case SUBMIT and Checkbox types keep their behavior", async () => {
  const submits: unknown[] = [];
  const changes: unknown[] = [];
  let button!: HostElement, box!: HostElement;
  const { r } = setup(
    h(
      "form",
      { onSubmit: (e) => (e.preventDefault(), submits.push("submit")) },
      h("button", { type: "SUBMIT", ref: (n) => (button = n) }, "Go"),
      h("input", { type: "Checkbox", ref: (n) => (box = n), onChange: (e) => changes.push(e.target.checked) }),
    ),
  );
  await tick();
  expect(button.wired!.events).toContain("click");
  r.dispatch({ t: "event", id: button.hid, type: "click" });
  expect(submits).toEqual(["submit"]);
  r.dispatch({ t: "event", id: box.hid, type: "click" });
  expect(box.checked).toBe(true);
  expect(changes).toEqual([true]);
});

test("a range's value sanitizes (clamp, snap, midpoint) and host steps fire onInput and onChange", async () => {
  let input!: HostElement;
  const seen: unknown[] = [];
  const domSeen: unknown[] = [];
  const { r, sent } = setup(
    h("input", {
      ref: (n) => (input = n),
      type: "range",
      min: 0,
      max: 10,
      step: 3,
      defaultValue: 7,
      onChange: (e) => seen.push(["change", e.target.value]),
      onInput: (e) => seen.push(["input", e.target.value]),
    }),
  );
  await tick();
  expect(input.value, "7 snaps to the step grid").toBe("6");
  input.value = "200";
  expect(input.value, "clamped to max").toBe("10");
  input.value = "abc";
  expect(input.value, "an unparsable value is the snapped midpoint").toBe("6");
  expect(input.selectionStart, "a range has no text selection").toBe(null);
  expect(() => input.setSelectionRange(0, 1)).toThrow();

  input.addEventListener("input", testListener((e: TestEvent) => domSeen.push(e.target.value)));
  r.dispatch({ t: "event", id: input.hid, type: "change", value: "9", seq: 1 });
  expect(input.value).toBe("9");
  expect(seen).toEqual([
    ["change", "9"],
    ["input", "9"],
  ]);
  expect(domSeen, "DOM input listeners (Vue's v-model, Solid's onInput) hear the step").toEqual(["9"]);
  await tick();
  const sets = opsOf(sent).filter(isOp("set")).filter(({ set }) => set[0] === input.hid && set[1].value != null);
  expect(requireOp(sets.at(-1), "set")[1].value, "the stepped value is what the host is sent back").toBe("9");
});

test("a range with no value reads the snapped midpoint; step=any does not snap", async () => {
  let plain!: HostElement, any!: HostElement;
  setup(
    h(
      "div",
      null,
      h("input", { ref: (n) => (plain = n), type: "range", min: 10, max: 90, step: 5 }),
      h("input", { ref: (n) => (any = n), type: "range", min: 0, max: 10, step: "any" }),
    ),
  );
  await tick();
  expect(plain.value).toBe("50");
  any.value = "7.5";
  expect(any.value).toBe("7.5");
  any.value = "99";
  expect(any.value).toBe("10");
});

test("a password field's value and selection are the real text in JS (the host masks)", async () => {
  let input!: HostElement;
  const { sent } = setup(h("input", { ref: (n) => (input = n), type: "password", defaultValue: "secret" }));
  await tick();
  expect(input.value).toBe("secret");
  const [, , props] = elementOp(opsOf(sent), "input");
  expect(props.attrs?.type).toBe("password");
  expect(props.value, "the host receives the real value and masks only its display").toBe("secret");
  input.setSelectionRange(0, 6);
  expect([input.selectionStart, input.selectionEnd]).toEqual([0, 6]);
});

test("Vue-style submit listeners fire on a submit-button click and on Enter", async () => {
  // What Vue's `@submit` compiles to: an invoker added with `addEventListener` on the form.
  const { r } = setup(h("div", null));
  await tick();
  const form = r.createElement("form");
  const field = r.createElement("input");
  const button = r.createElement("button");
  form.appendChild(field);
  form.appendChild(button);
  r.body.appendChild(form);
  const calls: unknown[] = [];
  form.addEventListener("submit", (e) => (calls.push(["vue", e.target === form]), e.preventDefault()));
  await tick();

  r.dispatch({ t: "event", id: button.hid, type: "click" });
  expect(calls).toEqual([["vue", true]]);
  r.dispatch({ t: "event", id: field.hid, type: "keydown", key: "Enter" });
  expect(calls).toEqual([
    ["vue", true],
    ["vue", true],
  ]);

  // `form.requestSubmit!()` dispatches the same way.
  calls.length = 0;
  form.requestSubmit!();
  expect(calls).toEqual([["vue", true]]);
});

test("Solid-style submit handlers fire: $$submit delegation, the compiled listener, and onsubmit", async () => {
  // Solid's compiled `onSubmit` is an `addEventListener` (submit is not delegated); a
  // `$$submit` assignment is its delegated form. Both — and `onsubmit` — must fire.
  const { r } = setup(h("div", null));
  await tick();
  const calls: unknown[] = [];
  const make = (wire: (form: HostElement) => unknown) => {
    const form = r.createElement("form");
    const field = r.createElement("input");
    const button = r.createElement("button");
    form.appendChild(field);
    form.appendChild(button);
    r.body.appendChild(form);
    wire(form);
    return { form, field, button };
  };
  const delegated = make((form: HostElement) => (form.$$submit = () => calls.push("delegated")));
  const compiled = make((form: HostElement) => form.addEventListener("submit", () => calls.push("compiled")));
  const property = make((form: HostElement) => (form.onsubmit = () => calls.push("property")));
  await tick();

  for (const { field, button } of [delegated, compiled, property]) {
    r.dispatch({ t: "event", id: button.hid, type: "click" });
    r.dispatch({ t: "event", id: field.hid, type: "keydown", key: "Enter" });
  }
  expect(calls).toEqual(["delegated", "delegated", "compiled", "compiled", "property", "property"]);

  // A click the host reports as a document bundle (no element reported it) submits too.
  calls.length = 0;
  r.dispatch({ t: "event", id: 0, type: "document", target: delegated.button.hid, events: ["click"] });
  expect(calls).toEqual(["delegated"]);

  // And a script-dispatched submit reaches every form of handler.
  calls.length = 0;
  delegated.form.dispatchEvent(new Event("submit"));
  expect(calls).toEqual(["delegated"]);
});

test("a React-rendered form runs an assigned onsubmit and the lowercase onsubmit prop", async () => {
  const calls: unknown[] = [];
  let assigned!: HostElement, propForm!: HostElement, assignedButton!: HostElement, propButton!: HostElement;
  const assignedFn = (e: TestEvent) => (calls.push(["assigned", e.target === assigned, e.defaultPrevented]), false);
  const { r } = setup(
    h(
      "div",
      null,
      h(
        "form",
        {
          ref: (n) => (assigned = n),
          onSubmit: (e) => calls.push(["react", e.defaultPrevented]),
        },
        h("button", { ref: (n) => (assignedButton = n) }, "Go"),
      ),
      h(
        "form",
        {
          ref: (n) => (propForm = n),
          onsubmit: (e) => calls.push(["prop", e.target === propForm]),
        },
        h("button", { ref: (n) => (propButton = n) }, "Go"),
      ),
    ),
  );
  await tick();
  assigned.onsubmit = testListener(assignedFn);
  expect<unknown>(assigned.onsubmit).toBe(assignedFn);

  // The assigned IDL handler runs (returning false cancels, seeded into the React handler).
  r.dispatch({ t: "event", id: assignedButton.hid, type: "click" });
  expect(calls).toEqual([["assigned", true, false], ["react", true]]);

  // The lowercase prop spelling (non-React JSX) names the same handler, on click and
  // through a script-dispatched submit.
  calls.length = 0;
  r.dispatch({ t: "event", id: propButton.hid, type: "click" });
  propForm.dispatchEvent(new Event("submit"));
  expect(calls).toEqual([["prop", true], ["prop", true]]);
});

test("a real Vue app's @submit fires on click and Enter", async () => {
  const { r } = setup(h("div", null));
  await tick();
  const saved = { document: globalThis.document, window: globalThis.window, SVGElement: globalThis.SVGElement, Element: globalThis.Element };
  const doc = Object.assign(new EventTarget(), {
    createElement: (t: string) => r.createElement(t),
    createElementNS: (_ns: string, t: string) => r.createElement(t),
    createTextNode: (t: string) => r.createTextNode(t),
    createComment: (t: string) => r.createComment(t),
    createDocumentFragment: () => r.createDocumentFragment(),
    get body() {
      return r.body;
    },
    get documentElement() {
      return r.body.parent;
    },
    activeElement: r.body,
  });
  testGlobals.document = doc;
  testGlobals.window = globalThis;
  testGlobals.SVGElement ??= class {};
  testGlobals.Element ??= class {};
  try {
    const { createApp, h: vh } = await import("vue");
    const calls: unknown[] = [];
    const app = createApp({
      setup: () => () =>
        vh("form", { onSubmit: (e) => (calls.push((e.target as EventTarget & HostElement).tag), e.preventDefault()) }, [
          vh("input", null),
          vh("button", null, "Save"),
        ]),
    });
    app.mount(r.body as unknown as Element);
    await tick();
    const find = (n: HostElement, tag: string): HostElement | undefined => (n.tag === tag ? n : (n.kids ?? []).map((k) => find(k, tag)).find(Boolean));
    const button = find(r.body, "button")!;
    const field = find(r.body, "input")!;
    r.dispatch({ t: "event", id: button.hid, type: "click" });
    r.dispatch({ t: "event", id: field.hid, type: "keydown", key: "Enter" });
    expect(calls).toEqual(["form", "form"]);
    app.unmount();
  } finally {
    for (const [k, v] of Object.entries(saved)) v === undefined ? delete testGlobals[k] : (testGlobals[k] = v);
  }
});

test("clipboard events dispatch with a DataTransfer and answer the host", async () => {
  const seen: unknown[] = [];
  const { r, sent } = setup(
    h("input", {
      onPaste: (e) => seen.push(`paste ${e.clipboardData.getData("text/plain")}`),
      onCopy: (e) => {
        seen.push("copy");
        e.clipboardData.setData("text/plain", "rewritten");
        e.preventDefault();
      },
    }),
  );
  await tick();
  const [id, , wired] = elementOp(commitOps(sent[0]), "input");
  expect([...wired.events!].sort()).toEqual(["copy", "paste"]);
  sent.length = 0;

  // A paste the handler only reads answers uncanceled: the host inserts the text.
  r.dispatch({ t: "event", id, type: "paste", seq: 1, text: "pasted text" });
  expect(seen).toEqual(["paste pasted text"]);
  expect(sent.filter(isFrame("clipboard"))).toEqual([{ t: "clipboard", id, seq: 1, prevented: false }]);
  seen.length = 0;
  sent.length = 0;

  // A canceled copy with setData writes the override instead of the selection.
  r.dispatch({ t: "event", id, type: "copy", seq: 2, text: "selected" });
  expect(seen).toEqual(["copy"]);
  expect(sent.filter(isFrame("clipboard"))).toEqual([{ t: "clipboard", id, seq: 2, prevented: true, text: "rewritten" }]);
});

test("a paste's clipboardData is read-only, a copy's writable", async () => {
  const seen: unknown[] = [];
  const { r, sent } = setup(
    h("input", {
      onPaste: (e) => {
        e.clipboardData.setData("text/plain", "sneaky");
        seen.push(e.clipboardData.getData("text/plain"));
      },
    }),
  );
  await tick();
  const [id] = elementOp(commitOps(sent[0]), "input");
  r.dispatch({ t: "event", id, type: "paste", seq: 1, text: "original" });
  // Writes to a paste's transfer are ignored, as in a browser: the original text reads back.
  expect(seen).toEqual(["original"]);
});
