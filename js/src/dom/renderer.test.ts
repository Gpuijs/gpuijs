import { commitOps, elementOp, elementOps, hostId, isOp, lastSetProps, opsOf, requireOp, requireValue } from "../../test-validation.ts";
import type { AppFrame } from "../protocol/messages.ts";
import { waitForRender as tick, captureRender as setup, h } from "../../test-fixtures.ts";
import type { HostElement } from "./host-node.ts";
import { expect, test } from "bun:test";
import { startTransition, useState } from "react";
import { createRenderer } from "./renderer.ts";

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

test("svg elements carry their attributes in SVG spelling", async () => {
  const { sent } = setup(
    h("svg", { viewBox: "0 0 24 24", strokeWidth: 2, className: "size-4", fill: "none" }, h("path", { d: "M1 1L2 2", strokeLinecap: "round" })),
  );
  await tick();
  const ops = commitOps(sent[0]);
  expect(elementOp(ops, "svg")[2].attrs).toEqual({ viewBox: "0 0 24 24", "stroke-width": "2", fill: "none" });
  expect(elementOp(ops, "path")[2].attrs).toEqual({ d: "M1 1L2 2", "stroke-linecap": "round" });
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

test("focus transitions report DOM events and keep the last focus requested by a listener", () => {
  const sent: AppFrame[] = [];
  const r = createRenderer((frame) => sent.push(frame));
  const panel = r.createElement("section");
  const first = r.createElement("button");
  const second = r.createElement("button");
  r.body.append(panel);
  panel.append(first, second);

  const events: [string, unknown, boolean][] = [];
  first.addEventListener("focus", (event) => events.push([
    event.type, (event as FocusEvent).relatedTarget, first.matches(":focus-visible"),
  ]));
  first.addEventListener("blur", (event) => events.push([
    event.type, (event as FocusEvent).relatedTarget, first.matches(":focus"),
  ]));
  panel.addEventListener("focusin", (event) => events.push([
    event.type, event.target, panel.matches(":focus-within"),
  ]));

  first.focus({ preventScroll: true });
  r.dispatch({ type: "focus", id: first.hid });
  expect(events).toEqual([["focus", null, true], ["focusin", first, true]]);

  r.dispatch({ type: "focusmodality", id: 0, pointerFocus: true });
  expect(first.matches(":focus")).toBe(true);
  expect(first.matches(":focus-visible")).toBe(false);
  second.addEventListener("focus", () => first.focus({ preventScroll: true }), { once: true });
  second.focus({ preventScroll: true });
  expect(events.slice(2)).toEqual([["blur", second, false], ["focus", second, false], ["focusin", first, true]]);
  expect(panel.querySelector(":focus")).toBe(first);
  expect(opsOf(sent).filter(isOp("focus"))).toEqual([{ focus: hostId(first) }, { focus: hostId(first) }]);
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
