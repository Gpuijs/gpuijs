import { expect, test } from "bun:test";
import { createHead } from "./head.ts";

type StylesFrame = Parameters<Parameters<typeof createHead>[0]>[0];
type Style = ReturnType<ReturnType<typeof createHead>["createStyle"]>;

const globals = globalThis as typeof globalThis & { _goober?: Style };
const tick = () => new Promise((r) => setTimeout(r, 0));

test("<style>s in head reach the host as one update per task, until removed", async () => {
  const sent: StylesFrame[] = [];
  const { head, createStyle } = createHead((msg) => sent.push(msg));

  // react-resizable-panels: append, then swap a single rule per cursor change.
  const cursor = createStyle();
  expect(cursor.sheet).toBeNull();
  head.appendChild(cursor);
  const i = cursor.sheet!.insertRule("*{cursor: ew-resize !important;}");
  // react-style-singleton / sonner: a text node appended to the element.
  const lib = createStyle();
  lib.appendChild({ data: ".a{color:red}" });
  head.appendChild(lib);
  await tick();
  expect(sent).toEqual([{ t: "styles", sheets: ["\n*{cursor: ew-resize !important;}", ".a{color:red}"] }]);

  cursor.sheet!.removeRule(i);
  cursor.sheet!.insertRule("*{cursor: w-resize !important;}");
  await tick();
  expect(sent.at(-1)?.sheets[0]).toBe("\n*{cursor: w-resize !important;}");

  head.removeChild(cursor);
  lib.remove();
  await tick();
  expect(sent.at(-1)).toEqual({ t: "styles", sheets: [] });
  expect(sent).toHaveLength(3);
});

test("goober: its sheet is found again by id and written through its text node", async () => {
  const sent: StylesFrame[] = [];
  const { head, createStyle } = createHead((msg) => sent.push(msg));
  const sheet = () => (globals._goober || Object.assign(head.appendChild(createStyle()), { innerHTML: " ", id: "_goober" })).firstChild;
  sheet().data = String(sheet().data) + ".a{}";
  sheet().data = String(sheet().data) + ".b{}";
  await tick();
  expect(head.children).toHaveLength(1);
  expect(sent.at(-1)?.sheets).toEqual([" .a{}.b{}"]);
  delete globals._goober;
});

test("a prepended <style> goes first (ApexCharts' defaults, under the app's sheets)", async () => {
  const sent: StylesFrame[] = [];
  const { head, createStyle } = createHead((msg) => sent.push(msg));
  const app = createStyle();
  app.textContent = ".a{}";
  head.appendChild(app);
  const lib = createStyle();
  lib.textContent = ".b{}";
  head.prepend(lib);
  await tick();
  expect(sent.at(-1)?.sheets).toEqual([".b{}", ".a{}"]);
  expect(head.children).toEqual([lib, app]);
});

test("an adopted <style> leaves its old head and later edits reach its new one", async () => {
  const firstSent: StylesFrame[] = [];
  const secondSent: StylesFrame[] = [];
  const first = createHead((msg) => firstSent.push(msg));
  const second = createHead((msg) => secondSent.push(msg));
  const style = first.createStyle();

  first.head.appendChild(style);
  second.head.appendChild(style);
  await tick();
  expect(first.head.contains(style)).toBe(false);
  expect(second.head.contains(style)).toBe(true);
  const firstCount = firstSent.length;

  style.sheet!.insertRule(".x{color:red}");
  await tick();
  expect(firstSent).toHaveLength(firstCount);
  expect(secondSent.at(-1)?.sheets).toEqual(["\n.x{color:red}"]);
});

test("flush sends queued style edits now, and the queued send then has nothing to add", async () => {
  const sent: StylesFrame[] = [];
  const { head, createStyle, flush } = createHead((msg) => sent.push(msg));
  const style = createStyle();
  head.appendChild(style);
  style.sheet!.insertRule(".menu{position:fixed}");
  flush();
  expect(sent).toEqual([{ t: "styles", sheets: [".menu{position:fixed}"].map((r) => "\n" + r) }]);
  await tick();
  expect(sent.length).toBe(1);
});
