import { expect, mock, test } from "bun:test";
import { createElement as h } from "react";

// A host that lays out a list's lines 20px apart, counting the forced layouts JS asks for.
let syncs = 0;
let lines = [];
let list;
mock.module("./transport.js", () => ({
  waitForHost() {
    syncs++;
    const rects = { [list.hid]: { ...box(0, 100, 60), overflow: ["auto", "auto"] } };
    lines.forEach((n, i) => (rects[n.hid] = box(0, 100 + i * 20, 20)));
    return { rects };
  },
}));
const box = (x, y, height) => ({ x, y, width: 300, height, padding: [0, 0, 0, 0], border: [0, 0, 0, 0], overflow: ["visible", "visible"], oof: false });
const { createRenderer } = await import("./renderer.js");
const tick = () => new Promise((r) => setTimeout(r, 0));

test("a box rebuilt with what it held at a forced layout before gets its boxes back without one, and one that keeps its size leaves the boxes around it", async () => {
  process.env.GPUIJS_SYNC = "stub";
  try {
    const r = createRenderer(() => {});
    r.render(h("div", { ref: (n) => (list = n) }));
    await tick();
    const draw = (texts) => {
      for (const n of [...list.children]) n.remove();
      lines = texts.map((t) => {
        const line = r.createElement("div");
        line.appendChild(r.createTextNode(t));
        list.appendChild(line);
        return line;
      });
    };
    draw(["a", "b", "c"]);
    expect(lines[1].offsetTop).toBe(20);
    expect(syncs).toBe(1);
    // CodeMirror redraws the same lines on every refresh.
    draw(["a", "b", "c"]);
    expect(lines[2].getBoundingClientRect().y).toBe(140);
    expect(syncs).toBe(1);
    // Other lines need the host.
    draw(["a", "b", "d"]);
    expect(lines[2].offsetTop).toBe(40);
    expect(syncs).toBe(2);
    // A scroll container that kept its size whatever it held keeps it: reading it lays out nothing.
    draw(["x", "y", "z"]);
    expect(list.clientWidth).toBe(300);
    expect(syncs).toBe(2);
    expect(lines[0].offsetTop).toBe(0);
    expect(syncs).toBe(3);
  } finally {
    delete process.env.GPUIJS_SYNC;
  }
});
