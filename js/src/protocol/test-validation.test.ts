import { expect, test } from "bun:test";
import {
  commitOps,
  elementOp,
  hostId,
  isFrame,
  lastSetProps,
  lastWireProps,
  opsOf,
  requestId,
  requireFrame,
  requireOp,
} from "../../test-validation.ts";
import type { AppFrame } from "./messages.ts";

test("frame validators narrow grouped tags and describe missing or mismatched frames", () => {
  const frames: AppFrame[] = [
    { t: "menu", items: [] },
    { t: "dockmenu", items: [] },
    { t: "clipboard", id: 1, seq: 2 },
    { t: "dialog", req: 0, kind: "open" },
  ];
  expect(frames.filter(isFrame("menu"))).toEqual([{ t: "menu", items: [] }]);
  expect(requireFrame(frames[1], "dockmenu").items).toEqual([]);
  expect(requestId(frames[3])).toBe(0);
  expect(() => requestId(frames[2])).toThrow('a "clipboard" frame without one');
  expect(() => commitOps(frames[0])).toThrow('Expected a "commit" frame, received "menu"');
  expect(() => commitOps(undefined)).toThrow("received no frame");
});

test("operation validators preserve order and distinguish missing operations from null payloads", () => {
  const frames: AppFrame[] = [
    { t: "commit", ops: [{ el: [1, "input", { value: "old" }] }] },
    { t: "settled" },
    { t: "commit", ops: [{ set: [1, { value: "new" }] }, { focus: null }] },
  ];
  const ops = opsOf(frames);
  expect(elementOp(ops, "input")).toEqual([1, "input", { value: "old" }]);
  expect(lastSetProps(ops, 1)).toEqual({ value: "new" });
  expect(lastWireProps(ops, 1)).toEqual({ value: "new" });
  expect(lastWireProps(commitOps(frames[0]), 1)).toEqual({ value: "old" });
  expect(requireOp(ops.at(-1), "focus")).toBeNull();
  expect(() => requireOp(ops[0], "set")).toThrow('Expected a "set" operation, received el');
  expect(() => elementOp(ops, "button")).toThrow("Expected an element creation for <button>");
  expect(() => hostId({})).toThrow("Expected a host node ID");
});
