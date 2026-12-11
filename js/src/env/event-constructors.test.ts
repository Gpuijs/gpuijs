import { expect, test } from "bun:test";
import { installEventConstructors } from "./event-constructors.ts";

test("ProgressEvent reports Fetch-stream progress and preserves Event initialization", () => {
  const shim = {} as typeof globalThis;
  installEventConstructors(shim);
  const empty = new shim.ProgressEvent("progress");
  const event = new shim.ProgressEvent("progress", { loaded: 2.5, total: 10, lengthComputable: true, bubbles: true });
  expect(event).toBeInstanceOf(Event);
  expect(event).toBeInstanceOf(shim.ProgressEvent);
  expect([event.type, event.loaded, event.total, event.lengthComputable, event.bubbles]).toEqual(["progress", 2.5, 10, true, true]);
  expect([empty.loaded, empty.total, empty.lengthComputable]).toEqual([0, 0, false]);
  expect(new Event("load")).not.toBeInstanceOf(shim.ProgressEvent);
  expect(() => new shim.ProgressEvent("progress", { loaded: Infinity })).toThrow(TypeError);
  expect(Reflect.set(event, "loaded", 5)).toBe(false);
});

test("installing DOM event shims does not replace an existing ProgressEvent constructor", () => {
  const existing = class extends Event {
    readonly loaded = 0;
    readonly total = 0;
    readonly lengthComputable = false;
  };
  const shim = { ProgressEvent: existing } as unknown as typeof globalThis;
  installEventConstructors(shim);
  expect(shim.ProgressEvent).toBe(existing);
});
