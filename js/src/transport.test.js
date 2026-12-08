import { expect, test } from "bun:test";
import { frame } from "./transport.js";

test("frames carry their kind, body length and window id", () => {
  const bytes = frame({ t: "css", text: "body{}", window: 7 });
  expect(bytes[0]).toBe(0);
  expect(bytes.readUInt32LE(1)).toBe(bytes.length - 9);
  expect(bytes.readUInt32LE(5)).toBe(7);
  expect(JSON.parse(bytes.subarray(9).toString("utf8"))).toEqual({ t: "css", text: "body{}", window: 7 });
});

test("frames default to the first window", () => {
  const bytes = frame({ t: "sync" });
  expect(bytes.readUInt32LE(5)).toBe(1);
});

test("window zero marks application-level shell calls", () => {
  const bytes = frame({ t: "app", op: "quit", window: 0 });
  expect(bytes.readUInt32LE(5)).toBe(0);
});
