import { expect, test } from "bun:test";
import { coalesce } from "./transport.js";

test("queued moves keep their last, wheel steps add up, and nothing is reordered", () => {
  const ev = (type, extra) => ({ t: "event", id: 1, type, ...extra });
  const moves = { events: ["pointermove", "mousemove"] };
  const out = coalesce([
    ev("mousemove", { clientX: 1 }),
    ev("mousemove", { clientX: 2 }),
    ev("wheel", { deltaX: 0, deltaY: 10, deltaMode: 0 }),
    ev("benchSettle", { req: 1 }),
    ev("wheel", { deltaX: 1, deltaY: 15, deltaMode: 0 }),
    ev("mousedown"),
    ev("document", { ...moves, clientX: 3 }),
    ev("document", { ...moves, clientX: 4 }),
    ev("document", { events: ["pointerup", "mouseup"] }),
    ev("document", { events: ["pointerup", "mouseup"] }),
    ev("mousemove", { clientX: 5 }),
    { ...ev("mousemove", { clientX: 6 }), id: 2 },
  ]);
  expect(out.map((m) => [m.type, m.id, m.clientX ?? m.deltaY ?? m.events?.[0]])).toEqual([
    ["mousemove", 1, 2],
    ["wheel", 1, 25],
    ["mousedown", 1, undefined],
    ["document", 1, 4],
    ["document", 1, "pointerup"],
    ["document", 1, "pointerup"],
    ["mousemove", 1, 5],
    ["mousemove", 2, 6],
    ["benchSettle", 1, undefined],
  ]);
  expect(out[1].deltaX).toBe(1);
  // The scroll offsets and frames the host reports between them don't keep wheel steps apart.
  const scrolled = coalesce([
    ev("wheel", { deltaX: 0, deltaY: 10, deltaMode: 0 }),
    ev("scroll", { scrollTop: 10 }),
    ev("frame"),
    ev("wheel", { deltaX: 0, deltaY: -4, deltaMode: 0 }),
  ]);
  expect(scrolled.map((m) => [m.type, m.deltaY])).toEqual([["scroll", undefined], ["frame", undefined], ["wheel", 6]]);
});
