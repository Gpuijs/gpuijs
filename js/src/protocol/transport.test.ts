import { expect, test } from "bun:test";
import { frame } from "./transport.ts";

test("frames carry their kind, body length and window id", () => {
  const bytes = frame({ t: "css", text: "body{}", window: 7 });
  expect(bytes[0]).toBe(0);
  expect(new DataView(bytes.buffer, bytes.byteOffset).getUint32(1, true)).toBe(bytes.length - 9);
  expect(new DataView(bytes.buffer, bytes.byteOffset).getUint32(5, true)).toBe(7);
  expect(JSON.parse(new TextDecoder().decode(bytes.subarray(9)))).toEqual({ t: "css", text: "body{}", window: 7 });
});

test("frames default to the first window", () => {
  const bytes = frame({ t: "sync" });
  expect(new DataView(bytes.buffer, bytes.byteOffset).getUint32(5, true)).toBe(1);
});

test("window zero marks application-level shell calls", () => {
  const bytes = frame({ t: "app", op: "quit", window: 0 });
  expect(new DataView(bytes.buffer, bytes.byteOffset).getUint32(5, true)).toBe(0);
});

test("commit frames wrap the binary operations in the same nine-byte header", () => {
  const bytes = frame({ t: "commit", ops: [{ focus: null }], window: 3 });
  expect([...bytes]).toEqual([
    1, 6, 0, 0, 0, 3, 0, 0, 0,
    1, 0, 0, 0, 9, 0,
  ]);
});

test("pixel frames preserve canvas RGBA bytes from a clamped array view", () => {
  const data = new Uint8ClampedArray([99, 10, 20, 30, 255, 88]).subarray(1, 5);
  const bytes = frame({ t: "pixels", id: 42, width: 1, height: 1, data, window: 2 });
  expect([...bytes]).toEqual([
    2, 16, 0, 0, 0, 2, 0, 0, 0,
    42, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 10, 20, 30, 255,
  ]);
});
